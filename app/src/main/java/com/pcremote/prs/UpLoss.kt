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

    /** [plain] is the whole PROBE answer; older hosts send only 16 bytes. */
    fun onAnswer(plain: ByteArray) {
        if (plain.size < 24) return
        val b = ByteBuffer.wrap(plain, 16, 8)
        val received = b.int.toLong() and 0xFFFFFFFFL
        val high = b.int.toLong() and 0xFFFFFFFFL
        last?.let { (r0, h0) ->
            if (high < h0 || received < r0) window.clear()
            else if (high > h0) {
                val skipped = tests.count { (it.toLong() and 0xFFFFFFFFL) in (h0 + 1)..high }
                window.addLast(((high - h0) - skipped).coerceAtLeast(0) to received - r0)
                if (window.size > 10) window.removeFirst()
            }
        }
        tests.removeAll { (it.toLong() and 0xFFFFFFFFL) <= high }
        last = received to high
    }

    /** Lost share over the last few seconds in percent, or -1 before the host has answered twice. */
    fun pct(): Float {
        val expected = window.sumOf { it.first }
        if (expected <= 0) return -1f
        val got = window.sumOf { it.second }
        return ((expected - got).coerceAtLeast(0) * 1000 / expected).coerceAtMost(1000) / 10f
    }
}
