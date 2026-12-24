package com.pcremote.prs

/**
 * How much audio is held before playback starts again after the output ran dry. A fixed 30 ms
 * was too little on a jittery path: each late burst ran the output dry, the reset and re-prime cut
 * the sound, and the next burst did it again, a pulse every few seconds (owner, 2026-12-11; 38
 * resets in 2.5 minutes). Each run-dry soon after another adds 20 ms, up to [MAX_MS] (under
 * [AudioPlayout.MAX_LATENCY_US]); every 30 s without one gives 10 ms back.
 */
internal class AudioReserve(private val minMs: Int = 30) {
    var ms = minMs; private set
    private var lastDryUs = Long.MIN_VALUE / 2
    private var calmSinceUs = Long.MIN_VALUE / 2

    private var before: Triple<Int, Long, Long>? = null

    /** The output ran dry at [nowUs]. */
    fun ranDry(nowUs: Long) {
        before = Triple(ms, lastDryUs, calmSinceUs)
        if (nowUs - lastDryUs < REPEAT_US) ms = (ms + STEP_MS).coerceAtMost(MAX_MS)
        lastDryUs = nowUs
        calmSinceUs = nowUs
    }

    /** The host had been silent: the last run-dry was for lack of sound, not packets. */
    fun hostWasSilent() {
        before?.let { ms = it.first; lastDryUs = it.second; calmSinceUs = it.third }
        before = null
    }

    /** Playing normally at [nowUs]: gives some of the reserve back after a calm stretch. */
    fun playing(nowUs: Long) {
        if (ms > minMs && nowUs - calmSinceUs >= CALM_US) { ms = (ms - BACK_MS).coerceAtLeast(minMs); calmSinceUs = nowUs }
    }

    fun frames(rate: Int) = rate * ms / 1000

    companion object {
        const val MAX_MS = 60
        private const val STEP_MS = 20
        private const val BACK_MS = 10
        private const val REPEAT_US = 10_000_000L
        private const val CALM_US = 30_000_000L
    }
}
