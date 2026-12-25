package com.pcremote.prs

import java.util.ArrayDeque
import kotlin.math.ceil

/** Encoded P frames cannot be skipped independently: resume only at a fresh keyframe. */
internal class VideoInputQueue(@Volatile var fps: Int) {
    private val frames = ArrayDeque<Frame>()
    // Each overflow throws the queue away and waits for a key frame, and on a jittery path the key
    // frame's own burst delayed the next frames into another overflow: 58 resyncs in three minutes
    // and a picture that pulsed until the screen went still (owner, 2026-12-11). Frames wait up to
    // 300 ms for a lost one before them, then all come at once: a limit of 100 ms counted from their
    // arrival threw every such burst away and froze the picture on a lossy link (2026-12-24). They
    // all fit now, and only the time spent in this queue counts; the decoder catches up and the
    // output queue drops the pictures that are already late. The desktop client never discards these.
    private val budgetUs get() = maxOf(BUDGET_US, 4_000_000L / fps.coerceAtLeast(1))
    private val capacity get() = ceil(fps.coerceAtLeast(1) * BURST_US / 1_000_000.0).toInt().coerceIn(12, 64)
    /** When each of [frames] came in here. */
    private val since = ArrayDeque<Long>()
    private var waitingForKey = true
    /** Until the decoder is ready, waiting says nothing about its speed: frames are kept, not aged out. */
    private var ready = false
    private fun late(nowUs: Long) = ready && since.peekFirst()?.let { nowUs - it > budgetUs } == true
    var resyncs = 0; private set
    private var lastRequestUs = Long.MIN_VALUE / 2
    data class Admission(val accepted: Boolean, val requestKey: Boolean)

    fun offer(frame: Frame, nowUs: Long): Admission {
        if (frame.header.keyframe) {
            // This is a safe point to discard older compressed pictures.
            drop()
            waitingForKey = false
        } else if (waitingForKey) return Admission(false, request(nowUs))
        if (frames.size >= capacity || late(nowUs)) {
            resyncs++
            drop()
            waitingForKey = true
            return Admission(false, request(nowUs))
        }
        frames.addLast(frame); since.addLast(nowUs)
        return Admission(true, false)
    }
    fun poll(nowUs: Long): Frame? {
        if (late(nowUs)) {
            resyncs++
            drop()
            waitingForKey = true
            return null
        }
        since.pollFirst()
        return frames.pollFirst()
    }
    fun needsKey(nowUs: Long): Boolean = waitingForKey && request(nowUs)
    fun invalidate(nowUs: Long): Boolean {
        if (!waitingForKey) resyncs++
        drop(); waitingForKey = true; return request(nowUs)
    }
    /** The decoder takes frames from now on; the wait so far was for it to open. */
    fun opened(nowUs: Long) {
        ready = true
        repeat(since.size) { since.removeFirst(); since.addLast(nowUs) }
    }
    /** The decoder is being opened again and has lost its pictures: only a key frame helps now, and one that comes meanwhile is kept. */
    fun reopening(nowUs: Long) { ready = false; invalidate(nowUs) }
    /** The key frame a decoder being opened can start from. */
    fun first(): Frame? = frames.peekFirst()
    fun clear() { drop() }
    private fun drop() { frames.clear(); since.clear() }
    private fun request(nowUs: Long): Boolean {
        if (nowUs - lastRequestUs < 250_000) return false
        lastRequestUs = nowUs
        return true
    }
    private companion object {
        /** The longest a frame waits here for the decoder. */
        const val BUDGET_US = 250_000L
        /** Frames that can arrive at once: the assembler's usual wait for a lost one, and a margin. */
        const val BURST_US = 400_000L
    }
}

