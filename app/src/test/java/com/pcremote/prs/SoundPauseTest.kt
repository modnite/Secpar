package com.pcremote.prs

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class SoundPauseTest {
    @Test fun a_silent_host_is_told_from_lost_packets() {
        assertFalse("steady sound", SoundPause.before(5, 1_000_000, 6, 1_010_000))
        assertTrue("silent for a second", SoundPause.before(5, 1_000_000, 6, 2_000_000))
        assertFalse("packets lost", SoundPause.before(5, 1_000_000, 9, 1_040_000))
        assertTrue("numbers wrap", SoundPause.before(Int.MAX_VALUE, 0, Int.MIN_VALUE, 50_000))
    }

    @Test fun a_report_says_when_the_sound_is_off() {
        assertEquals(8 + 0, Receiver.reportBytes(1, 0, 0, 0, 0)[16].toInt())
        assertEquals(8 + 1, Receiver.reportBytes(1, 0, 0, 0, 0, muted = true)[16].toInt())
        assertEquals(8 + 2, Receiver.reportBytes(1, 0, 0, 0, 0, wired = true)[16].toInt())
        assertEquals(8 + 3, Receiver.reportBytes(1, 0, 0, 0, 0, muted = true, wired = true)[16].toInt())
        assertEquals(8 + 4, Receiver.reportBytes(1, 0, 0, 0, 0, twice = true)[16].toInt())
    }
}
