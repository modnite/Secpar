package com.pcremote.stream2

import com.pcremote.modes.FingerScroll
import com.pcremote.agent.Msg
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class StreamLimitsTest {
    @Test fun `heat steps down at severe, again after a minute, and back once it has been cool for one`() {
        val h = HeatSteps()
        assertFalse(h.update(2, 0))
        assertTrue(h.update(3, 1_000)); assertEquals(1, h.steps)
        assertFalse(h.update(4, 30_000))
        assertTrue(h.update(3, 61_000)); assertEquals(2, h.steps)
        assertFalse(h.update(5, 200_000))
        assertFalse(h.update(1, 210_000))
        assertFalse(h.update(2, 260_000)) // warm again: the minute starts over
        assertFalse(h.update(0, 270_000))
        assertTrue(h.update(0, 330_000)); assertEquals(1, h.steps)
        assertTrue(h.update(0, 390_000)); assertEquals(0, h.steps)
        assertFalse(h.update(0, 500_000))
    }

    @Test fun `a quality picked by hand while hot stands for a minute`() {
        val h = HeatSteps(); h.update(3, 0); h.picked(5_000)
        assertEquals(0, h.steps); assertTrue(h.held(64_000)); assertFalse(h.held(65_000))
    }

    @Test fun `heat takes the frame rate first, then a size, and never raises the bitrate`() {
        val r = StreamRequest(1920, 1080, 120, 50_000)
        assertEquals(r, HeatSteps.cooler(r, 0, 1080))
        assertEquals(60, HeatSteps.cooler(r, 1, 1080).fps)
        assertEquals(20_000, HeatSteps.cooler(r, 1, 1080).maxKbps)
        HeatSteps.cooler(r, 2, 1080).let { assertEquals(1280 to 720, it.w to it.h) }
        val low = StreamRequest(1280, 720, 60, 5_000)
        assertEquals(low, HeatSteps.cooler(low, 2, 720))
        // The host's own size.
        HeatSteps.cooler(StreamRequest(0, 0, 60, 80_000), 1, 1440).let { assertEquals(1920 to 1080, it.w to it.h) }
    }

    @Test fun `the screen is only switched when it stayed slower than the stream`() {
        val modes = listOf(ScreenMode(1, 1080, 2400, 60f), ScreenMode(2, 1080, 2400, 120f), ScreenMode(3, 1440, 3200, 120f), ScreenMode(4, 1080, 2400, 90f))
        assertEquals(0, screenModeFor(60, modes[0], modes))
        assertEquals(2, screenModeFor(120, modes[0], modes))
        assertEquals(4, screenModeFor(90, modes[0], modes))
        assertEquals(0, screenModeFor(120, modes[1], modes))
        assertEquals(0, screenModeFor(120, modes[0], modes.take(1)))
    }

    @Test fun `a stream hidden by a lock comes back once, within five minutes`() {
        StreamReturn.hidden("pc", 1_000)
        assertEquals("pc", StreamReturn.take(200_000)); assertNull(StreamReturn.take(200_001))
        StreamReturn.hidden("pc", 0); assertNull(StreamReturn.take(300_000))
    }

    @Test fun `fine scrolling loses nothing and keeps its direction`() {
        val s = FingerScroll(fine = true, slop = 8f); s.start()
        val out = (1..30).mapNotNull { s.move(if (it > 10) 5f else 0f, 2f) }
        assertEquals(0, out.sumOf { it.dx }); assertEquals(240, out.sumOf { it.dy })
        assertTrue(out.size > 10)
        s.start()
        assertEquals(Msg.MouseScroll(0, -40), s.move(-10f, 1f))
        val whole = FingerScroll(fine = false, slop = 8f); whole.start()
        assertNull(whole.move(0f, 20f)); assertEquals(Msg.MouseScroll(120), whole.move(0f, 15f))
    }
}
