package com.pcremote.prs

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import java.net.InetSocketAddress

class DirectTimesTest {
    private val a = InetSocketAddress("192.0.2.1", 47800)
    private val b = InetSocketAddress("192.0.2.2", 47800)

    @Test fun `direct returns after three answers in a row unless clearly slower`() {
        val d = DirectTimes()
        repeat(2) { d.round(); d.answer(a, 50) }
        assertNull("two are not enough", d.good(50))
        d.round(); d.answer(a, 50)
        assertEquals(a, d.good(50))
        assertEquals("15 ms slower still beats the relay's limits", a, d.good(35))
        assertNull(d.good(30))
        repeat(3) { d.round(); d.answer(a, 50); d.answer(b, 20) }
        assertEquals("the quicker address", b, d.good(50))
        d.round() // nothing answers this one
        d.round()
        assertNull(d.good(50))
    }

    @Test fun `a blocked direct path is tried less often`() {
        val d = DirectTimes()
        repeat(12) { d.round() }
        assertEquals(5_000_000L, d.everyUs)
        d.answer(a, 9); d.round()
        assertEquals(1_000_000L, d.everyUs)
    }
}
