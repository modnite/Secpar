package com.pcremote.prs

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class FrameHintsTest {
    @Test fun summarisesAndStartsOver() {
        val t = FrameTimes()
        assertNull(t.take())
        for (ms in 1..100) t.add(ms * 1_000_000L)
        assertEquals("avg 50.5 p95 95.0 max 100.0 ms", t.take())
        assertNull(t.take())
        t.add(2_000_000)
        assertEquals("avg 2.0 p95 2.0 max 2.0 ms", t.take())
    }

    @Test fun keepsNoMoreThanItsRoom() {
        val t = FrameTimes(keep = 2)
        repeat(5) { t.add(1_000_000L * (it + 1)) }
        assertEquals("avg 1.5 p95 2.0 max 2.0 ms", t.take())
    }

    @Test fun targetFollowsTheFrameRate() {
        assertEquals(4_166_666L, FrameHints.targetNs(60))
        assertEquals(2_083_333L, FrameHints.targetNs(120))
        assertEquals(FrameHints.targetNs(24), FrameHints.targetNs(0))
    }
}
