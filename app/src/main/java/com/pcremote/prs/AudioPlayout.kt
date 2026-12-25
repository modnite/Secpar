package com.pcremote.prs

/** Deadlines follow capture time, not the number of packets that survived a stall. */
internal object AudioPlayout {
    const val MAX_LATENCY_US = 80_000L
    // Packet transit age and queued output are separate limits. Adding them
    // flushes a healthy reserve during jitter and can prevent re-priming.
    // Only audio from a real stall is discarded: Wi-Fi on phones and TVs holds packets for 200-300 ms
    // at times, and discarding them (and resetting the output) cut out a second or two where the
    // desktop client, which only bounds its queue, played on. The queue limits below keep the delay.
    const val MAX_PACKET_AGE_US = 400_000L
    data class Decision(val reset: Boolean, val discard: Boolean)
    fun decide(captureUs: Long?, nowUs: Long, queuedFrames: Long): Decision {
        val age = captureUs?.let { (nowUs - it).coerceAtLeast(0) }
        val stale = age != null && age > MAX_PACKET_AGE_US
        val queuedUs = queuedFrames.coerceAtLeast(0) * 1_000_000 / AudioPlayer.RATE
        return Decision(stale || queuedUs > MAX_LATENCY_US, stale)
    }
}

/**
 * Sound that only makes everything late, on an AudioTrack: after a burst, or with a host clock that
 * runs faster, packets pile up in front of a full output and never drain. What was waiting even at
 * the shortest moment of [WINDOW_US] was not needed.
 */
internal class SoundBacklog {
    private var low = Long.MAX_VALUE
    private var sinceUs = 0L
    private var drop = 0

    fun clear() { low = Long.MAX_VALUE; drop = 0 }

    /** Whether to leave out the packet at hand; [frames] wait before it and [keep] should. */
    fun skip(frames: Long, keep: Int, nowUs: Long): Boolean {
        if (drop > 0) { drop--; return true }
        if (low == Long.MAX_VALUE) sinceUs = nowUs
        low = minOf(low, frames)
        if (nowUs - sinceUs < WINDOW_US) return false
        drop = ((low - keep) / PACKET).coerceIn(0, 12).toInt()
        low = Long.MAX_VALUE
        if (drop == 0) return false
        drop--
        return true
    }

    companion object {
        const val WINDOW_US = 5_000_000L
        private const val PACKET = AudioPlayer.RATE / 100
    }
}
