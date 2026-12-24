package com.pcremote.prs

/**
 * Fills a short gap in the sound: repeats the last pitch period heard, for up to [MAX] packets of
 * 10 ms, the last one fading out. The platform's Opus decoder has no way to ask for its own guess.
 */
internal class PcmGuess {
    private val left = FloatArray(KEEP)
    private val right = FloatArray(KEEP)
    private var kept = 0
    private var period = 0
    private var at = 0
    /** Guessed since the last real packet. */
    var count = 0; private set
    private val out = ByteArray(FRAMES * 4)

    fun clear() { kept = 0; count = 0 }

    /** The packet just played: 16-bit stereo. */
    fun heard(pcm: ByteArray, size: Int) {
        count = 0
        val n = minOf(size / 4, KEEP)
        for (side in listOf(left, right)) System.arraycopy(side, n, side, 0, KEEP - n)
        for (i in 0 until n) {
            left[KEEP - n + i] = PcmFade.sample(pcm, size - (n - i) * 4).toFloat()
            right[KEEP - n + i] = PcmFade.sample(pcm, size - (n - i) * 4 + 2).toFloat()
        }
        kept = minOf(kept + n, KEEP)
    }

    /** The next 10 ms, or null once there is nothing left to say. [fade] ends the last one in silence. */
    fun next(fade: Boolean = true): ByteArray? {
        if (count >= MAX || kept < KEEP) return null
        if (count == 0) { period = findPeriod(); at = 0 }
        val end = fade && count == MAX - 1
        for (i in 0 until FRAMES) {
            // Starts where the last sample left off and eases into the repeated period.
            val ease = if (count == 0 && i < EASE) 1f - i.toFloat() / EASE else 0f
            val volume = if (end) 1f - (i + 1f) / FRAMES else 1f
            put(i * 4, (cycle(left) + ease * (left[KEEP - 1] - left[KEEP - 1 - period])) * volume)
            put(i * 4 + 2, (cycle(right) + ease * (right[KEEP - 1] - right[KEEP - 1 - period])) * volume)
            at = (at + 1) % period
        }
        count++
        return out
    }

    /** The last period, its end blended into what came before its start so that it joins up with itself. */
    private fun cycle(side: FloatArray): Float {
        val blend = period / 4
        val into = at - (period - blend)
        val own = side[KEEP - period + at]
        if (into < 0) return own
        val w = (into + 1f) / (blend + 1)
        return own * (1 - w) + side[KEEP - 2 * period + at] * w
    }

    private fun put(i: Int, v: Float) {
        val s = v.toInt().coerceIn(-32768, 32767)
        out[i] = s.toByte(); out[i + 1] = (s shr 8).toByte()
    }

    private fun mid(i: Int) = left[i] + right[i]

    /** How far back the last [MATCH] frames repeat best: coarse first, then to the sample. */
    private fun findPeriod(): Int {
        val coarse = (MIN_PERIOD..MAX_PERIOD step 4).maxByOrNull { likeness(it, 4) }!!
        return (maxOf(MIN_PERIOD, coarse - 3)..minOf(MAX_PERIOD, coarse + 3)).maxByOrNull { likeness(it, 1) }!!
    }

    private fun likeness(lag: Int, step: Int): Float {
        var same = 0f; var energy = 1f
        for (i in KEEP - MATCH until KEEP step step) { val past = mid(i - lag); same += mid(i) * past; energy += past * past }
        return same / kotlin.math.sqrt(energy)
    }

    companion object {
        const val MAX = 4
        const val FRAMES = AudioPlayer.RATE / 100
        private const val EASE = AudioPlayer.RATE / 200
        private const val MIN_PERIOD = AudioPlayer.RATE / 400 // 2.5 ms
        private const val MAX_PERIOD = AudioPlayer.RATE / 67 // 15 ms
        private const val MATCH = AudioPlayer.RATE / 100
        private const val KEEP = AudioPlayer.RATE * 32 / 1000
    }
}
