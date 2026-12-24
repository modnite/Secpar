package com.pcremote.modes

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class YieldingTest {
    private var now = 0L

    /**
     * A link of [link] kbps with a stream that needs [stream] and a transfer that sends as fast as it
     * may, [disk] kbps at most. Returns the transfer's average over the last half and the share of
     * reports in it that found the link full.
     */
    private fun play(s: Yielding.State, link: Double, disk: Double, stream: Int, secs: Int, remote: Boolean): Pair<Double, Double> {
        var queued = 0.0; var sent = 0.0; var late = 0; var free = now
        val ticks = secs * 100
        for (i in 0 until ticks) {
            now += 10
            queued += stream / 100.0
            var tick = 0.0
            while (free <= now && tick < disk / 100) {
                val piece = s.piece(64 * 1024)
                free = now + s.pass(piece)
                tick += piece * 8 / 1000.0
            }
            queued += tick
            if (i >= ticks / 2) sent += tick
            queued = maxOf(0.0, queued - link / 100)
            if (i % 10 == 0) {
                val ms = (queued * 1000 / link).toInt()
                if (i >= ticks / 2 && ms >= 20) late++
                s.report(Yielding.Report(remote, stream, 0, ms, 20))
            }
        }
        return sent / (secs / 2.0) to late / (ticks / 20.0)
    }

    @Test fun `a slow link stays the stream's`() {
        val (rate, late) = play(Yielding.State { now }.apply { report(Yielding.Report(true, 10_000, 0, 0, 20)) }, 20_000.0, 1e6, 10_000, 60, true)
        assertTrue("uses the room: $rate", rate > 4_000)
        assertTrue("the stream is rarely held up: $late", late < 0.15)
    }

    @Test fun `a fast local link never notices`() {
        val s = Yielding.State { now }
        val (rate, _) = play(s, 900_000.0, 400_000.0, 30_000, 10, false)
        assertTrue("$rate", rate > 390_000)
        assertNull(s.limit)
    }

    @Test fun `only streams on the same way hold a transfer`() {
        val far = Yielding.Transfer("a") { true }; val near = Yielding.Transfer("a") { false }
        assertEquals(1_000_000, far.piece(1_000_000))
        val stream = Yielding.Stream("b")
        stream.report(Yielding.Report(true, 10_000, 0, 0, 20))
        assertTrue(far.shared()); assertFalse(near.shared())
        assertTrue(far.piece(1_000_000) < 10_000)
        stream.close()
        assertFalse(far.shared())
    }

    @Test fun `local addresses`() {
        assertTrue(Yielding.isLocal("192.168.1.4")); assertTrue(Yielding.isLocal("10.1.2.3"))
        assertFalse(Yielding.isLocal("100.64.1.1")); assertFalse(Yielding.isLocal("8.8.8.8"))
        assertFalse(Yielding.isLocal("relay")); assertFalse(Yielding.isLocal("host.example")); assertFalse(Yielding.isLocal(null))
    }
}
