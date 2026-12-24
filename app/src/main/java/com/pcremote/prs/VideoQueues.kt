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
    var resyncs = 0; private set
    private var lastRequestUs = Long.MIN_VALUE / 2
    data class Admission(val accepted: Boolean, val requestKey: Boolean)

    fun offer(frame: Frame, nowUs: Long): Admission {
        if (frame.header.keyframe) {
            // This is a safe point to discard older compressed pictures.
            drop()
            waitingForKey = false
        } else if (waitingForKey) return Admission(false, request(nowUs))
        if (frames.size >= capacity || since.peekFirst()?.let { nowUs - it > budgetUs } == true) {
            resyncs++
            drop()
            waitingForKey = true
            return Admission(false, request(nowUs))
        }
        frames.addLast(frame); since.addLast(nowUs)
        return Admission(true, false)
    }
    fun poll(nowUs: Long): Frame? {
        if (since.peekFirst()?.let { nowUs - it > budgetUs } == true) {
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
    private var lastRenderNs: Long? = null
    @Synchronized fun offer(picture: Picture): Picture? {
        val dropped = if (pictures.size == 2) pictures.removeFirst() else null
        pictures.addLast(picture)
        return dropped
    }
    @Synchronized fun poll(vsyncNs: Long): Picture? {
        if (lastRenderNs?.let { vsyncNs - it < minSpacingNs } == true) return null
        val picture = pictures.pollFirst() ?: return null
        lastRenderNs = vsyncNs
        return picture
    }
    @Synchronized fun clear(): List<Picture> = pictures.toList().also { pictures.clear() }
    @Synchronized fun isEmpty() = pictures.isEmpty()
}
