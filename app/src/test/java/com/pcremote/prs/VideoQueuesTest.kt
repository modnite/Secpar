package com.pcremote.prs

import org.junit.Assert.*
import org.junit.Test

class VideoQueuesTest {
    private fun frame(id: Int, key: Boolean = false, time: Long = 1_000L) =
        Frame(id, FrameHeader(1, time, key, 1), byteArrayOf(0), time)

    @Test fun overflowWaitsForAKeyframeAndDoesNotFeedBrokenDependencies() {
        val queue = VideoInputQueue(60)
        assertTrue(queue.offer(frame(0, true), 1_000).accepted)
        // A burst of frames released together after a Wi-Fi hold fits (400 ms at 60 fps).
        for (i in 1..23) assertTrue(queue.offer(frame(i), 1_000L + i * 100).accepted)
        val overflow = queue.offer(frame(24), 7_000)
        assertFalse(overflow.accepted); assertTrue(overflow.requestKey)
        assertNull(queue.poll(8_000))
        val dependent = queue.offer(frame(25), 9_000)
        assertFalse(dependent.accepted); assertFalse(dependent.requestKey)
        assertTrue(queue.offer(frame(26, true, 10_000), 10_000).accepted)
        assertEquals(26, queue.poll(11_000)?.id)
    }

    @Test fun framesHeldBehindALostOneAreDecodedWhenTheyAreReleasedTogether() {
        // They were complete up to 300 ms ago and waited for a resend, so their age says nothing
        // about the decoder. Counting it threw every such burst away and froze the picture.
        val queue = VideoInputQueue(60)
        queue.offer(frame(0, true), 1_000)
        assertEquals(0, queue.poll(2_000)?.id)
        for (i in 1..18) assertTrue(queue.offer(frame(i, time = i * 16_667L), 310_000).accepted)
        for (i in 1..18) assertEquals(i, queue.poll(310_000L + i * 5_000)?.id)
        assertFalse(queue.needsKey(401_000))
    }

    @Test fun stalledInputIsExpiredEvenWithOnlyOneQueuedFrame() {
        val queue = VideoInputQueue(120)
        queue.opened(0)
        queue.offer(frame(0, true), 1_000)
        assertNotNull(queue.poll(80_000)) // a 79 ms hold is ridden out now
        queue.offer(frame(1, true, 90_000), 90_000)
        assertNull(queue.poll(341_000))
        assertTrue(queue.needsKey(341_000))
        assertFalse(queue.offer(frame(2, time = 342_000), 342_000).accepted)
    }

    @Test fun recoveryRequestsAreRetriedButRateLimited() {
        val queue = VideoInputQueue(60)
        assertTrue(queue.offer(frame(1), 1_000).requestKey)
        assertFalse(queue.offer(frame(2), 250_999).requestKey)
        assertTrue(queue.offer(frame(3), 251_000).requestKey)
    }

    @Test fun aNewKeyframeSafelyReplacesQueuedOldPictures() {
        val queue = VideoInputQueue(60)
        queue.offer(frame(0, true), 1_000)
        queue.offer(frame(1), 2_000)
        queue.offer(frame(2, true, 3_000), 3_000)
        assertEquals(2, queue.poll(4_000)?.id)
        assertNull(queue.poll(4_000))
    }

    @Test fun outputBurstRetainsOnlyTwoPicturesAndReleasesTheOlderLease() {
        val queue = VideoOutputQueue(120)
        assertNull(queue.offer(VideoOutputQueue.Picture(0, 1)))
        assertNull(queue.offer(VideoOutputQueue.Picture(1, 2)))
        assertEquals(0, queue.offer(VideoOutputQueue.Picture(2, 3))?.index)
        assertEquals(1, queue.poll(0)?.index)
        assertEquals(2, queue.poll(16_666_667)?.index)
        assertTrue(queue.isEmpty())
    }

    @Test fun sixtyFpsOnA120HzDisplayDoesNotPresentTwiceInAdjacentRefreshes() {
        val queue = VideoOutputQueue(60)
        queue.offer(VideoOutputQueue.Picture(0, 1)); queue.offer(VideoOutputQueue.Picture(1, 2))
        assertEquals(0, queue.poll(0)?.index)
        assertNull(queue.poll(8_333_333))
        assertEquals(1, queue.poll(16_666_667)?.index)
    }

    @Test fun a60HzDisplayNeverPlaysBackA120FpsBurstInBetweenRefreshes() {
        val queue = VideoOutputQueue(120)
        for (frame in 0..29) queue.offer(VideoOutputQueue.Picture(frame, frame.toLong()))
        assertEquals(28, queue.poll(1_000_000_000)?.index)
        assertEquals(29, queue.poll(1_016_666_667)?.index)
        assertNull(queue.poll(1_033_333_334))
    }

    @Test fun teardownReturnsEveryOutstandingOutputBuffer() {
        val queue = VideoOutputQueue(60)
        queue.offer(VideoOutputQueue.Picture(4, 1)); queue.offer(VideoOutputQueue.Picture(9, 2))
        assertEquals(listOf(4, 9), queue.clear().map { it.index })
        assertTrue(queue.isEmpty()); assertTrue(queue.clear().isEmpty())
    }

    @Test
    fun aNewFrameRateChangesTheSpacingOfARunningStream() {
        val queue = VideoOutputQueue(30)
        val vsync = 1_000_000_000L / 60
        queue.offer(VideoOutputQueue.Picture(1, 1)); queue.offer(VideoOutputQueue.Picture(2, 2))
        org.junit.Assert.assertNotNull(queue.poll(0))
        org.junit.Assert.assertNull(queue.poll(vsync))
        queue.fps = 60
        org.junit.Assert.assertNotNull(queue.poll(vsync))
    }

