package com.pcremote.prs

import java.nio.ByteBuffer

/**
 * Where a stream's delay comes from, as `secpar-stream/src/delay.rs`: the host sends its own times
 * after its probe answer (bytes 32-37), and each frame's capture time gives the way over the
 * network. Older hosts send none: then only host and network together are known.
 */
class Delay {
    /** Up to a frame's arrival, in ms. [host]: capture, encode and send; [network] holds the host's part without it. */
    data class Arrival(val host: List<Float>?, val network: Float)

    private data class Answer(val atUs: Long, val rttUs: Long, val offsetUs: Long)
    private val clock = ArrayDeque<Answer>()
    private var host: List<Float>? = null
    private var sum = 0L
    private var n = 0
    private var total: Float? = null

    /** A probe answer: our clock, its round trip and the whole plaintext. */
    fun answer(nowUs: Long, rttUs: Long, plain: ByteArray) {
        val b = ByteBuffer.wrap(plain)
        clock.addLast(Answer(nowUs, rttUs, b.getLong(0) + rttUs / 2 - nowUs))
        while (clock.size > 32 || nowUs - clock.first().atUs > 10_000_000) clock.removeFirst()
        if (plain.size < 38) return
        val parts = List(3) { (b.getShort(32 + it * 2).toInt() and 0xFFFF) / 10f }
        if (parts.any { it != 0f }) host = host?.let { old -> old.zip(parts) { o, p -> o + (p - o) * STEP } } ?: parts
    }

    /** A complete frame arrived. */
    fun frame(nowUs: Long, captureUs: Long) {
        // The quickest answer has the least queueing in it, so half of it is closest to one way.
        val offset = clock.minByOrNull { it.rttUs }?.offsetUs ?: return
        val took = nowUs + offset - captureUs
        if (took in 0 until 5_000_000) { sum += took; n++ }
    }

    /** The numbers to show now; null before the first frames and answers. */
    fun arrival(): Arrival? {
        if (n > 0) {
            val ms = sum / n / 1000f
            total = total?.let { it + (ms - it) * STEP } ?: ms
            sum = 0; n = 0
        }
        return total?.let { Arrival(host, (it - (host?.sum() ?: 0f)).coerceAtLeast(0f)) }
    }

    companion object {
        private const val STEP = 0.3f

        /** Each part's name and ms in the order a frame goes through them; a part nobody measured (null) is left out. */
        fun parts(arrival: Arrival?, decode: Float?, display: Float?): List<Pair<String, Float>> = buildList {
            arrival?.host?.let { (capture, encode, send) -> add("Capture" to capture); add("Encode" to encode); add("Send" to send) }
            arrival?.let { add((if (it.host != null) "Network" else "Host and network") to it.network) }
            decode?.let { add("Decode" to it) }
            display?.let { add("Display" to it) }
        }

        fun label(ms: Float) = if (ms < 0.5f) "<1 ms" else String.format(java.util.Locale.ROOT, "%.0f ms", ms)
    }
}
