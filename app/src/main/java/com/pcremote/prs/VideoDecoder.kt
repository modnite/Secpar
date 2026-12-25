package com.pcremote.prs

import android.media.MediaCodec
import android.media.MediaFormat
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.util.Log
import android.view.Surface
import android.view.Choreographer
import java.nio.ByteBuffer
import java.util.ArrayDeque

/**
 * Hardware MediaCodec with bounded input and display-paced output. Configures itself on the first
 * keyframe (parameter sets become csd buffers). Obsolete decoded frames never queue on the surface.
 * [onError] fires once if the decoder can't handle the stream (caller falls back to another codec).
 * With [images] set (full colour), frames are not rendered to [surface]: each is handed over from the
 * decoder's own buffers at its display time and the buffer is released afterwards.
 */
class VideoDecoder(
    private val surface: Surface?,
    private val codec: String,
    private val width: Int,
    private val height: Int,
    @Volatile private var fps: Int,
    private val onError: (String) -> Unit,
    private val onNeedKeyframe: () -> Unit,
    private val appVsyncOffsetNs: Long = 0,
    private val images: ((android.media.Image) -> Unit)? = null,
    private val context: android.content.Context? = null,
    /** The view the pictures end up on, when [surface] is only a texture on the way there. */
    private val view: Surface? = surface,
    /** Each picture goes to the screen as soon as it is decoded, instead of at the next refresh signal. */
    private val fastest: Boolean = false,
) {
    private val hold = if (images == null) surface?.let(SurfaceHold::take) else null
    private val thread = HandlerThread("pcr-video", android.os.Process.THREAD_PRIORITY_URGENT_DISPLAY).apply { start() }
    private val handler = Handler(thread.looper)
    // A balanced renderer keeps vsync off the decoder thread.
    // MediaCodecDecoderRenderer.java: doFrame()/startChoreographerThread().
    private val displayThread = HandlerThread("secpar-display", android.os.Process.THREAD_PRIORITY_DEFAULT + android.os.Process.THREAD_PRIORITY_MORE_FAVORABLE).apply { start() }
    private val displayHandler = Handler(displayThread.looper)
    private val lock = Any()
    private val frames = VideoInputQueue(fps)
    private val pictures = VideoOutputQueue(fps)
    private val inputs = ArrayDeque<Int>()
    @Volatile private var mc: MediaCodec? = null
    private var configureScheduled = false
    private var tries = 0
    /** The system has no decoder free, another app holds it: that says nothing about the format. */
    @Volatile var noneFree = false; private set
    private val stall = StallWatch()
    private val reopens = Reopens()
    /** [decoded] when the decoder now running was opened. */
    private var decodedAtOpen = 0
    private var lastPtsUs = Long.MIN_VALUE
    private var choreographer: Choreographer? = null
    private val feedPosted = java.util.concurrent.atomic.AtomicBoolean(false)
    @Volatile private var dead = false
    /** No picture for [REST_REFRESHES]: the refresh callback rests until the next one, so a still screen costs nothing. */
    @Volatile private var resting = false
    private var emptyRefreshes = 0
    private val wake = Runnable {
        if (resting && !dead) { resting = false; emptyRefreshes = 0; choreographer?.postFrameCallback(renderFrame) }
    }

    /** Average time from frame arrival to render, ms (for REPORT and stats). */
    @Volatile var decodeMs = 0; private set
    private var decodeAvgUs = 0.0
    /** From a frame's arrival to its picture, and from there to the screen, ms; null until measured. */
    @Volatile var decodeOnlyMs: Float? = null; private set
    @Volatile var displayMs: Float? = null; private set
    private fun smooth(old: Float?, us: Long): Float? {
        if (us !in 0..1_000_000) return old
        return old?.let { it + (us / 1000f - it) / 16 } ?: (us / 1000f)
    }
    /** Pictures handed to the screen, until the system says when each was shown: arrival to decoded time. */
    private val showing = java.util.concurrent.ConcurrentHashMap<Long, Long>()
    private fun shown(receivedUs: Long, atUs: Long) {
        showing.remove(receivedUs)?.let { displayMs = smooth(displayMs, atUs - it) }
    }
    private val outputDrops = java.util.concurrent.atomic.AtomicInteger()
    private var presented = 0
    /** Frames that arrived since the last stats line: the host only sends one when the screen changes. */
    private val arrived = java.util.concurrent.atomic.AtomicInteger()
    private var statsAtNs = System.nanoTime()

    private val decodedTotal = java.util.concurrent.atomic.AtomicInteger()
    private val renderedTotal = java.util.concurrent.atomic.AtomicInteger()
    /** Pictures the decoder has finished since it started, shown or not. */
    val decoded get() = decodedTotal.get()
    /** Pictures the system says reached the screen (normal colour; full colour counts its own). */
    val rendered get() = renderedTotal.get()

    /** A picture has been handed to the screen. */
    @Volatile var drew = false; private set
    // The app's own time per frame: from its arrival to the decoder's input, and drawing it. The
    // video chip's time and the wait for the refresh are in decodeMs.
    @Volatile private var hints: FrameHints? = null
    private var hintsAsked = false
    private val workTimes = FrameTimes()
    @Volatile private var drawNs = 0L

    /** The MediaCodec component in use, empty until the first keyframe configures it. */
    @Volatile var name = ""; private set

    /** Called every 5 seconds with the frames shown and the frames that arrived, per second. */
    @Volatile var onPace: ((shown: Int, arrived: Int) -> Unit)? = null

    /** Called on each rendered frame with the frame's arrival time (our clock, µs). */
    @Volatile var onRendered: ((receivedUs: Long) -> Unit)? = null

    /** How long frames wait before they are decoded, so the picture meets late (Bluetooth) sound. */
    @Volatile var holdMs = 0
    private var heldUntilMs = 0L

    /** From the network thread only. */
    fun submit(f: Frame) {
        if (dead) return
        val now = android.os.SystemClock.uptimeMillis()
        if (holdMs == 0 && heldUntilMs <= now) return take(f)
        // Never before one that came earlier: a shorter wait takes effect once those are through.
        heldUntilMs = maxOf(heldUntilMs, now + holdMs)
        // Its time starts anew: the host would otherwise take the wait for a slow decoder.
        handler.postAtTime({ take(Frame(f.id, f.header, f.data, System.nanoTime() / 1000).also { it.conceal = f.conceal }) }, heldUntilMs)
    }

    private fun take(f: Frame) {
        if (dead) return
        if (!hintsAsked) {
            hintsAsked = true
            // Frames come in on the network thread, so all three threads of the stream are known here.
            hints = FrameHints.open(context, intArrayOf(android.os.Process.myTid(), thread.threadId, displayThread.threadId), fps)
        }
        synchronized(lock) {
            arrived.incrementAndGet()
            val admission = frames.offer(f, System.nanoTime() / 1000)
            if (admission.requestKey) onNeedKeyframe()
            if (!admission.accepted) return
            val c = mc
            if (c != null && stall.frame(System.nanoTime() / 1000)) handler.post { reopen(c, "no picture for 2 s") }
            if (mc == null && !configureScheduled) {
                configureScheduled = true
                handler.post { configure(f) }
            }
        }
        if (feedPosted.compareAndSet(false, true)) handler.post { feedPosted.set(false); feed() }
    }

    /** The stream's new frame rate, without a new decoder. */
    fun rate(fps: Int) {
        if (fps == this.fps) return
        this.fps = fps
        synchronized(lock) { frames.fps = fps }
        pictures.fps = fps
        handler.post { if (!dead && mc != null) displayRate() }
    }

    private fun displayRate() {
        if (Build.VERSION.SDK_INT >= 30) runCatching {
            view?.setFrameRate(fps.toFloat(), Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE)
        }
    }

    fun release() {
        dead = true
        onPace = null
        onRendered = null
        displayHandler.post {
            choreographer?.removeFrameCallback(renderFrame)
            pictures.clear().forEach { picture -> runCatching { mc?.releaseOutputBuffer(picture.index, false) } }
            handler.post {
                synchronized(lock) { frames.clear(); inputs.clear() }
                runCatching { mc?.stop() }; runCatching { mc?.release() }; mc = null
                // One that never got to draw may still have been waiting for the one before.
                hold?.await(); hold?.free()
                hints?.close(); hints = null
                thread.quitSafely()
            }
            displayThread.quitSafely()
        }
    }

    /**
     * Closes a decoder that failed or stalled and opens it again at the next key frame. Gives the format
     * up only when that keeps happening. Decoder thread only.
     */
    private fun reopen(broken: MediaCodec, why: String) {
        if (dead || mc !== broken) return
        if (!reopens.allow(System.nanoTime() / 1000, decoded - decodedAtOpen)) return fail(why)
        Log.w(TAG, "$why; opening the decoder again, skipping ${reopens.skip} configurations")
        synchronized(lock) { mc = null; inputs.clear(); frames.reopening(System.nanoTime() / 1000) }
        stall.reset()
        fun close() { runCatching { broken.stop() }; runCatching { broken.release() } }
        // The display thread may be drawing one of its pictures: they go first.
        val posted = displayHandler.post {
            pictures.clear()
            handler.post {
                close()
                synchronized(hidden) { hidden.clear() }
                tries = 0
                val key = synchronized(lock) { frames.first().also { configureScheduled = it != null } }
                if (key != null) configure(key) else askForKey()
            }
        }
        if (!posted) close()
    }

    /**
     * Until the key frame for a reopened decoder comes: one request can get lost or come too soon after
     * the last one, and on a still screen no later frame would ask again. Decoder thread only.
     */
    private fun askForKey() {
        if (dead || synchronized(lock) { mc != null || configureScheduled }) return
        onNeedKeyframe()
        handler.postDelayed(::askForKey, 400)
    }

    private fun configure(first: Frame) {
        if (mc != null || dead) return
        if (hold?.await() == false) Log.w(TAG, "the view is still held by the decoder before")
        if (dead) return
        val mime = CodecPicker.MIME[codec] ?: return fail("unknown codec $codec")
        val info = CodecPicker.decoderFor(codec) ?: return fail("no decoder for $codec")
        fun format(options: Map<String, Int>) = MediaFormat.createVideoFormat(mime, width, height).apply {
            setInteger(MediaFormat.KEY_FRAME_RATE, fps)
            if (Build.VERSION.SDK_INT >= 29) setInteger(MediaFormat.KEY_ALLOW_FRAME_DROP, 1)
            setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, maxOf(width * height, 1 shl 20))
            options.forEach { (k, v) -> setInteger(k, v) }
            if (images != null) setInteger(MediaFormat.KEY_COLOR_FORMAT, android.media.MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV420Flexible)
            csd(first.data, codec).forEachIndexed { i, b -> setByteBuffer("csd-$i", ByteBuffer.wrap(b)) }
        }
        var configuring: MediaCodec? = null
        try {
            val c = MediaCodec.createByCodecName(info.name)
            configuring = c
            c.setCallback(callback, handler)
            if (images == null) c.setOnFrameRenderedListener({ _, receivedUs, atNs -> renderedTotal.incrementAndGet(); shown(receivedUs, atNs / 1000) }, handler)
            val attempts = CodecPicker.lowLatencyConfigurations(info.name, info.lowLatency).let { it.drop(minOf(reopens.skip, it.lastIndex)) }
            for ((attempt, options) in attempts.withIndex()) {
                try {
                    c.configure(format(options), if (images != null) null else surface, null, 0)
                    Log.i(TAG, "configured ${info.name} latencyAttempt=$attempt options=$options")
                    break
                } catch (error: Exception) {
                    if (attempt == attempts.lastIndex) throw error
                    Log.w(TAG, "decoder latency attempt $attempt rejected; trying next configuration", error)
                    c.reset(); c.setCallback(callback, handler)
                }
            }
            c.start()
            stall.reset()
            decodedAtOpen = decoded
            synchronized(lock) { frames.opened(System.nanoTime() / 1000) }
            mc = c
            noneFree = false
            configuring = null
            name = info.name
            displayHandler.post {
                if (!dead && choreographer == null && !fastest) {
                    choreographer = Choreographer.getInstance()
                    choreographer?.postFrameCallback(renderFrame)
                }
            }
            displayRate()
            Log.i(TAG, "decoder ${info.name} $codec ${width}x$height@$fps lowLatency=${info.lowLatency}")
        } catch (e: Exception) {
            runCatching { configuring?.release() }
            noneFree = e is MediaCodec.CodecException && (e.isTransient || e.errorCode == MediaCodec.CodecException.ERROR_INSUFFICIENT_RESOURCE)
            // The view or the video chip can still be held for a moment by the decoder before this one.
            if (++tries <= if (noneFree) 10 else 1) {
                Log.w(TAG, "decoder ${info.name} did not start; trying again", e)
                handler.postDelayed({ configure(first) }, 100L * minOf(tries, 3))
                return
            }
            fail("decoder ${info.name}: ${e.message}")
        }
    }

    private fun feed() {
        val c = mc ?: return
        while (true) {
            val (idx, f) = synchronized(lock) {
                if (dead || inputs.isEmpty()) return
                val nowUs = System.nanoTime() / 1000
                val frame = frames.poll(nowUs)
                if (frames.needsKey(nowUs)) onNeedKeyframe()
                if (frame == null) return
                inputs.removeFirst() to frame
            }
            try {
                val buf = c.getInputBuffer(idx) ?: return reopen(c, "decoder input buffer unavailable")
                buf.clear()
                if (f.data.size > buf.remaining()) {
                    c.queueInputBuffer(idx, 0, 0, 0, 0)
                    synchronized(lock) { if (frames.invalidate(System.nanoTime() / 1000)) onNeedKeyframe() }
                    continue
                }
                buf.put(f.data)
                // Frames held behind a lost one can carry an earlier time than it does. Decoders expect
                // times that only go up, and a picture is found again by its time.
                val pts = maxOf(f.receivedUs, lastPtsUs + 1)
                lastPtsUs = pts
                if (f.conceal) synchronized(hidden) { hidden.addLast(pts); while (hidden.size > 64) hidden.removeFirst() }
                c.queueInputBuffer(idx, 0, f.data.size, pts, if (f.header.keyframe) MediaCodec.BUFFER_FLAG_KEY_FRAME else 0)
                val work = System.nanoTime() - f.receivedUs * 1000 + drawNs
                if (work in 1 until FrameHints.NOT_A_FRAME_NS) { hints?.report(work); synchronized(workTimes) { workTimes.add(work) } }
            } catch (e: IllegalStateException) { return reopen(c, "decoder input: ${e.message}") }
        }
    }

    /** Presentation times of frames decoded but kept off screen. */
    private val hidden = java.util.ArrayDeque<Long>()

    private val callback = object : MediaCodec.Callback() {
        override fun onInputBufferAvailable(codec: MediaCodec, index: Int) {
            if (dead || codec !== mc) return
            synchronized(lock) { inputs.addLast(index) }
            feed()
        }

        override fun onOutputBufferAvailable(codec: MediaCodec, index: Int, info: MediaCodec.BufferInfo) {
            if (dead) { runCatching { codec.releaseOutputBuffer(index, false) }; return }
            if (codec !== mc) return
            stall.reset()
            decodedTotal.incrementAndGet()
            // Decoded to keep the decoder's pictures current, but not shown (see Frame.conceal).
            if (synchronized(hidden) { hidden.remove(info.presentationTimeUs) }) { runCatching { codec.releaseOutputBuffer(index, false) }; return }
            val decodedUs = System.nanoTime() / 1000
            decodeOnlyMs = smooth(decodeOnlyMs, decodedUs - info.presentationTimeUs)
            pictures.offer(VideoOutputQueue.Picture(index, info.presentationTimeUs, decodedUs))?.let {
                outputDrops.incrementAndGet()
                runCatching { codec.releaseOutputBuffer(it.index, false) }
            }
            if (fastest) displayHandler.post(newest) else if (resting) displayHandler.post(wake)
        }

        override fun onError(codec: MediaCodec, e: MediaCodec.CodecException) {
            // After any of these the decoder takes nothing more until it is set up anew, the
            // recoverable ones included; a key frame alone left the picture standing.
            if (e.isTransient) return
            reopen(codec, "decoder error: ${e.diagnosticInfo}")
        }

        override fun onOutputFormatChanged(codec: MediaCodec, format: MediaFormat) {}
    }

    /** For [fastest]: the picture that just came out, or a newer one. */
    private val newest = Runnable {
        if (dead) return@Runnable
        val (picture, older) = pictures.newest() ?: return@Runnable
        older.forEach { outputDrops.incrementAndGet(); runCatching { mc?.releaseOutputBuffer(it.index, false) } }
        // With the time now, not none: the system then drops one that a newer picture has overtaken.
        present(picture, System.nanoTime())
    }

    private val renderFrame = object : Choreographer.FrameCallback {
        override fun doFrame(frameTimeNanos: Long) {
            if (dead) return
            val presentTimeNs = frameTimeNanos - appVsyncOffsetNs
            pictures.trim()?.let { old -> outputDrops.incrementAndGet(); runCatching { mc?.releaseOutputBuffer(old.index, false) } }
            pictures.poll(presentTimeNs)?.let { picture ->
                emptyRefreshes = 0
                present(picture, presentTimeNs)
            }
            // Stay subscribed during empty slots. A frame arriving
            // just after a callback must not have to restart vsync registration.
            if (dead) return
            if (++emptyRefreshes > REST_REFRESHES) {
                resting = true
                // One that came in just now didn't see the flag and won't wake this.
                if (pictures.isEmpty()) return
                resting = false
            }
            choreographer?.postFrameCallback(this)
        }
    }

    /** Hands a picture to the screen for [atNs]. Display thread only. */
    private fun present(picture: VideoOutputQueue.Picture, atNs: Long) {
        val c = mc
        try {
            val began = System.nanoTime()
            val sink = images
            if (showing.size >= 32) showing.clear() // the system reports only some of them
            showing[picture.receivedUs] = picture.decodedUs
            if (sink != null) {
                mc?.let { c -> c.getOutputImage(picture.index)?.let(sink); c.releaseOutputBuffer(picture.index, false) }
                shown(picture.receivedUs, System.nanoTime() / 1000)
            } else mc?.releaseOutputBuffer(picture.index, atNs)
            drawNs = System.nanoTime() - began
            drew = true
            presented++
            if (picture.receivedUs > 0) {
                val took = (System.nanoTime() / 1000 - picture.receivedUs).coerceIn(0, 1_000_000)
                decodeAvgUs += (took - decodeAvgUs) / 16
                decodeMs = (decodeAvgUs / 1000).toInt()
                onRendered?.invoke(picture.receivedUs)
            }
            val now = System.nanoTime()
            if (now - statsAtNs >= 5_000_000_000L) {
                val shownFps = presented * 1_000_000_000.0 / (now - statsAtNs)
                val resyncs = synchronized(lock) { frames.resyncs }
                Log.i(TAG, "pacing shownFps=${shownFps.toInt()} queueDrops=${outputDrops.getAndSet(0)} inputResyncs=$resyncs decodeMs=$decodeMs frameWork ${synchronized(workTimes) { workTimes.take() } ?: "none"} hints=${if (hints != null) "on" else "off"}")
                val arrivedFps = arrived.getAndSet(0) * 1_000_000_000.0 / (now - statsAtNs)
                onPace?.invoke(shownFps.toInt(), arrivedFps.toInt())
                statsAtNs = now
                presented = 0
            }
        } catch (error: IllegalStateException) {
            if (c != null) handler.post { reopen(c, "decoder render: ${error.message}") }
        }
    }

    private fun fail(why: String) {
        if (dead) return
        dead = true
        Log.e(TAG, why)
        onError(why)
    }

    companion object {
        private const val TAG = "PcrVideo"
        /** One to two seconds, by the display's rate. */
        private const val REST_REFRESHES = 120

        /** Annex B NAL units (start codes stripped). */
        fun nals(b: ByteArray): List<IntRange> {
            val starts = ArrayList<Pair<Int, Int>>() // (start-code index, payload index)
            var i = 0
            while (i + 3 <= b.size) {
                if (b[i].toInt() == 0 && b[i + 1].toInt() == 0) {
                    if (b[i + 2].toInt() == 1) { starts += i to i + 3; i += 3; continue }
                    if (i + 4 <= b.size && b[i + 2].toInt() == 0 && b[i + 3].toInt() == 1) { starts += i to i + 4; i += 4; continue }
                }
                i++
            }
            return starts.mapIndexed { n, (_, p) -> p until (starts.getOrNull(n + 1)?.first ?: b.size) }
        }

        /** Codec-specific data from a keyframe: H.264 → [SPS, PPS]; HEVC → [VPS+SPS+PPS]; AV1 → none. */
        fun csd(frame: ByteArray, codec: String = ""): List<ByteArray> {
            val sc = byteArrayOf(0, 0, 0, 1)
            val units = nals(frame).filter { !it.isEmpty() }
            val h264 = units.filter { (frame[it.first].toInt() and 0x1F) in 7..8 }
            val hevc = units.filter { ((frame[it.first].toInt() shr 1) and 0x3F) in 32..34 }
            fun join(rs: List<IntRange>) = rs.fold(ByteArray(0)) { acc, r -> acc + sc + frame.copyOfRange(r.first, r.last + 1) }
            return when {
                codec == "av1" -> emptyList()
                hevc.size >= 3 && codec != "h264" -> listOf(join(hevc))
                h264.size >= 2 -> listOf(join(h264.filter { (frame[it.first].toInt() and 0x1F) == 7 }), join(h264.filter { (frame[it.first].toInt() and 0x1F) == 8 }))
                else -> emptyList()
            }
        }
    }
}