    @Test fun framesAreKeptWhileTheDecoderIsStillOpening() {
        val queue = VideoInputQueue(60)
        queue.offer(frame(0, true), 1_000)
        for (i in 1..20) assertTrue(queue.offer(frame(i), 1_000L + i * 16_667).accepted)
        queue.opened(340_000)
        for (i in 0..20) assertEquals(i, queue.poll(341_000)?.id)
        // Once it runs, a frame that waits this long means it can't keep up.
        queue.offer(frame(21), 350_000)
        assertNull(queue.poll(700_000))
    }

    @Test fun aReopenedDecoderStartsAtAKeyframe() {
        val queue = VideoInputQueue(60)
        queue.offer(frame(0, true), 1_000); queue.opened(1_000)
        queue.reopening(900_000)
        assertFalse(queue.offer(frame(1), 910_000).accepted)
        assertNull(queue.first())
        // It comes while the old decoder is still closing: the new one starts from it.
        assertTrue(queue.offer(frame(2, true), 920_000).accepted)
        assertTrue(queue.offer(frame(3), 930_000).accepted)
        assertEquals(2, queue.first()?.id)
    }

    /** Pictures shown in ten seconds of a steady stream at [fps] on a display at [hz]. */
    private fun shown(fps: Int, hz: Int): Int {
        val queue = VideoOutputQueue(fps)
        var next = 0
        var shown = 0
        for (refresh in 0 until hz * 10) {
            val now = refresh * 1_000_000_000L / hz
            while (next * 1_000_000_000L / fps + 2_000_000 <= now) queue.offer(VideoOutputQueue.Picture(next++, 0))
            if (queue.poll(now) != null) shown++
        }
        return shown
    }

    @Test fun everyPictureIsShownOnDisplaysThatAreNoMultipleOfTheStream() {
        for ((fps, hz) in listOf(60 to 60, 60 to 90, 60 to 120, 60 to 144, 90 to 120, 120 to 144, 120 to 165, 30 to 90))
            assertTrue("$fps fps on $hz Hz showed ${shown(fps, hz)}", shown(fps, hz) >= fps * 10 - 3)
    }

    /** Pictures lost in 90 seconds of 60 fps on a 60 Hz display, when they arrive as unevenly as over Wi-Fi. */
    @Test fun unevenArrivalCostsFewPicturesAt60Hz() {
        for (seed in 0 until 10) {
            val random = java.util.Random(seed.toLong())
            val frame = 1_000_000_000L / 60
            var last = 0L
            val arrivals = LongArray(90 * 60) { i ->
                val late = Math.abs(random.nextGaussian()) * 3e6 + if (random.nextInt(100) == 0) 8e6 + random.nextDouble() * 22e6 else 0.0
                last = maxOf(last + 500_000, i * frame + late.toLong()); last
            }
            val queue = VideoOutputQueue(60)
            var next = 0
            var lost = 0
            for (refresh in 0L until 90 * 60) {
                while (next < arrivals.size && arrivals[next] <= refresh * frame + 5_000_000) {
                    if (queue.offer(VideoOutputQueue.Picture(next++, 0)) != null) lost++
                }
                queue.poll(refresh * frame)
            }
            assertTrue("seed $seed lost $lost", lost <= 40)
        }
    }

    @Test fun aDecoderThatTakesFramesAndGivesNoneBackHasStalled() {
        val watch = StallWatch()
        for (i in 0 until 120) assertFalse(watch.frame(i * 16_667L))
        assertTrue(watch.frame(2_000_100))
        watch.reset()
        assertFalse(watch.frame(2_100_000))
        // A still screen: a frame now and then, and the decoder may keep the last ones back.
        watch.reset()
        for (i in 0 until 10) assertFalse(watch.frame(i * 1_000_000L))
    }

    @Test fun aDecoderIsOpenedAgainAFewTimesAndThenGivenUp() {
        val reopens = Reopens()
        assertTrue(reopens.allow(0, 5_000)); assertEquals(0, reopens.skip)
        assertTrue(reopens.allow(10_000_000, 3)); assertEquals(1, reopens.skip)
        assertTrue(reopens.allow(20_000_000, 0))
        assertFalse(reopens.allow(30_000_000, 0))
        assertTrue(Reopens().run { repeat(3) { allow(0, 100) }; allow(61_000_000, 100) })
    }

    @Test fun aViewIsWaitedForUntilTheDecoderBeforeLetsGo() {
        val view = Any()
        val first = SurfaceHold.takeKey(view)
        assertTrue(first.await(0))
        val second = SurfaceHold.takeKey(view)
        assertFalse(second.await(20))
        Thread { Thread.sleep(50); first.free() }.start()
        assertTrue(second.await(2_000))
        second.free()
        assertTrue(SurfaceHold.takeKey(view).await(0))
    }

    @Test fun `the fastest pacing takes the newest picture and gives the others back`() {
        val q = VideoOutputQueue(60)
        org.junit.Assert.assertNull(q.newest())
        q.offer(VideoOutputQueue.Picture(1, 1)); q.offer(VideoOutputQueue.Picture(2, 2))
        val (shown, older) = q.newest()!!
        org.junit.Assert.assertEquals(2, shown.index); org.junit.Assert.assertEquals(listOf(1), older.map { it.index })
        org.junit.Assert.assertTrue(q.isEmpty())
    }
}
