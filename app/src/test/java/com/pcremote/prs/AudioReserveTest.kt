package com.pcremote.prs

import org.junit.Assert.assertEquals
import org.junit.Test

class AudioReserveTest {
    @Test fun aLoneRunDryKeepsTheReserve() {
        val r = AudioReserve()
        r.ranDry(1_000_000)
        assertEquals(30, r.ms)
    }

    @Test fun repeatedRunDriesGrowItUpToTheCapThenCalmGivesItBack() {
        val r = AudioReserve()
        var t = 0L
        repeat(6) { t += 3_000_000; r.ranDry(t) }
        assertEquals(AudioReserve.MAX_MS, r.ms)
        r.playing(t + 29_000_000); assertEquals(AudioReserve.MAX_MS, r.ms)
        r.playing(t + 30_000_000); assertEquals(AudioReserve.MAX_MS - 10, r.ms)
        r.playing(t + 60_000_000); assertEquals(AudioReserve.MAX_MS - 20, r.ms)
        r.playing(t + 600_000_000); r.playing(t + 900_000_000); r.playing(t + 1_200_000_000)
        assertEquals(30, r.ms)
        assertEquals(1440, r.frames(48_000))
    }
}
