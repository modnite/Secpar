package com.pcremote.prs

import org.junit.Assert.assertEquals
import org.junit.Test

class AudioReserveTest {
    @Test fun aLoneRunDryKeepsTheReserve() {
        val r = AudioReserve()
        r.ranDry(1_000_000)
        assertEquals(30, r.ms)
    }

    @Test fun anOutputSmallerThanTheReserveStillStarts() {
        assertEquals(1920, AudioPlayer.startFrames(2880, 1920)) // 60 ms wanted, 40 ms fits
        assertEquals(1440, AudioPlayer.startFrames(1440, 1920))
        assertEquals(1440, AudioPlayer.startFrames(1440, 0)) // size unknown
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

    @Test fun aSilentHostDoesNotGrowIt() {
        val r = AudioReserve()
        r.ranDry(1_000_000)
        r.ranDry(5_000_000)
        assertEquals(50, r.ms)
        r.hostWasSilent()
        assertEquals(30, r.ms)
        r.ranDry(9_000_000)
        assertEquals("the one before still counts", 50, r.ms)
    }
}
