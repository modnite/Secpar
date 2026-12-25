package com.pcremote.prs

import android.media.AudioFormat
import android.media.AudioTrack
import android.media.MediaCodec
import android.media.MediaFormat
import android.util.Log
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.Executors

/** Opus (48 kHz stereo, 10 ms packets) → MediaCodec → low-latency output ([PcmOut]), with a 30–60 ms buffer. */
class AudioPlayer(private val captureToLocalUs: (Long) -> Long? = { it }) {
    private val exec = Executors.newSingleThreadScheduledExecutor { task -> Thread({
        android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_AUDIO)
        task.run()
    }, "pcr-audio") }
    private var codec: MediaCodec? = null
    private var pump: java.util.concurrent.ScheduledFuture<*>? = null
    @Volatile private var track: PcmOut? = null
    private var writer = PcmWriter()
    private var playing = false
    private var fading = true
    private var previousLeft = 0
    private var previousRight = 0
    private var gapCaptureUs: Long? = null
    /** Packets missing before the one at [gapCaptureUs]. */
    private var gapPackets = 0
    private val guess = PcmGuess()
    private var guessedPackets = 0
    /** When the last real packet was written, in µs. */
    private var heardAtUs = 0L
    private var firstBufferedAtUs: Long? = null
    /** Since when the output has taken nothing at all. */
    private var fullSinceUs: Long? = null
    private var lastPacketId: Int? = null
    private var lastCaptureUs = 0L
    /** The first packet after the host was silent: the output ran out of sound, not of packets. */
    private var pauseCaptureUs: Long? = null
    @Volatile internal var recoveries = 0; private set
    @Volatile internal var staleFrames = 0; private set
    @Volatile internal var lastQueuedAgeUs = 0L; private set
    private var statsAt = System.nanoTime()
    private var inputWaits = 0
    private var inputStalls = 0
    private var inputAgeUs = 0L
    private var decodedAgeUs = 0L
    private val timeline = PcmTimeline()
    private var codecTimestampOffsetUs = 0L
    @Volatile internal var timelineMisses = 0; private set
    private val pending = java.util.concurrent.atomic.AtomicInteger()
    private val overflowPackets = java.util.concurrent.atomic.AtomicInteger()
    @Volatile private var firstOverflow = "none"
    @Volatile internal var acceptedFrames = 0L; private set
    @Volatile internal var decodedFrames = 0L; private set
    @Volatile internal var submittedPackets = 0L; private set
    @Volatile internal var incompleteWrites = 0; private set
    @Volatile internal var audioFailures = 0; private set
    private var failureStreak = 0
    private var retryAfterNs = 0L
    private var healthySinceNs = 0L
    private var recoveryDrops = 0
    /** Audio held before playback restarts after a run-dry; grows on a jittery path. */
    private val reserve = AudioReserve()
    private var trimmedPackets = 0
    private val backlog = SoundBacklog()
    internal fun diagnostics() = "submitted=$submittedPackets decoded=$decodedFrames accepted=$acceptedFrames overflow=${overflowPackets.get()} firstOverflow=[$firstOverflow] stale=$staleFrames incomplete=$incompleteWrites timelineMisses=$timelineMisses recoveries=$recoveries audioFailures=$audioFailures recoveryDrops=$recoveryDrops filledMs=${guessedPackets * 10} pending=${pending.get()} codecTimestampOffsetUs=$codecTimestampOffsetUs"
    /** Output device and counters, for the stream menu's Audio page. */
    fun details(): String {
        val output = runCatching { track?.describe() }.getOrNull()
        return "Output: ${output ?: "not open"}\n" + diagnostics()
    }

    /** The computer's sound is playing here: false a few seconds after it goes silent. */
    @Volatile var sounding = false; private set
    /** The sound goes to a Bluetooth device. */
    @Volatile var bluetooth = false; private set
    /** How long after its write a sound is heard, ms; null when the device doesn't say. */
    @Volatile var heardAfterMs: Int? = null; private set
    private var lookedAtUs = 0L
    private fun look(t: PcmOut) {
        sounding = playing && !muted && volume > 0f
        val nowUs = System.nanoTime() / 1000
        if (nowUs - lookedAtUs < 1_000_000) return
        lookedAtUs = nowUs
        if (!playing) return // a stopped output has no device
        bluetooth = t.bluetooth()
        heardAfterMs = if (bluetooth) t.heardAfterUs(writer.writtenFrames)?.let { (it / 1000).toInt() }?.takeIf { it in 0..1_000 } else null
    }

    /** Close the output and open it again on the next packet; clears the restart back-off. */
    fun reopen() {
        if (dead) return
        runCatching { exec.execute {
            if (dead) return@execute
            closeAudio()
            failureStreak = 0; retryAfterNs = 0; healthySinceNs = 0
            runCatching { start() }.onFailure { recoverAudio(it) }
        } }
    }

    private val info = MediaCodec.BufferInfo()
    private var pcm = ByteArray(0)
    @Volatile private var dead = false
    /** What still arrives while muted plays as silence; the host stops sending it. */
    @Volatile private var muted = false

    /** Stream volume on this device, 0 to 1, set in the stream bar. */
    @Volatile var volume = 1f

    fun setMuted(on: Boolean) {
        if (muted == on) return
        muted = on
        if (!on) runCatching { exec.execute { fading = true } } // fade back in rather than click
    }

    /** Prepare before announcing a stream peer, so codec startup cannot backlog live packets. */
    fun prepare() {
        check(android.os.Looper.myLooper() != android.os.Looper.getMainLooper()) {
            "Audio preparation must run off the UI thread"
        }
        check(!dead) { "Audio player released" }
        exec.submit {
            check(!dead) { "Audio player released" }
            runCatching { if (codec == null) start() }
                .onFailure { recoverAudio(it) }.getOrThrow()
        }.get(2, java.util.concurrent.TimeUnit.SECONDS)
    }

    fun play(a: AudioPacket) {
        if (dead) return
        // Bound encoded backlog as well as the hardware queue after a network stall.
        if (pending.incrementAndGet() > 12) {
            pending.decrementAndGet()
            if (overflowPackets.incrementAndGet() == 1) {
                firstOverflow = "id=${a.id} submitted=$submittedPackets decoded=$decodedFrames"
                Log.w(TAG, "encoded backlog overflow: $firstOverflow")
            }
            return
        }
        runCatching { exec.execute {
            try { runCatching { decode(a) }.onFailure { recoverAudio(it) } }
            finally { pending.decrementAndGet() }
        } }.onFailure { pending.decrementAndGet() }
    }

    fun release() {
        dead = true
        // Pause wakes a blocking write, so release cannot wait behind output backpressure.
        runCatching { (track as? TrackOut)?.track?.pause() }
        runCatching { exec.execute { shutdown() } }
        exec.shutdown()
    }

    private fun start() {
        val fmt = MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_OPUS, RATE, 2).apply {
            setInteger(MediaFormat.KEY_PCM_ENCODING, AudioFormat.ENCODING_PCM_16BIT)
            setByteBuffer("csd-0", ByteBuffer.wrap(opusHead()))
            setByteBuffer("csd-1", ByteBuffer.allocate(8).order(ByteOrder.nativeOrder()).putLong(0).flip() as ByteBuffer)
            setByteBuffer("csd-2", ByteBuffer.allocate(8).order(ByteOrder.nativeOrder()).putLong(0).flip() as ByteBuffer)
        }
        // Keep partially initialized resources reachable by audio-only cleanup too.
        val decoder = MediaCodec.createDecoderByType(MediaFormat.MIMETYPE_AUDIO_OPUS)
        codec = decoder
        decoder.configure(fmt, null, null, 0)
        decoder.start()
        val min = AudioTrack.getMinBufferSize(RATE, AudioFormat.CHANNEL_OUT_STEREO, AudioFormat.ENCODING_PCM_16BIT)
        // AAudio where it opens: on TVs it skips the mixer's large blocks (about 90 ms less delay).
        track = AAudioOut.open(RATE, AAUDIO_BUFFER_FRAMES) ?: TrackOut(RATE, bufferBytes(min), PRIME_FRAMES)
        Log.i(TAG, "start decoder=${codec!!.name} output=[${track!!.describe()}] primeFrames=$PRIME_FRAMES")
        pump = exec.scheduleWithFixedDelay({
            if (!dead) runCatching { drain(codec!!, track!!, 0); fillGap(track!!); rest(track!!); look(track!!); followRoute() }
                .onFailure { recoverAudio(it) }
        }, 5, 5, java.util.concurrent.TimeUnit.MILLISECONDS)
    }

    private fun decode(packet: AudioPacket) {
        val opus = packet.opus
        if (dead) return
        if (System.nanoTime() < retryAfterNs) { recoveryDrops++; return }
        inputAgeUs = captureToLocalUs(packet.captureUs)?.let { System.nanoTime() / 1000 - it } ?: 0
        if (lastPacketId?.let { packet.id - it <= 0 } == true) return
        lastPacketId?.let { if (packet.id - it > 1) { gapCaptureUs = packet.captureUs; gapPackets = packet.id - it - 1 } }
        if (lastPacketId?.let { SoundPause.before(it, lastCaptureUs, packet.id, packet.captureUs) } == true) pauseCaptureUs = packet.captureUs
        lastPacketId = packet.id; lastCaptureUs = packet.captureUs
        if (codec == null) start()
        val c = codec!!
        val t = track!!
        // Free decoded output before waiting for another input slot. Never silently
        // discard an Opus packet because the asynchronous decoder is briefly busy.
        drain(c, t, 0)
        val deadline = System.nanoTime() + 100_000_000
        var inIdx = c.dequeueInputBuffer(5_000)
        while (inIdx < 0 && !dead && System.nanoTime() < deadline) {
            inputWaits++
            drain(c, t, 1_000)
            inIdx = c.dequeueInputBuffer(5_000)
        }
        if (dead) return
        // A decoder busy for 100 ms loses this packet (Opus covers the gap); only one that stays
        // stuck is restarted. Restarting at once, with its back-off, silenced a second or more.
        if (inIdx < 0) {
            check(++inputStalls < 3) { "Audio decoder stopped accepting packets" }
            return
        }
        inputStalls = 0
        c.getInputBuffer(inIdx)!!.apply { clear(); put(opus) }
        c.queueInputBuffer(inIdx, 0, opus.size, packet.captureUs, 0)
        timeline.queued(packet.captureUs)
        submittedPackets++
        drain(c, t, 1_000)
        if (System.nanoTime() - statsAt >= 5_000_000_000) {
            val queued = queuedFrames(t)
            Log.i(TAG, "queuedMs=${queued * 1000 / RATE} underruns=${t.underruns()} shortWrites=${writer.shortWrites} zeroWrites=${writer.zeroWrites} inputWaits=$inputWaits pendingPackets=${pending.get()} overflowPackets=${overflowPackets.get()} recoveries=$recoveries audioFailures=$audioFailures recoveryDrops=$recoveryDrops trimmed=$trimmedPackets filledMs=${guessedPackets * 10} staleFrames=$staleFrames captureAgeMs=${lastQueuedAgeUs / 1000} inputAgeMs=${inputAgeUs / 1000} decodedAgeMs=${decodedAgeUs / 1000} codecTimestampOffsetMs=${codecTimestampOffsetUs / 1000} timelineMisses=$timelineMisses output=[${t.describe()}]")
            statsAt = System.nanoTime()
        }
    }

    private fun drain(c: MediaCodec, t: PcmOut, timeoutUs: Long) {
        while (!dead) {
            val outIdx = c.dequeueOutputBuffer(info, timeoutUs)
            if (outIdx == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) continue
            if (outIdx < 0) break
            try {
                if (info.size == 0 || info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0) continue
                val buf = c.getOutputBuffer(outIdx)!!
                if (pcm.size < info.size) pcm = ByteArray(info.size)
                buf.position(info.offset); buf.get(pcm, 0, info.size)
                val timedCaptureUs = timeline.consume(info.size / 4)
                decodedFrames += info.size / 4
                if (timedCaptureUs == null) timelineMisses++
                val hostCaptureUs = timedCaptureUs ?: info.presentationTimeUs
                codecTimestampOffsetUs = info.presentationTimeUs - hostCaptureUs
                val captureUs = captureToLocalUs(hostCaptureUs)
                val nowUs = System.nanoTime() / 1000
                decodedAgeUs = captureUs?.let { nowUs - it } ?: 0
                if (!playing && firstBufferedAtUs?.let { nowUs - it > AudioPlayout.MAX_LATENCY_US } == true) resetOutput(t, "startup-expired", nowUs - firstBufferedAtUs!!)
                val queued = queuedFrames(t)
                val decision = AudioPlayout.decide(captureUs, nowUs, queued)
                if (decision.reset && (playing || writer.writtenFrames > 0)) resetOutput(t, if (decision.discard) "stale-packet" else "latency-budget", decodedAgeUs, queued)
                if (decision.discard) { staleFrames++; continue }
                if (pauseCaptureUs?.let { hostCaptureUs >= it } == true) {
                    pauseCaptureUs = null
                    if (guess.count > 0) reserve.hostWasSilent()
                    // Start afresh before writing: what is written behind the output's position is lost.
                    if (playing && (queued == 0L || t.behind())) resetOutput(t, "host-silent", decodedAgeUs, queued)
                }
                // A low-latency output reads at exactly the incoming rate, so a backlog from startup or a
                // network burst would stay for good. Skip a packet instead; the next one is blended in.
                if (playing) reserve.playing(nowUs)
                if (playing && t.trims && queued > TRIM_ABOVE_FRAMES.coerceAtLeast(reserve.frames(RATE) + RATE / 100)) { trimmedPackets++; gapCaptureUs = hostCaptureUs; gapPackets = 0; continue }
                // The same for an AudioTrack, counting the packets that wait for room in it.
                if (playing && !t.trims && backlog.skip(queued + (pending.get() - 1).coerceAtLeast(0) * (RATE / 100L), reserve.frames(RATE) + BACKLOG_SPARE_FRAMES, nowUs)) { trimmedPackets++; gapCaptureUs = hostCaptureUs; gapPackets = 0; continue }
                if (muted) java.util.Arrays.fill(pcm, 0, info.size, 0)
                else if (volume < 1f) PcmGain.apply(pcm, info.size, volume)
                val afterGap = gapCaptureUs?.let { hostCaptureUs >= it } == true
                // Of the lost packets, those already guessed while waiting aren't played again.
                if (afterGap && playing) while (guess.count < minOf(gapPackets, PcmGuess.MAX) && queuedFrames(t) < FILL_BELOW_FRAMES) {
                    if (!writeGuess(t, fade = gapPackets > PcmGuess.MAX)) break
                }
                if (afterGap || (guess.count > 0 && playing)) {
                    PcmFade.bridge(pcm, info.size, previousLeft, previousRight)
                    gapCaptureUs = null
                } else if (fading) PcmFade.bridge(pcm, info.size)
                fading = false
                val before = writer.writtenFrames
                // Waits a short while for room in the output, however late the packet arrived: a
                // deadline from its capture time wrote nothing for a late packet and reset the output.
                val deadlineUs = nowUs + WRITE_WAIT_US
                writer.write(pcm, info.size, { !dead && System.nanoTime() / 1000 <= deadlineUs }, { Thread.sleep(1) }) { data, offset, size ->
                    t.write(data, offset, size)
                }
                val accepted = writer.writtenFrames - before
                acceptedFrames += accepted
                if (accepted > 0) {
                    val nowNs = System.nanoTime()
                    if (healthySinceNs == 0L) healthySinceNs = nowNs
                    if (nowNs - healthySinceNs >= 1_000_000_000L) failureStreak = 0
                }
                val counted = guess.count > 0
                guess.heard(pcm, info.size)
                heardAtUs = System.nanoTime() / 1000
                if (!dead && playing && t.behind()) { if (!counted) reserve.ranDry(System.nanoTime() / 1000); resetOutput(t, "output-behind", decodedAgeUs); continue }
                if (!dead && accepted * 4 < info.size) {
                    // No room in time: only this packet is lost, and the next one is blended in. A reset
                    // here emptied the output, which takes a Bluetooth one longer than the wait above, so
                    // the next packet found no room either: sound stayed off for 25 s (2026-12-24).
                    incompleteWrites++; staleFrames++
                    gapCaptureUs = hostCaptureUs; gapPackets = 0
                    if (accepted > 0) fullSinceUs = null
                    val since = fullSinceUs ?: nowUs.also { if (accepted == 0L) fullSinceUs = it }
                    check(nowUs - since < STUCK_US) { "Audio output takes no sound" } // opened again
                    startWhenReady(t)
                    continue
                }
                fullSinceUs = null
                if (info.size >= 4) {
                    previousLeft = PcmFade.sample(pcm, info.size - 4)
                    previousRight = PcmFade.sample(pcm, info.size - 2)
                }
                if (firstBufferedAtUs == null) firstBufferedAtUs = System.nanoTime() / 1000
                lastQueuedAgeUs = captureUs?.let { (System.nanoTime() / 1000 - it).coerceAtLeast(0) } ?: 0
                startWhenReady(t)
            } finally { c.releaseOutputBuffer(outIdx, false) }
        }
    }

    /** Starts once the reserve is in, or as much of it as this output holds. */
    private fun startWhenReady(t: PcmOut) {
        if (playing || dead || writer.writtenFrames < startFrames(maxOf(PRIME_FRAMES, reserve.frames(RATE)), t.capacityFrames())) return
        t.play()
        playing = true
    }

    /** Nothing arrived and the output is about to run dry: a guess instead of a click. */
    private fun fillGap(t: PcmOut) {
        val nowUs = System.nanoTime() / 1000
        if (!playing || guess.count >= PcmGuess.MAX || nowUs - heardAtUs < LATE_US || t.behind() || queuedFrames(t) >= PcmGuess.FRAMES) return
        val first = guess.count == 0
        if (writeGuess(t, fade = true) && first) reserve.ranDry(nowUs)
    }

    /** Nothing to play for a while: the output stops, so the phone's sound hardware can sleep. */
    private fun rest(t: PcmOut) {
        if (!playing || System.nanoTime() / 1000 - heardAtUs < REST_AFTER_US) return
        if (guess.count > 0) reserve.hostWasSilent()
        resetOutput(t, "idle", 0)
    }

    /** A track keeps the buffer made for its first device: too small for Bluetooth, needlessly large
     *  after it. Opened again it fits, and AAudio gets another try. */
    private fun followRoute() {
        if (!playing || track?.moved(System.nanoTime() / 1000) != true) return
        Log.i(TAG, "output moved to another device")
        closeAudio()
        start()
    }

    private fun writeGuess(t: PcmOut, fade: Boolean): Boolean {
        val data = guess.next(fade) ?: return false
        val deadlineUs = System.nanoTime() / 1000 + WRITE_WAIT_US
        writer.write(data, data.size, { !dead && System.nanoTime() / 1000 <= deadlineUs }, { Thread.sleep(1) }) { d, offset, size -> t.write(d, offset, size) }
        previousLeft = PcmFade.sample(data, data.size - 4)
        previousRight = PcmFade.sample(data, data.size - 2)
        guessedPackets++
        return true
    }

    private fun queuedFrames(t: PcmOut) = if (playing) (t.queuedFrames() ?: (writer.writtenFrames - t.playedFrames())).coerceAtLeast(0) else writer.writtenFrames

    // AudioTrack resumes when fresh PCM arrives. Flushing on its cumulative
    // underrun counter can itself starve playback and start another reset cycle.
    private fun resetOutput(t: PcmOut, reason: String, captureAgeUs: Long, queued: Long = queuedFrames(t)) {
        Log.i(TAG, "output reset reason=$reason queuedMs=${queued * 1000 / RATE} captureAgeMs=${captureAgeUs / 1000} underruns=${t.underruns()} pendingPackets=${pending.get()} playing=$playing reserveMs=${reserve.ms}")
        t.reset()
        writer = PcmWriter()
        playing = false
        fading = true
        previousLeft = 0; previousRight = 0
        guess.clear(); backlog.clear()
        firstBufferedAtUs = null
        recoveries++
    }

    private fun closeAudio() {
        pump?.cancel(false); pump = null
        runCatching { track?.release() }; track = null
        runCatching { codec?.stop() }; runCatching { codec?.release() }; codec = null
        timeline.clear()
        writer = PcmWriter()
        playing = false
        fading = true
        previousLeft = 0; previousRight = 0
        firstBufferedAtUs = null; fullSinceUs = null
        gapCaptureUs = null; pauseCaptureUs = null
        guess.clear(); backlog.clear()
    }

    private fun recoverAudio(failure: Throwable) {
        closeAudio()
        if (dead) return
        audioFailures++
        failureStreak = (failureStreak + 1).coerceAtMost(6)
        val retryMs = (50L shl (failureStreak - 1)).coerceAtMost(250)
        retryAfterNs = System.nanoTime() + retryMs * 1_000_000
        healthySinceNs = 0
        Log.w(TAG, "audio restart retryMs=$retryMs failures=$audioFailures", failure)
    }

    private fun shutdown() {
        dead = true; sounding = false
        closeAudio()
    }

    companion object {
        private const val TAG = "PcrAudio"
        const val RATE = 48_000
        private const val PRIME_FRAMES = RATE * 30 / 1000
        private const val BYTES_PER_MS = RATE / 1000 * 4
        /** The AAudio buffer holds the player's whole latency budget plus a margin. */
        private const val AAUDIO_BUFFER_FRAMES = RATE / 10
        /** Above this a low-latency output drops a packet: about 30 to 40 ms stays queued. */
        private const val TRIM_ABOVE_FRAMES = RATE * 40 / 1000
        /** More than the reserve by this much, all the time, is only delay. */
        private const val BACKLOG_SPARE_FRAMES = RATE * 20 / 1000
        /** No packet for this long: the host is silent or the sound is off. */
        private const val REST_AFTER_US = 5_000_000L
        /** No packet for this long, with less than 10 ms left to play, counts as a gap. */
        private const val LATE_US = 15_000L
        /** Lost packets aren't filled in on top of this much: the sound would only come later. */
        private const val FILL_BELOW_FRAMES = RATE * 50 / 1000
        /** How long a write waits for room in the output. */
        private const val WRITE_WAIT_US = 40_000L
        /** An output that takes nothing for this long is opened again. */
        private const val STUCK_US = 1_000_000L

        /** Sound to hold before playback starts. An output smaller than the reserve (40 ms against
         *  up to 60) can never hold it all, and never started. */
        internal fun startFrames(reserve: Int, capacity: Int) = if (capacity > 0) minOf(reserve, capacity) else reserve

        /** Keep the platform's allocation minimum; prime 30 ms before playback. */
        fun bufferBytes(min: Int) = maxOf(min, 30 * BYTES_PER_MS) // the minimum wins over the 60 ms cap: a smaller track stutters

        /** RFC 7845 identification header: stereo, 48 kHz, no pre-skip, mapping family 0. */
        fun opusHead(): ByteArray = ByteBuffer.allocate(19).order(ByteOrder.LITTLE_ENDIAN)
            .put("OpusHead".toByteArray()).put(1).put(2).putShort(0).putInt(RATE).putShort(0).put(0).array()
    }
}
