package com.pcremote.prs

import android.content.Context
import android.os.Build
import android.os.PerformanceHintManager
import android.util.Log

/** The app's own time on each frame, for the log: average, the 95th percentile and the worst. */
class FrameTimes(private val keep: Int = 1200) {
    private val samples = LongArray(keep)
    private var count = 0

    fun add(ns: Long) { if (count < keep) samples[count++] = ns }

    /** "avg 0.8 p95 1.6 max 4.2 ms", and starts over; null when no frame came. */
    fun take(): String? {
        if (count == 0) return null
        val sorted = samples.copyOf(count).also { it.sort() }
        count = 0
        fun ms(ns: Long) = "%.1f".format(java.util.Locale.ROOT, ns / 1e6)
        return "avg ${ms(sorted.average().toLong())} p95 ${ms(sorted[(sorted.size * 95 - 1) / 100])} max ${ms(sorted.last())} ms"
    }
}

/**
 * Tells Android how long the stream's threads take on each frame, so it keeps the processor fast
 * enough for them and no faster (PerformanceHintManager, Android 12 and later; phones without it
 * run as before). One lives as long as its decoder, so nothing is asked outside a stream.
 */
class FrameHints private constructor(private val session: PerformanceHintManager.Session) {
    fun report(ns: Long) { runCatching { session.reportActualWorkDuration(ns.coerceAtLeast(1)) } }
    fun close() { runCatching { session.close() } }

    companion object {
        /** Work longer than this is the decoder starting or a stall, not a frame. */
        const val NOT_A_FRAME_NS = 100_000_000L

        /**
         * The time one frame may take here: a quarter of a refresh. The rest belongs to the video
         * chip and the wait for the screen, and a looser target would let the processor slow down
         * until the stream lags.
         */
        fun targetNs(fps: Int): Long = 1_000_000_000L / fps.coerceIn(24, 240) / 4

        fun open(context: Context?, threads: IntArray, fps: Int): FrameHints? {
            if (context == null || Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return null
            val session = runCatching {
                context.getSystemService(PerformanceHintManager::class.java)?.createHintSession(threads, targetNs(fps))
            }.getOrNull()
            Log.i("PcrVideo", "performance hints ${if (session != null) "on" else "not on this device"}")
            return session?.let(::FrameHints)
        }
    }
}
