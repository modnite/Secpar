package com.pcremote.prs

import java.nio.ByteBuffer

/**
 * Loss on the way up (this device to the host), as crates/secpar-stream/src/uplink.rs: hosts from
 * 4.3.2 put the packets they received and the highest packet number after their PROBE answer
 * (bytes 16-23). Path tests go another way, so they are taken out of what the host should have seen.
 */
class UpLoss {
    private val tests = ArrayDeque<Int>()
    private var last: Pair<Long, Long>? = null
    private val window = ArrayDeque<Pair<Long, Long>>()

    fun sentTest(seq: Int) {
        tests.addLast(seq)
        if (tests.size > 256) tests.removeFirst()
    }

    /**
     * [plain] is the whole PROBE answer; older hosts send only 16 bytes. Returns the packets that
     * should have reached the host since the last answer and how many didn't; at least the PROBE did.
     */
    fun onAnswer(plain: ByteArray): Pair<Int, Int> {
        var since = 1 to 0
        if (plain.size < 24) return since
        val b = ByteBuffer.wrap(plain, 16, 8)
        val received = b.int.toLong() and 0xFFFFFFFFL
        val high = b.int.toLong() and 0xFFFFFFFFL
        last?.let { (r0, h0) ->
            if (high < h0 || received < r0) window.clear()
            else if (high > h0) {
                val skipped = tests.count { (it.toLong() and 0xFFFFFFFFL) in (h0 + 1)..high }
                val expected = ((high - h0) - skipped).coerceAtLeast(0)
                window.addLast(expected to received - r0)
                since = expected.coerceIn(1, 1_000_000).toInt() to (expected - (received - r0)).coerceIn(0, 1_000_000).toInt()
                if (window.size > 10) window.removeFirst()
            }
        }
        tests.removeAll { (it.toLong() and 0xFFFFFFFFL) <= high }
        last = received to high
        return since
    }

    /** Lost share over the last few seconds in percent, or -1 before the host has answered twice. */
    fun pct(): Float {
        val expected = window.sumOf { it.first }
        if (expected <= 0) return -1f
        val got = window.sumOf { it.second }
        return ((expected - got).coerceAtLeast(0) * 1000 / expected).coerceAtMost(1000) / 10f
    }
}
