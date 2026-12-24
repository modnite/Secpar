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
}
