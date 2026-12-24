package com.pcremote.prs

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.sin

class PcmGuessTest {
    private fun tone(from: Int, hz: Double = 220.0) = ByteArray(480 * 4).also { b ->
        for (i in 0 until 480) for (ch in 0..1) {
            val s = value(from + i, hz)
            b[i * 4 + ch * 2] = s.toByte(); b[i * 4 + ch * 2 + 1] = (s shr 8).toByte()
        }
    }
    private fun value(at: Int, hz: Double) = (sin(at * hz * 2 * PI / 48_000) * 8000).toInt()

    @Test fun carriesATonesPitchOnWithoutAClick() {
        for (hz in listOf(110.0, 220.0, 440.0, 1000.0)) {
            val guess = PcmGuess()
            for (n in 0..4) guess.heard(tone(n * 480, hz), 1920)
            val next = guess.next()!!
            for (i in 0 until 480) assertEquals("$hz Hz at $i", value(2400 + i, hz).toDouble(), PcmFade.sample(next, i * 4).toDouble(), 900.0)
        }
    }

    @Test fun fortyMillisecondsThenSilence() {
        val guess = PcmGuess()
        for (n in 0..4) guess.heard(tone(n * 480), 1920)
        var last = value(2399, 220.0)
        for (n in 1..4) {
            val pcm = guess.next()!!
            for (i in 0 until 480) { val s = PcmFade.sample(pcm, i * 4); assertTrue("step at $n/$i", abs(s - last) < 500); last = s }
        }
        assertEquals(0, last)
        assertNull(guess.next())
        guess.heard(tone(0), 1920)
        assertEquals(0, guess.count)
        assertTrue("ready for the next gap", guess.next() != null)
    }

    @Test fun nothingToRepeatRightAfterTheStart() {
        val guess = PcmGuess()
        guess.heard(tone(0), 1920)
        assertNull(guess.next())
    }

    @Test fun silenceStaysSilent() {
        val guess = PcmGuess()
        repeat(4) { guess.heard(ByteArray(1920), 1920) }
        assertTrue(guess.next()!!.all { it == 0.toByte() })
    }
}
