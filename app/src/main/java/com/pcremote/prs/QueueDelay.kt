package com.pcremote.prs

/**
 * How much later than usual video frames arrive: capture (host clock) to first shard (this
 * clock), minus the smallest such gap of the last 30-60 s. The clocks' offset cancels out; a rising
 * value is a queue filling on the path, which the host's bitrate control answers before it
 * overflows into loss. The window is long so a slowly filling queue still shows; a new route
 * starts over ([reset]). Same as the desktop client's `QueueDelay`.
 */
class QueueDelay {
    private val base = arrayOfNulls<Long>(2)
    private var bucketAtUs = Long.MIN_VALUE
    private var sum = 0L
    private var n = 0L

    fun add(captureUs: Long, arrivedUs: Long) {
        if (captureUs == 0L) return
        val gap = arrivedUs - captureUs
        if (bucketAtUs == Long.MIN_VALUE) bucketAtUs = arrivedUs
        if (arrivedUs - bucketAtUs >= BUCKET_US) { base[0] = base[1]; base[1] = null; bucketAtUs = arrivedUs }
        base[1] = minOf(base[1] ?: gap, gap)
        val b = listOfNotNull(base[0], base[1]).minOrNull() ?: gap
        sum += gap - b; n++
    }

    /** A new route (relay or direct) has its own usual delay. */
    fun reset() { base[0] = null; base[1] = null; bucketAtUs = Long.MIN_VALUE; sum = 0; n = 0 }

    /** The average since the last call, ms (0 without frames). */
    fun takeMs(): Int {
        val ms = if (n == 0L) 0L else sum / n / 1000
        sum = 0; n = 0
        return ms.coerceIn(0, 65535).toInt()
    }

    private companion object { const val BUCKET_US = 30_000_000L }
}