/** Decoded pictures have no dependency on displayed pictures. Keep at most one extra for jitter. */
internal class VideoOutputQueue(@Volatile var fps: Int) {
    data class Picture(val index: Int, val receivedUs: Long, val decodedUs: Long = 0)
    private val pictures = ArrayDeque<Picture>()
    private val minSpacingNs get() = 800_000_000L / fps.coerceAtLeast(1)
    /** The earliest refresh for the next picture. */
    private var dueNs: Long? = null
    /** Pictures shown in a row with another one still waiting behind. */
    private var behind = 0
    @Synchronized fun offer(picture: Picture): Picture? {
        val dropped = if (pictures.size == 2) pictures.removeFirst() else null
        pictures.addLast(picture)
        return dropped
    }
    @Synchronized fun poll(vsyncNs: Long): Picture? {
        val spacing = minSpacingNs
        // A new, faster rate must not wait out the old one's spacing.
        if (dueNs?.let { vsyncNs < minOf(it, shownNs + spacing) } == true) return null
        val picture = pictures.pollFirst() ?: return null
        // A picture that had to wait for a refresh doesn't push the next one back. Counted from the
        // refresh itself, a rate the display is no multiple of lost pictures: 60 fps on 90 Hz showed 45.
        dueNs = maxOf(dueNs ?: vsyncNs, vsyncNs - spacing) + spacing
        shownNs = vsyncNs
        behind = if (pictures.isEmpty()) 0 else behind + 1
        return picture
    }
    private var shownNs = 0L
    /**
     * A picture to give back unshown, when one has been waiting behind each shown picture for
     * [BEHIND_LIMIT] in a row. On a display at the stream's own rate a single pair would otherwise
     * keep the stream a frame late for good. The desktop client does the same (pace.rs).
     */
    @Synchronized fun trim(): Picture? {
        if (behind < BEHIND_LIMIT || pictures.size < 2) return null
        behind = 0
        return pictures.pollFirst()
    }
    @Synchronized fun clear(): List<Picture> = pictures.toList().also { pictures.clear(); behind = 0 }
    /** The newest picture, and those before it to give back unshown. */
    @Synchronized fun newest(): Pair<Picture, List<Picture>>? {
        val all = pictures.toList().ifEmpty { return null }
        pictures.clear(); behind = 0
        return all.last() to all.dropLast(1)
    }
    @Synchronized fun isEmpty() = pictures.isEmpty()
    private companion object { const val BEHIND_LIMIT = 6 }
}

/**
 * Notices a decoder that takes frames and gives no pictures back, without an error: the picture stands
 * still while everything else goes on. A still screen sends few frames, so both the time and the
 * number of frames since the last picture count.
 */
internal class StallWatch {
    private var sinceUs = 0L
    private var waiting = 0
    /** A frame arrived for the decoder. True when it has stalled. */
    @Synchronized fun frame(nowUs: Long): Boolean {
        if (waiting++ == 0) sinceUs = nowUs
        return waiting >= FRAMES && nowUs - sinceUs >= STALL_US
    }
    /** A picture came out, or the decoder starts anew. */
    @Synchronized fun reset() { waiting = 0 }
    private companion object {
        const val STALL_US = 2_000_000L
        /** More than any decoder keeps back. */
        const val FRAMES = 20
    }
}

/**
 * Whether to open a failed decoder again. The system takes decoders away and drivers fail for a moment;
 * giving up at once dropped the format although it worked. Failing again and again means it is broken.
 */
internal class Reopens {
    private val at = ArrayDeque<Long>()
    /** How many configurations to skip: one that fails before showing much is not tried again. */
    var skip = 0; private set
    fun allow(nowUs: Long, decodedSinceOpen: Int): Boolean {
        while (at.peekFirst()?.let { nowUs - it > WINDOW_US } == true) at.removeFirst()
        if (at.size >= LIMIT) return false
        at.addLast(nowUs)
        if (decodedSinceOpen < 30) skip++
        return true
    }
    private companion object {
        const val LIMIT = 3
        const val WINDOW_US = 60_000_000L
    }
}
