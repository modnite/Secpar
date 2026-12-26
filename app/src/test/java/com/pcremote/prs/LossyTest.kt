package com.pcremote.prs

import org.junit.Assert.*
import org.junit.Test

/** As the tests in crates/secpar-client/src/lossy.rs. */
class LossyTest {
    private class Run(val breaks: Boolean = true) {
        val l = Lossy(); var now = 10_000_000L; var tests = 0; var broken = 0L

        /** Seconds until [until], with one packet in [own] lost here and one test in [other] lost there (0: none). */
        fun go(seconds: Int, own: Int, other: Int, until: (Lossy, Long) -> Boolean): Long? {
            val began = now
            while (now < began + seconds * 1_000_000L) {
                now += 100_000
                val missing = if (own > 0) 100L / own else 0
                if (breaks && missing > 0 && now % 1_000_000 == 0L) broken++
                l.report(now, 100, missing, broken)
                if (l.testDue(now)) {
                    tests++
                    l.sent(now)
                    if (own == 0 || tests % own != 0) l.answer(now, false)
                    if (other == 0 || tests % other != 0) l.answer(now, true)
                }
                if (until(l, now)) return (now - began) / 1_000_000
            }
            return null
        }
    }
    private val leave = { l: Lossy, now: Long -> l.leave(now, 15f) }
    private val back = { l: Lossy, now: Long -> l.mayReturn(now) }

    @Test fun `a losing direct path is left for a clean relay after a minute`() {
        val r = Run()
        assertTrue(r.go(120, 20, 0, leave)!! in 54..62)
        assertFalse("a relay can't carry that much", r.l.leave(r.now, 40f))
    }

    @Test fun `the stream stays when the relay loses as much, or resends repair it`() {
        assertNull(Run().go(600, 20, 20, leave))
        assertNull(Run().go(600, 20, 40, leave))
        assertNull(Run(breaks = false).go(300, 20, 0, leave))
        val clean = Run()
        assertNull(clean.go(300, 0, 0, leave))
        assertEquals(0, clean.tests)
    }

    @Test fun `it returns after a clean minute and stays away twice as long the next time`() {
        val r = Run()
        r.go(120, 20, 0, leave)!!
        r.l.left(r.now)
        assertNull(r.go(300, 0, 20, back))
        assertTrue(r.go(120, 0, 0, back)!! <= 62)
        r.l.moved()
        assertTrue(r.l.mayReturn(r.now))
        r.go(120, 20, 0, leave)!!
        r.l.left(r.now)
        assertTrue(r.go(300, 0, 0, back)!! in 119..122)
    }
}
