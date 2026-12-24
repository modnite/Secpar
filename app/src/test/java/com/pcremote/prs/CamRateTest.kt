package com.pcremote.prs

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/** The same cases as crates/secpar-stream/src/camera.rs. */
class CamRateTest {
    private fun kept(times: List<Long>, fps: Int) = CamPace().let { pace -> times.count { pace.due(it, fps) } }

    @Test fun unevenPicturesFromAThirtyFpsCameraAllGo() {
        val jitter = longArrayOf(0, 4_000, -5_000, 3_000, -4_000)
        assertTrue(kept((0..299).map { it * 33_333L + 10_000 + jitter[it % 5] }, 30) >= 298)
    }

    @Test fun aSixtyFpsCameraIsHalvedAndALowerStepThinsOut() {
        for ((fps, want) in listOf(30 to 300, 15 to 150, 10 to 100)) {
            val n = kept((0..599).map { it * 16_667L }, fps)
            assertTrue("$fps fps kept $n", kotlin.math.abs(n - want) <= want / 20)
        }
    }

    private fun run(rate: CamRate, fromUs: Long, seconds: Int, lost: Int, queue: Int): Long {
        for (i in 1..seconds * 2) rate.answer(fromUs + i * 500_000L, 1000, lost, queue)
        return fromUs + seconds * 1_000_000L
    }

    @Test fun lossMakesPicturesSmallerAndACleanLinkBringsThemBack() {
        val rate = CamRate(true, 0)
        assertEquals(CamRate.STEPS[0], rate.step)
        var t = run(rate, 0, 3, 80, 0)
        assertEquals(CamRate.STEPS[6], rate.step)
        t = run(rate, t, 4, 0, 5)
        assertEquals("not at once", CamRate.STEPS[6], rate.step)
        run(rate, t, 40, 0, 5)
        assertEquals(CamRate.STEPS[0], rate.step)
    }

    @Test fun aStepUpThatFailsWaitsLongerTheNextTime() {
        val rate = CamRate(false, 0)
        var t = run(rate, 0, 6, 0, 0)
        assertEquals(CamRate.STEPS[2], rate.step)
        t = run(rate, t, 1, 0, 60)
        assertEquals(CamRate.STEPS[3], rate.step)
        t = run(rate, t, 7, 0, 0)
        assertEquals("still waiting", CamRate.STEPS[3], rate.step)
        run(rate, t, 5, 0, 0)
        assertEquals(CamRate.STEPS[2], rate.step)
    }

    @Test fun aLongerWayToTheHostIsNotTakenForAQueueForEver() {
        val rate = CamRate(true, 0)
        var t = run(rate, 0, 10, 0, 5)
        t = run(rate, t, 20, 0, 90)
        assertEquals(CamRate.STEPS[6], rate.step)
        run(rate, t, 200, 0, 90)
        assertEquals(CamRate.STEPS[0], rate.step)
    }

    @Test fun oneLostPacketOrOneSlowAnswerChangesNothing() {
        val rate = CamRate(true, 0)
        rate.answer(500_000, 10, 1, 200)
        rate.answer(1_000_000, 10, 0, 3)
        assertEquals(CamRate.STEPS[0], rate.step)
    }

    /** The same bytes as crates/secpar-stream/src/camera.rs makes, which the hosts read. */
    @Test fun sparePacketsAreTheOnesTheHostReads() {
        val picture = ByteArray(80_000) { (it * 31 + it / 700).toByte() }
        val spares = CamSpares.of(picture, 10)
        assertEquals(8, spares.size)
        val sum: Int = spares.fold(7) { all, p -> p.fold(all) { h, b -> h * 31 + (b.toInt() and 0xFF) } }
        assertEquals(914941696, sum)
        assertEquals(0, CamSpares.of(picture, 0).size)
    }

    @Test fun sparePacketsStartWithTheFirstLossAndStopAfterACleanMinute() {
        val s = CamSpares()
        s.answer(0, 100, 0)
        assertEquals(0, s.percent(0))
        s.answer(1, 200, 1)
        assertEquals(10, s.percent(1))
        s.answer(2, 100, 20)
        assertEquals(25, s.percent(2))
        s.answer(30_000_000, 100, 0)
        assertEquals(10, s.percent(30_000_000))
        assertEquals(0, s.percent(61_000_000))
    }
}
