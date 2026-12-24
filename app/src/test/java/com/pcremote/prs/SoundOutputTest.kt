package com.pcremote.prs

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class SoundOutputTest {
    /** Before Android 12 a track starts only once full, and above 80 ms the player empties it. */
    @Test fun `a large Bluetooth buffer fills before the player empties it`() {
        val used = TrackOut.usedFrames(9600).toLong() // 200 ms
        assertTrue("never full before the reset", AudioPlayout.decide(0, 0, 9600).reset)
        assertFalse(AudioPlayout.decide(0, 0, used).reset)
        assertEquals(1920, TrackOut.usedFrames(1920))
    }

    /** One packet every 10 ms for [seconds]; [waiting] is what waits before each. Returns the packets left out. */
    private fun run(b: SoundBacklog, seconds: Int, waiting: (Int) -> Long) =
        (0 until seconds * 100).count { b.skip(waiting(it), 2400, it * 10_000L) }

    @Test fun `a lasting backlog is cut back to what is kept`() {
        var now = 0L; var queued = 7200L // 150 ms after a burst
        val b = SoundBacklog()
        repeat(2000) { if (b.skip(queued, 2400, now)) queued -= 480; now += 10_000 }
        assertEquals(2400, queued)
    }

    @Test fun `bursts that drain again are left alone`() {
        assertEquals(0, run(SoundBacklog(), 30) { if (it % 100 < 90) 7200 else 960 })
        assertEquals(0, run(SoundBacklog(), 30) { 2400 })
    }
}
