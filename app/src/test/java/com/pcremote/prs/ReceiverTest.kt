package com.pcremote.prs

import com.pcremote.agent.Msg
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.long
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.nio.ByteBuffer
import kotlin.random.Random

/** Host-side packetizer for tests (mirrors host `frame::packetize`). */
fun packetize(frameId: Int, keyframe: Boolean, body: ByteArray, p: Int = 15, captureUs: Long = 0, refresh: Boolean = false, back: Int = 0): List<Pair<Header, ByteArray>> {
    val payload = ByteBuffer.allocate(16 + body.size).putInt(body.size).putLong(captureUs)
        .put(((if (keyframe) 1 else 0) or (if (refresh) 2 else 0)).toByte()).put(1).putShort(back.toShort()).put(body).array()
    val k = maxOf(1, (payload.size + Prs.SHARD - 1) / Prs.SHARD)
    val blocks = Prs.layout(k, p)
    val n = blocks.sumOf { it.first + it.second }
    val out = ArrayList<Pair<Header, ByteArray>>()
    var d = 0
    for ((kb, mb) in blocks) {
        val shards = Array(kb + mb) { ByteArray(Prs.SHARD) }
        for (i in 0 until kb) { val from = d++ * Prs.SHARD; payload.copyInto(shards[i], 0, from, minOf(payload.size, from + Prs.SHARD)) }
        ReedSolomon.of(kb, mb).encode(shards)
        shards.forEachIndexed { j, s -> out += Header(if (j < kb) Prs.VIDEO else Prs.FEC, p, k, 0, frameId, out.size, n) to s }
    }
    return out
}

class FrameAssemblerTest {
    private val frames = ArrayList<Frame>()
    private var idrs = 0
    private val nacks = ArrayList<Pair<Int, List<Int>>>()
    private val a = FrameAssembler({ frames += it }, { idrs++ }, { id, frags -> nacks += id to frags.toList() })

    @Test fun dropsIncompleteFrameAndRequestsIdrOnce() {
        val f1 = packetize(1, true, ByteArray(5000) { it.toByte() }) // k=5, m=1
        f1.drop(2).forEach { (h, d) -> a.onShard(h, d, 0) } // two missing, one parity: not recoverable
        a.tick(100_000); assertEquals("still inside the repair window", 0, idrs)
        assertEquals("the missing shards were asked for", listOf(0, 1), nacks.first().second)
        a.tick(251_000); assertEquals(1, idrs); assertEquals(1, a.dropped)
        a.tick(400_000); assertEquals("one IDR per 250 ms", 1, idrs)
        // a P-frame after the loss would smear: held back
        packetize(2, false, ByteArray(100)).forEach { (h, d) -> a.onShard(h, d, 410_000) }
        assertTrue(frames.isEmpty())
        a.tick(510_000); assertEquals("asks again while still waiting", 2, idrs)
        packetize(3, true, ByteArray(100)).forEach { (h, d) -> a.onShard(h, d, 520_000) }
        assertEquals(listOf(3), frames.map { it.id })
        a.tick(900_000); assertEquals(2, idrs)
        // late shards of old frames are ignored
        f1.take(2).forEach { (h, d) -> a.onShard(h, d, 910_000) }
        assertEquals(1, frames.size)
    }

    @Test fun aResendOnASlowLinkStillArrivesInTime() {
        a.rttUs = 500_000
        packetize(1, true, ByteArray(100)).forEach { (h, d) -> a.onShard(h, d, 0) }
        val second = packetize(2, false, ByteArray(5000) { it.toByte() })
        second.drop(2).forEach { (h, d) -> a.onShard(h, d, 0) }
        packetize(3, false, ByteArray(100)).forEach { (h, d) -> a.onShard(h, d, 16_000) }
        a.tick(520_000); assertEquals("gave up before a resend could be here", 0, idrs)
        second.take(2).forEach { (h, d) -> a.onShard(h, d, 530_000) }
        a.tick(531_000)
        assertEquals(listOf(1, 2, 3), frames.map { it.id })
        assertEquals(0, a.dropped)
    }

    @Test fun aFrameThatNeverArrivedHoldsBackLaterOnesUntilAKeyframe() {
        fun whole(id: Int, key: Boolean, at: Long) = packetize(id, key, ByteArray(100)).forEach { (h, d) -> a.onShard(h, d, at) }
        whole(1, true, 0)
        // Frame 2 sends nothing; frame 3 waits for it a moment, then is held back.
        whole(3, false, 1_000)
        assertEquals("frame 3 waits for frame 2", listOf(1), frames.map { it.id })
        a.tick(125_000)
        assertEquals("frame 3 would decode into smears", listOf(1), frames.map { it.id })
        assertEquals(1, idrs); assertEquals(1, a.dropped)
        whole(4, true, 130_000)
        assertEquals(listOf(1, 4), frames.map { it.id })
        // A late frame that does arrive within the wait is handed out in order.
        whole(6, false, 140_000)
        whole(5, false, 150_000)
        assertEquals(listOf(1, 4, 5, 6), frames.map { it.id })
    }

    @Test fun aGraduallyRefreshingStreamKeepsFlowingThroughLoss() {
        fun whole(id: Int, key: Boolean, at: Long) = packetize(id, key, ByteArray(100), refresh = true).forEach { (h, d) -> a.onShard(h, d, at) }
        whole(1, true, 0)
        // Frame 2 never arrives: frame 3 waits the usual moment, then decodes without a keyframe.
        whole(3, false, 1_000)
        a.tick(125_000)
        assertEquals(listOf(1, 3), frames.map { it.id })
        // Frame 4 loses its packets for good: frame 5 follows once the repair window passes.
        packetize(4, false, ByteArray(5000), refresh = true).take(1).forEach { (h, d) -> a.onShard(h, d, 130_000) }
        whole(5, false, 131_000)
        a.tick(400_000)
        assertEquals(listOf(1, 3, 5), frames.map { it.id })
        // Each loss asks the host for a refresh sweep (here counted with key frame requests).
        assertEquals(2, idrs); assertEquals(2, a.dropped)
    }

    @Test fun anUnansweredAskBringsTheSweepEarlyAndALongWaitAKeyFrame() {
        val asked = ArrayList<String>()
        fun fresh() = FrameAssembler({}, { asked += "key" }, { _, _ -> }, onRecover = { asked += "sweep" }).apply { rttUs = 100_000 }
        fun FrameAssembler.whole(id: Int) = packetize(id, id == 1, ByteArray(100), refresh = true).forEach { (h, d) -> onShard(h, d, 0) }
        var b = fresh()
        b.whole(1); b.whole(3) // 2 is gone
        b.tick(5_000); b.tick(120_000)
        assertTrue(asked.isEmpty())
        b.tick(151_000)
        assertEquals(listOf("sweep"), asked)
        b.tick(200_000) // given up, and the sweep is on its way
        assertEquals(listOf("sweep"), asked)
        asked.clear(); b = fresh()
        b.whole(1); for (id in 3..12) b.whole(id)
        b.tick(200_000)
        assertEquals(listOf("key"), asked)
    }

    @Test fun framesBrokenByALossStayHiddenUntilTheSweepHeals() {
        // A P-slice, or with sweep a recovery point SEI of 3 frames (ue(3) = 00100).
        fun body(sweep: Boolean) = (if (sweep) byteArrayOf(0, 0, 1, 6, 6, 1, 0b0010_0000, 0x80.toByte()) else ByteArray(0)) + byteArrayOf(0, 0, 1, 0x41, 9, 9)
        fun whole(id: Int, at: Long, sweep: Boolean = false) { packetize(id, id == 1, body(sweep), refresh = true).forEach { (h, d) -> a.onShard(h, d, at) }; a.tick(at + 121_000) }
        whole(1, 0)
        whole(3, 1_000) // frame 2 lost
        whole(4, 40_000)
        whole(5, 41_000, sweep = true)
        whole(6, 42_000); whole(7, 43_000); whole(8, 44_000)
        assertEquals(listOf(1 to true, 3 to false, 4 to false, 5 to false, 6 to false, 7 to false, 8 to true), frames.map { it.id to !it.conceal })
        assertEquals(5, a.concealed)
        assertEquals("one sweep asked for", 1, idrs)
        a.tick(2_000_000); assertEquals("healed: no more asks", 1, idrs)
        // Frame 9 lost and no sweep comes: asked again every 300 ms, shown again after 700 ms.
        whole(10, 2_000_000)
        a.tick(2_430_000); assertEquals(3, idrs)
        whole(11, 2_900_000)
        assertTrue(frames.last().id == 11 && !frames.last().conceal)
    }

    @Test fun aFrameFromAnOlderPictureHealsWhatWasLostAfterThatOne() {
        fun show(id: Int, back: Int = 0): Pair<Boolean, Int?> {
            packetize(id, id == 1, byteArrayOf(0, 0, 1, 0x41, 9, 9), refresh = true, back = back).forEach { (h, d) -> a.onShard(h, d, id * 1_000L) }
            a.tick(id * 1_000L + 121_000)
            assertEquals(id, frames.last().id)
            return !frames.last().conceal to a.lostFrom
        }
        assertEquals(true to 2, show(1)); assertEquals(true to 3, show(2))
        // 3 and 5 are lost: the first one counts until the picture is whole.
        assertEquals(false to 3, show(4)); assertEquals(false to 3, show(6))
        assertEquals("made from 4, which was broken", false to 3, show(7, back = 3))
        assertEquals("made from 3 itself", false to 3, show(8, back = 5))
        assertEquals("made from 2", true to 10, show(9, back = 7))
        assertEquals(true to 11, show(10))
    }

    @Test fun requestsAfterALossNameTheFrame() {
        assertArrayEquals(byteArrayOf(1, 1, 2, 3, 4), Receiver.repairRequest(true, 0x01020304))
        assertArrayEquals(byteArrayOf(0, 0, 0, 0, 7), Receiver.repairRequest(false, 7))
        assertArrayEquals(byteArrayOf(1), Receiver.repairRequest(true, null))
        assertArrayEquals(ByteArray(0), Receiver.repairRequest(false, null))
        assertEquals(300, FrameHeader.decode(packetize(1, false, ByteArray(4), refresh = true, back = 300)[0].second)!!.back)
    }

    @Test fun aFrameThatSentNothingIsAskedForWhole() {
        packetize(1, true, ByteArray(100)).forEach { (h, d) -> a.onShard(h, d, 0) }
        packetize(3, false, ByteArray(100)).forEach { (h, d) -> a.onShard(h, d, 1_000) }
        a.tick(5_000)
        assertEquals(listOf(2 to emptyList<Int>()), nacks)
        packetize(2, false, ByteArray(100)).forEach { (h, d) -> a.onShard(h, d, 10_000) }
        assertEquals(listOf(1, 2, 3), frames.map { it.id }); assertEquals(0, idrs)
    }

    private fun FrameAssembler.whole(id: Int, key: Boolean, at: Long, refresh: Boolean = false) = packetize(id, key, ByteArray(100), refresh = refresh).forEach { (h, d) -> onShard(h, d, at) }

    @Test fun aCompleteKeyFrameWaitsForNothing() {
        a.rttUs = 300_000
        a.whole(1, true, 0)
        packetize(2, false, ByteArray(5000)).take(1).forEach { (h, d) -> a.onShard(h, d, 10_000) } // broken
        a.whole(3, false, 20_000) // held behind it
        // 4 sent nothing at all
        a.whole(5, true, 30_000)
        assertEquals(listOf(1, 5), frames.map { it.id })
        assertEquals("2, 3 and 4", 3, a.dropped)
        assertEquals("a key frame is here: none is asked for", 0, idrs)
        a.whole(6, false, 40_000)
        a.tick(2_000_000)
        assertEquals(listOf(1, 5, 6), frames.map { it.id }); assertEquals(0, idrs)
    }

    @Test fun aKeyFrameAfterALossOnARefreshingStreamAsksForNoSweep() {
        a.whole(1, true, 0, refresh = true)
        a.whole(3, true, 1_000, refresh = true) // 2 sent nothing
        a.tick(1_000_000)
        assertEquals(listOf(1, 3), frames.map { it.id }); assertEquals(0, idrs)
        assertFalse(frames.last().conceal)
    }

    @Test fun aSweepAskedForTooSoonIsAskedForWhenItMayBe() {
        val at = ArrayList<Long>(); var now = 0L
        val b = FrameAssembler({}, { }, onRecover = { at += now })
        b.rttUs = 20_000
        fun tickTo(until: Long) { while (now < until) { now += 1_000; b.tick(now) } }
        b.whole(1, true, 0, refresh = true)
        b.whole(3, false, 1_000, refresh = true); tickTo(130_000)
        assertEquals(1, at.size)
        b.whole(5, false, 131_000, refresh = true); tickTo(300_000) // lost 120 ms later, too soon
        assertEquals(1, at.size)
        tickTo(at[0] + 251_000)
        assertEquals("250 ms after the first", listOf(at[0], at[0] + 250_000), at)
    }

    @Test fun repeatedLossesDoNotHideThePictureForGood() {
        a.whole(1, true, 0, refresh = true)
        var hidden = 0; var most = 0
        for (id in 2..180) {
            val at = id * 16_667L
            val before = frames.size
            a.tick(at)
            if (id % 10 != 5) a.whole(id, false, at, refresh = true)
            for (f in frames.drop(before)) { hidden = if (f.conceal) hidden + 1 else 0; most = maxOf(most, hidden) }
        }
        assertTrue("hidden for $most frames", most in 10..60)
    }

    @Test fun onAFarPathSweepsAreGivenTheTimeTheyTake() {
        val at = ArrayList<Long>(); var now = 0L; var hidden = 0L
        val b = FrameAssembler({ frames += it; if (it.conceal && hidden == 0L) hidden = now }, { }, onRecover = { at += now })
        b.rttUs = 400_000
        b.whole(1, true, 0, refresh = true)
        b.whole(3, false, 1_000, refresh = true)
        while (now < 2_000_000) { now += 1_000; b.tick(now) }
        assertEquals("round trip and 200 ms", 600_000L, at[1] - at[0])
        b.whole(4, false, hidden + 990_000, refresh = true); assertTrue(frames.last().conceal)
        b.whole(5, false, hidden + 1_010_000, refresh = true); assertFalse(frames.last().conceal)
    }

    @Test fun aLongGapIsAskedForWholeAndAHopelessOneNotAtAll() {
        a.rttUs = 80_000
        a.whole(1, true, 0)
        a.whole(26, false, 1_000)
        a.tick(5_000)
        assertEquals((2..25).toList(), nacks.map { it.first })
        for (id in 2..25) a.whole(id, false, 85_000)
        assertEquals((1..26).toList(), frames.map { it.id })
        nacks.clear()
        a.whole(200, false, 100_000)
        a.tick(110_000)
        assertTrue(nacks.isEmpty())
    }

    @Test fun theQueueIsMeasuredWhenAFrameIsCompleteAndNotFromResends() {
        val arrivals = ArrayList<Pair<Int, Long>>()
        val b = FrameAssembler({ frames += it }, { }, onArrival = { arrivals += it.id to it.firstUs })
        b.rttUs = 300_000
        b.whole(1, true, 0)
        val two = packetize(2, false, ByteArray(5000))
        two.take(1).forEach { (h, d) -> b.onShard(h, d, 16_000) }
        b.whole(4, false, 48_000) // 3 sent nothing; 4 waits for both
        b.tick(60_000)
        assertEquals(listOf(1), frames.map { it.id })
        assertEquals("known while it still waits", listOf(1 to 0L, 4 to 48_000L), arrivals)
        two.drop(1).forEach { (h, d) -> b.onShard(h, d, 360_000) }
        b.whole(3, false, 361_000)
        assertEquals(listOf(1, 2, 3, 4), frames.map { it.id })
        assertEquals("not frame 3, which came 300 ms late", listOf(1, 4, 2), arrivals.map { it.first })
    }

    @Test fun at120FpsAFrameWaitsOutAFarResend() {
        a.rttUs = 200_000
        a.whole(1, true, 0)
        val late = (2..34).map { packetize(it, false, ByteArray(5000)) }
        late.forEachIndexed { i, f -> f.take(1).forEach { (h, d) -> a.onShard(h, d, i * 8_333L) } }
        late.forEach { f -> f.drop(1).forEach { (h, d) -> a.onShard(h, d, 290_000) } }
        assertEquals((1..34).toList(), frames.map { it.id }); assertEquals(0, a.dropped)
    }

    @Test fun repairTimesGoByTheSmallestOfTheLastFourRoundTrips() {
        for (ms in listOf(30, 700, 650, 600)) a.onRtt(ms * 1000L)
        assertEquals(30_000L, a.rttUs)
        a.onRtt(500_000); assertEquals(500_000L, a.rttUs)
        a.newRoute(); assertEquals("until it is measured", 500_000L, a.rttUs)
        a.onRtt(900_000); assertEquals(900_000L, a.rttUs)
    }

    @Test fun recoveryFrameCountsFromH264AndHevc() {
        assertEquals(5, recoveryFrames(1, byteArrayOf(0, 0, 0, 1, 0x67, 1, 0, 0, 1, 6, 5, 2, 9, 9, 6, 1, 0b0011_0100, 0x80.toByte(), 0, 0, 1, 0x65, 0x88.toByte())))
        assertEquals(null, recoveryFrames(1, byteArrayOf(0, 0, 1, 6, 5, 1, 7, 0x80.toByte(), 0, 0, 1, 0x41, 1)))
        assertEquals(6, recoveryFrames(2, byteArrayOf(0, 0, 1, 0x4e, 1, 6, 1, 0b0001_1000, 0x80.toByte())))
    }

    @Test fun aFrameRidesOutAWifiBurstOnAFastLan() {
        a.rttUs = 3_000
        packetize(1, true, ByteArray(100)).forEach { (h, d) -> a.onShard(h, d, 0) }
        val f2 = packetize(2, false, ByteArray(3000))
        f2.take(1).forEach { (h, d) -> a.onShard(h, d, 1_000) }
        packetize(3, false, ByteArray(100)).forEach { (h, d) -> a.onShard(h, d, 2_000) }
        // The link is gone for 200 ms: every ask in it is lost, and they spread out across it.
        var t = 2_000L
        while (t < 200_000) { t += 1_000; a.tick(t) }
        assertEquals("asks spread out: ${nacks.size}", 4, nacks.count { it.first == 2 })
        assertEquals(0, a.dropped); assertEquals(0, idrs)
        f2.drop(1).forEach { (h, d) -> a.onShard(h, d, 210_000) }
        assertEquals(listOf(1, 2, 3), frames.map { it.id })
    }

    @Test fun laterFrameWaitsForResentShards() {
        packetize(1, true, ByteArray(100)).forEach { (h, d) -> a.onShard(h, d, 0) }
        val f2 = packetize(2, false, ByteArray(3000))
        f2.take(1).forEach { (h, d) -> a.onShard(h, d, 1000) }
        packetize(3, false, ByteArray(100)).forEach { (h, d) -> a.onShard(h, d, 5000) }
        assertEquals("frame 3 waits behind frame 2", listOf(1), frames.map { it.id })
        assertEquals(2, nacks.single().first)
        f2.drop(1).forEach { (h, d) -> a.onShard(h, d, 30_000) }
        assertEquals(listOf(1, 2, 3), frames.map { it.id })
        assertEquals(0, a.dropped); assertEquals(0, idrs)
    }

    @Test fun laterFrameOvertakesWhenRepairFails() {
        packetize(1, true, ByteArray(100)).forEach { (h, d) -> a.onShard(h, d, 0) }
        packetize(2, false, ByteArray(3000)).take(1).forEach { (h, d) -> a.onShard(h, d, 1000) }
        packetize(3, false, ByteArray(100)).forEach { (h, d) -> a.onShard(h, d, 2000) }
        a.tick(300_000)
        assertEquals(listOf(1), frames.map { it.id })
        assertEquals(1, a.dropped); assertEquals(1, idrs)
    }

    @Test fun rebuildsWithFecUnderLoss() {
        val rnd = Random(7)
        for (id in 1..40) {
            val body = ByteArray(rnd.nextInt(1, 200_000)).also(rnd::nextBytes)
            val pkts = packetize(id, id == 1, body, p = 30).shuffled(rnd)
            // lose up to ~20% of each block's shards, but never more than its parity
            val lost = HashSet<Int>()
            var at = 0
            for ((kb, mb) in Prs.layout(pkts[0].first.k, 30)) {
                (at until at + kb + mb).shuffled(rnd).take(minOf(mb, (kb + mb) / 5)).forEach { lost += it }
                at += kb + mb
            }
            pkts.filter { it.first.frag !in lost }.forEach { (h, d) -> a.onShard(h, d, id * 16_000L) }
            assertArrayEquals("frame $id", body, frames.last().data)
        }
        assertEquals(40, frames.size); assertEquals(0, a.dropped); assertEquals(0, idrs)
    }

    @Test fun ignoresGarbageShapes() {
        val (h, d) = packetize(1, true, ByteArray(10))[0]
        a.onShard(h.copy(count = 99), d, 0)
        a.onShard(h.copy(k = 0), d, 0)
        a.onShard(h, d.copyOf(10), 0)
        a.tick(100_000)
        assertEquals(0, frames.size); assertEquals(0, a.dropped)
    }
}

class ReceiverTest {
    private class FakeTransport : Transport {
        // The receiver's thread adds while the test reads.
        val sent: MutableList<ByteArray> = java.util.Collections.synchronizedList(ArrayList())
        val times: MutableList<Long> = java.util.Collections.synchronizedList(ArrayList())
        override fun send(b: ByteArray) { times += System.nanoTime(); sent += b }
        override fun receive(buf: ByteArray, timeoutMs: Int) = -1
        var confirms = 0
        var lost = 0
        var relayOpen = false
        override fun confirm() { confirms++ }
        var ownRelay = false
        override fun lost(): Boolean { lost++; return ownRelay }
        override fun otherPathReady() = relayOpen
        override fun sendOther(b: ByteArray) { sent += b }
        override fun close() {}
    }

    private val key = ByteArray(32) { 1 }
    private val host = Crypt(key, 99)
    private val t = FakeTransport()
    private val frames = ArrayList<Frame>()
    private val gone = ArrayList<Boolean>()
    private var silent = 0
    private val r = Receiver(t, Crypt(key, 99), object : ReceiverListener {
        override fun onFrame(f: Frame) { frames += f }
        override fun onSilent() { silent++ }
        override fun onGone(answered: Boolean) { gone += answered }
    }, clock = { camAt })
    private var camAt = 0L
    private var hostSeq = 0

    private fun fromHost(h: Header, plain: ByteArray, now: Long, seq: Int = hostSeq++) {
        val pkt = host.seal(Crypt.HOST_TO_PHONE, h.copy(seq = seq), plain)
        r.onPacket(pkt, pkt.size, now)
    }
    private fun sentOf(typ: Int) = synchronized(t.sent) { t.sent.toList() }.mapNotNull { host.open(Crypt.PHONE_TO_HOST, it) }.filter { it.first.typ == typ }

    /** Pictures come whole and in order, numbered on through one capture after another. */
    @Test fun cameraPicturesGoOutInTurnsAndKeepCounting() {
        val one = ByteArray(Prs.SHARD * 9 + 5) { 1 }
        val two = ByteArray(Prs.SHARD * 2) { 2 }
        r.sendCam(one)
        val until = System.nanoTime() + 2_000_000_000
        while (t.sent.size < 10 && System.nanoTime() < until) Thread.sleep(5)
        assertTrue("not all at once", t.times[9] - t.times[0] > 10_000_000)
        r.sendCam(two)
        while (t.sent.size < 12 && System.nanoTime() < until) Thread.sleep(5)
        val sent = sentOf(Prs.CAM)
        assertEquals(List(10) { 1 to it } + List(2) { 2 to it }, sent.map { (h, _) -> h.frameId to h.frag })
        assertArrayEquals(one, sent.take(10).fold(ByteArray(0)) { all, (_, piece) -> all + piece })
        // More pictures than there is time for: the ones that waited are left out, none comes in half.
        repeat(50) { r.sendCam(one) }
        Thread.sleep(200)
        val rest = sentOf(Prs.CAM).drop(12).groupBy { it.first.frameId }
        assertTrue("${rest.size} of 50", rest.size in 1..10)
        assertEquals(List(rest.size) { 10 }, rest.values.map { it.size })
    }

    @Test fun h264PicturesWaitInLineAndAreNeverSkipped() {
        val picture = ByteArray(3000).also { it[11] = 1; it[12] = 0x41 }
        assertTrue(r.camRoom)
        repeat(12) { r.sendCam(picture) }
        assertTrue("too many: the next one is a full one", r.camFullAsked())
        assertFalse(r.camFullAsked())
        Thread.sleep(700); r.flush()
        val numbers = sentOf(Prs.CAM).map { it.first.frameId }.distinct()
        assertTrue("$numbers", numbers.size in 8..10)
        assertEquals((1..numbers.size).toList(), numbers)
        assertTrue(r.camRoom)
        r.askCamFull(); assertTrue(r.camFullAsked())
    }

    @Test fun h264IsForTheInternetAndHostsThatTakeIt() {
        r.camStarts(); assertFalse("an older host", r.camVideo)
        r.cam264 = true
        r.camStarts(); assertTrue("nothing says it is near", r.camVideo)
        assertFalse(CamRate.asVideo(true, CamRate.STEPS[1]))
        assertTrue(CamRate.asVideo(true, CamRate.STEPS[2]))
        assertEquals(listOf(5000, 9000), listOf(720, 1080).map { CamRate.STEPS[0].kbps(it) })
    }

    @Test fun cameraPicturesFollowTheWayUp() {
        var received = 0; var high = 0
        fun answer(now: Long, lost: Int) {
            high += 1000; received += 1000 - lost
            fromHost(Header(Prs.PROBE), ByteBuffer.allocate(32).putLong(1).putLong(now - 2_000).putInt(received).putInt(high).array(), now)
        }
        fun after(from: Long, seconds: Int, lost: Int): CamStep {
            for (i in 1..seconds * 2) { r.sendCam(ByteArray(10)); camAt = from + i * 500_000L; answer(camAt, lost) }
            return r.camStep
        }
        assertEquals(CamRate.STEPS[0], after(1_000_000, 3, 0))
        assertEquals(CamRate.STEPS[6], after(10_000_000, 4, 80))
        // Packets get lost: spare ones go along, once the host says it takes them.
        r.flush(); Thread.sleep(50); t.sent.clear()
        r.sendCam(ByteArray(3000)); Thread.sleep(100); r.flush()
        assertEquals(listOf(0, 1, 2), sentOf(Prs.CAM).map { it.first.frag })
        t.sent.clear(); r.camSpare = true
        r.sendCam(ByteArray(3000)); Thread.sleep(100); r.flush()
        assertEquals(listOf(0, 1, 2, 3), sentOf(Prs.CAM).map { it.first.frag })
        assertEquals(listOf(3, 3, 3, 3), sentOf(Prs.CAM).map { it.first.count })
    }

    private class PathTransport : Transport {
        val sent = ArrayList<ByteArray>()
        val other = ArrayList<ByteArray>()
        var confirms = 0
        var switches = 0
        override fun send(b: ByteArray) { sent += b }
        override fun receive(buf: ByteArray, timeoutMs: Int) = -1
        override fun close() {}
        override fun confirm() { confirms++ }
        override fun otherPathReady() = true
        override fun sendOther(b: ByteArray) { other += b }
        override fun switchPath() { switches++ }
    }

    @Test fun aQuickerOtherPathTakesOverAndItsRepliesNeverMoveTheStream() {
        val pt = PathTransport()
        val rx = Receiver(pt, Crypt(key, 99), object : ReceiverListener { override fun onFrame(f: Frame) {} }, clock = { 0 })
        rx.pathTest = true
        var seq = 0
        fun reply(flags: Int, echo: Long, now: Long) {
            val pkt = host.seal(Crypt.HOST_TO_PHONE, Header(Prs.PROBE, flags = flags, seq = seq++), ByteBuffer.allocate(16).putLong(1).putLong(echo).array())
            rx.onPacket(pkt, pkt.size, now)
        }
        var now = 1_000_000L
        for (i in 0 until 6) {
            reply(0, now - 90_000, now)               // current path: 90 ms
            reply(Prs.PATH_TEST, now - 30_000, now)   // other path: 30 ms
            rx.step(now)
            now += 1_000_000
        }
        assertEquals("only normal replies confirm the peer", 6, pt.confirms)
        assertTrue(pt.other.any { host.open(Crypt.PHONE_TO_HOST, it)?.first?.flags == Prs.PATH_TEST })
        assertEquals(1, pt.switches)
    }

    @Test fun aRelayedStreamGoesDirectOnceTheComputersOwnAddressAnswers() {
        val own = java.net.InetSocketAddress("192.0.2.1", 47800)
        val tested = mutableListOf<java.net.InetSocketAddress>()
        var moved: java.net.InetSocketAddress? = null
        val pt = object : Transport {
            override fun send(b: ByteArray) {}
            override fun receive(buf: ByteArray, timeoutMs: Int) = -1
            override fun close() {}
            override fun directPaths() = if (moved == null) listOf(own) else emptyList()
            override fun directSource() = own
            override fun sendDirect(b: ByteArray, to: java.net.InetSocketAddress) { tested += to }
            override fun switchDirect(to: java.net.InetSocketAddress) { moved = to }
        }
        val rx = Receiver(pt, Crypt(key, 99), object : ReceiverListener { override fun onFrame(f: Frame) {} }, clock = { 0 })
        rx.pathTest = true
        var seq = 0
        fun reply(flags: Int, echo: Long, now: Long) {
            val pkt = host.seal(Crypt.HOST_TO_PHONE, Header(Prs.PROBE, flags = flags, seq = seq++), ByteBuffer.allocate(16).putLong(1).putLong(echo).array())
            rx.onPacket(pkt, pkt.size, now)
        }
        var now = 11_000_000L
        for (i in 0 until 5) {
            rx.step(now)
            assertEquals("three answered rounds first", i >= 3, moved != null)
            reply(0, now - 60_000, now)             // through the relay: 60 ms
            reply(Prs.PATH_TEST, now - 65_000, now) // straight: 65 ms
            now += 1_000_000
        }
        assertEquals(own, moved)
        assertEquals(4, tested.size)
    }

    @Test fun aRelayedStreamMovesToTheShorterRelayedWay() {
        val own = java.net.InetSocketAddress("192.0.2.1", 47800)
        val theirs = Way(java.net.InetSocketAddress("198.51.100.7", 5000), 0)
        var last: Way? = null
        val moved = mutableListOf<Way>()
        var asked = 0
        val pt = object : Transport {
            override fun send(b: ByteArray) {}
            override fun receive(buf: ByteArray, timeoutMs: Int) = -1
            override fun close() {}
            override fun directPaths() = listOf(own)
            override fun relayedWays() = if (moved.isEmpty()) listOf(theirs) else emptyList()
            override fun lastWay() = last
            override fun switchWay(way: Way) { moved += way }
            override fun considerRelay(currentMs: Int) { asked = currentMs }
        }
        val rx = Receiver(pt, Crypt(key, 99), object : ReceiverListener { override fun onFrame(f: Frame) {} }, clock = { 0 })
        rx.pathTest = true
        var seq = 0
        fun reply(flags: Int, way: Way, ms: Int, now: Long) {
            last = way
            val pkt = host.seal(Crypt.HOST_TO_PHONE, Header(Prs.PROBE, flags = flags, seq = seq++), ByteBuffer.allocate(16).putLong(1).putLong(now - ms * 1_000).array())
            rx.onPacket(pkt, pkt.size, now)
        }
        var now = 11_000_000L
        for (i in 0 until 7) {
            rx.step(now)
            assertEquals("five answered rounds first", i >= 5, moved.isNotEmpty())
            reply(0, Way(own, 1), 80, now)
            if (moved.isEmpty()) reply(Prs.PATH_TEST, theirs, 60, now)
            now += 1_000_000
        }
        assertEquals(listOf(theirs), moved)
        assertEquals(80, asked)
    }

    @Test fun punchingGapsBeforeVideoAreNotLoss() {
        r.step(0)
        // the host punched to other addresses: seqs 0..49 went elsewhere, one PROBE reached us
        fromHost(Header(Prs.PROBE), ByteBuffer.allocate(16).putLong(1).putLong(0).array(), 1_000, seq = 50)
        var seq = 60
        for ((h, d) in packetize(1, true, ByteArray(3000))) fromHost(h, d, 2_000, seq++)
        r.step(100_000)
        assertEquals(0, ByteBuffer.wrap(sentOf(Prs.REPORT).last().second).getShort(4).toInt())
    }

    @Test fun reportFieldsFromCounters() {
        r.step(0)
        val pkts = packetize(7, true, ByteArray(20_000), p = 50) // 18 data + 9 parity
        // seqs 0..29 expected, 3 of them lost
        var seq = 0
        for ((h, d) in pkts) { if (seq in listOf(2, 9, 20)) seq++; fromHost(h, d, 1_000, seq++) }
        assertEquals(1, frames.size)
        r.decodeMs = 4
        r.step(100_000)
        val (_, rep) = sentOf(Prs.REPORT).last()
        val b = ByteBuffer.wrap(rep)
        assertEquals(17, rep.size)
        assertEquals(7, b.getInt(0))
        assertEquals((3 * 1000) / (pkts.size + 3), b.getShort(4).toInt())
        assertEquals(4, b.getShort(8).toInt())
        assertEquals("no queueing", 0, b.getShort(12).toInt())
        assertEquals("packets the report covers", pkts.size + 3, b.getShort(14).toInt())
    }

    private fun report() = ByteBuffer.wrap(sentOf(Prs.REPORT).last().second)
    private val nothing = ByteArray(5)

    @Test fun aResendInALaterReportAndACopyDoNotHideLoss() {
        r.step(0)
        for (seq in 0..99) if (seq !in 10..19) fromHost(Header(if (seq == 0) Prs.VIDEO else Prs.CURSOR), nothing, 1_000, seq)
        r.step(100_000)
        assertEquals(100, report().getShort(4).toInt())
        // The ten lost ones come now, while another ten of a hundred get lost; ten come twice.
        for (seq in 10..19) fromHost(Header(Prs.CURSOR), nothing, 101_000, seq)
        for (seq in 100..199) if (seq !in 150..159) fromHost(Header(Prs.CURSOR), nothing, 102_000, seq)
        for (seq in 100..109) fromHost(Header(Prs.CURSOR), nothing, 103_000, seq)
        r.step(200_000)
        assertEquals(100, report().getShort(4).toInt())
        assertEquals(100, report().getShort(14).toInt())
    }

    @Test fun packetNumbersGoOnPast31And32Bits() {
        r.step(0)
        for (n in 0 until 20) fromHost(Header(if (n == 0) Prs.VIDEO else Prs.CURSOR), nothing, 1_000, Int.MAX_VALUE - 9 + n)
        r.step(100_000)
        assertEquals(0, report().getShort(4).toInt()); assertEquals(20, report().getShort(14).toInt())
        val w = SeqWindow(8)
        assertEquals(listOf(0xFFFFFFFEL, 0xFFFFFFFFL, 0x100000000L, null, null, 0xFFFFFFFDL), listOf(-2, -1, 0, -1, 0, -3).map { w.accept(it) })
        assertEquals("too old to tell", null, w.accept(-8))
    }

    @Test fun answersToPathTestsAreNotLoss() {
        r.step(0)
        fun answer(seq: Int, now: Long) = fromHost(Header(Prs.PROBE, flags = Prs.PATH_TEST), ByteBuffer.allocate(16).putLong(1).putLong(now - 1).array(), now, seq)
        for (seq in 0..99) if (seq == 50) answer(seq, 1_000) else fromHost(Header(if (seq == 0) Prs.VIDEO else Prs.CURSOR), nothing, 1_000, seq)
        r.step(100_000)
        assertEquals(0, report().getShort(4).toInt())
    }

    @Test fun anotherNetworkForgetsThePathAndItsTimesAtOnce() {
        var forgotten = 0
        val sent = ArrayList<ByteArray>()
        val pt = object : Transport {
            override fun send(b: ByteArray) { sent += b }
            override fun receive(buf: ByteArray, timeoutMs: Int) = -1
            override fun lost(): Boolean { forgotten++; return false }
            override fun close() {}
        }
        val rx = Receiver(pt, Crypt(key, 99), object : ReceiverListener { override fun onFrame(f: Frame) {} }, clock = { 0 })
        var seq = 0
        fun video(id: Int, now: Long, pathUs: Long) = packetize(id, id == 1, ByteArray(100), captureUs = now - pathUs).forEach { (h, d) ->
            val p = host.seal(Crypt.HOST_TO_PHONE, h.copy(seq = seq++), d); rx.onPacket(p, p.size, now) }
        fun queued() = ByteBuffer.wrap(sent.mapNotNull { host.open(Crypt.PHONE_TO_HOST, it) }.last { it.first.typ == Prs.REPORT }.second).getShort(12).toInt()
        for (id in 1..10) video(id, id * 16_000L, 5_000)
        rx.step(200_000)
        rx.networkChanged()
        rx.step(205_000); assertEquals(1, forgotten)
        for (id in 11..20) video(id, 210_000 + id * 1_000L, 45_000) // 40 ms further away
        rx.step(310_000)
        assertEquals("the new path's usual delay is no queue", 0, queued())
        assertEquals(1, forgotten)
    }

    @Test fun measuresRttFromProbeEcho() {
        assertTrue(r.audioCaptureToLocalUs(50_000_000L) == null)
        r.step(1_000_000) // probe t=1_000_000
        val probe = sentOf(Prs.PROBE).last().second
        assertEquals(1_000_000L, ByteBuffer.wrap(probe).getLong(0))
        fromHost(Header(Prs.PROBE), ByteBuffer.allocate(16).putLong(50_000_000).putLong(1_000_000).array(), 1_030_000)
        assertEquals(1_030_000L - 15_000, r.hostToLocalUs(50_000_000L) + 0) // host 50 s == our 1.015 s
        assertEquals(r.hostToLocalUs(50_000_000L), r.audioCaptureToLocalUs(50_000_000L))
        r.step(1_200_000)
        assertEquals("echoes the host's t", 50_000_000L, ByteBuffer.wrap(sentOf(Prs.PROBE).last().second).getLong(8))
    }

    @Test fun refreshesAnOldClockEstimateEvenWhenTheNewPathHasSlightlyHigherRtt() {
        fromHost(Header(Prs.PROBE),ByteBuffer.allocate(16).putLong(50_000_000).putLong(1_000_000).array(),1_010_000)
        assertEquals(1_005_000L,r.audioCaptureToLocalUs(50_000_000))
        // The old lifetime minimum rejected this forever, making fresh audio
        // appear 205 ms late after a changed clock/path until reconnection.
        fromHost(Header(Prs.PROBE),ByteBuffer.allocate(16).putLong(59_800_000).putLong(11_000_000).array(),11_020_000)
        assertEquals(11_010_000L,r.audioCaptureToLocalUs(59_800_000))
        assertTrue(!AudioPlayout.decide(r.audioCaptureToLocalUs(59_800_000),11_020_000,0).discard)
        // Preserve the best recent sample instead of following every slow echo.
        fromHost(Header(Prs.PROBE),ByteBuffer.allocate(16).putLong(59_810_000).putLong(11_030_000).array(),11_080_000)
        assertEquals(11_010_000L,r.audioCaptureToLocalUs(59_800_000))
    }

    @Test fun anExpiredMinimumUsesRecentGoodProbesInsteadOfOneSlowOutlier() {
        fromHost(Header(Prs.PROBE),ByteBuffer.allocate(16).putLong(50_000_000).putLong(1_000_000).array(),1_010_000)
        fromHost(Header(Prs.PROBE),ByteBuffer.allocate(16).putLong(58_510_000).putLong(9_500_000).array(),9_520_000)
        fromHost(Header(Prs.PROBE),ByteBuffer.allocate(16).putLong(60_200_000).putLong(11_000_000).array(),11_050_000)
        assertEquals(10_000_000L,r.audioCaptureToLocalUs(59_000_000))
    }

    @Test fun keepsProbingAfterAddressChange() {
        fun probesBetween(from: Long, to: Long, stepUs: Long = 10_000): Int {
            val before = sentOf(Prs.PROBE).size
            var now = from
            while (now < to) { r.step(now); now += stepUs }
            return sentOf(Prs.PROBE).size - before
        }
        assertEquals("fast probing before video", 5, probesBetween(0, 1_000_000))
        packetize(1, true, ByteArray(10)).forEach { (h, d) -> fromHost(h, d, 1_000_000) }
        // while video flows: keepalive every half second, which also refreshes the ping
        var now = 1_000_000L
        var probes = 0
        while (now < 4_000_000) {
            packetize((now / 16_000).toInt(), false, ByteArray(10)).forEach { (h, d) -> fromHost(h, d, now) }
            val before = sentOf(Prs.PROBE).size; r.step(now); probes += sentOf(Prs.PROBE).size - before
            now += 16_000
        }
        assertTrue("keepalive only, got $probes", probes in 5..7)
        // video stops (phone switched networks): back to fast probing so the host learns the new address
        assertTrue(probesBetween(5_100_000, 6_100_000) >= 5)
    }

    @Test fun anOvertakenPointerReportIsDropped() {
        fun cursor(x: Int, seq: Int) = fromHost(Header(Prs.CURSOR), java.nio.ByteBuffer.allocate(5).putShort(x.toShort()).putShort(7).put(1).array(), 0, seq)
        cursor(10, 5); cursor(30, 7); cursor(20, 6)
        assertEquals(Cursor(30, 7, true), r.cursor.value)
        cursor(40, 8)
        assertEquals(40, r.cursor.value.x)
    }

    @Test fun sendsLastThreeEvents() {
        for (dx in 1..4) { r.sendInput(Msg.MouseMove(dx, 0)); camAt += 4_000 }
        r.flush()
        val sent = sentOf(Prs.INPUT).map { Json.parseToJsonElement(String(it.second)).jsonArray }
        assertEquals(listOf(1, 2, 3, 3), sent.map { it.size })
        assertEquals(listOf(2L, 3L, 4L), sent.last().map { it.jsonObject["i"]!!.jsonPrimitive.long })
        assertEquals("mouse.move", sent.last().last().jsonObject["t"]!!.jsonPrimitive.content)
        assertEquals("packet seqs increase", sentOf(Prs.INPUT).map { it.first.seq }, sentOf(Prs.INPUT).map { it.first.seq }.sorted())
    }

    @Test fun oversizedInputShedsRedundancy() {
        val s = InputSender()
        s.payload(Msg.Text("a".repeat(500)), 0)
        val b = s.payload(Msg.Text("b".repeat(700)), 0)
        assertEquals(1, Json.parseToJsonElement(String(b)).jsonArray.size)
    }
    @Test fun aLostSoundPacketComesFromTheNextOne() {
        val plain = ByteBuffer.allocate(9).putLong(100_000L).put(1).array()
        val paired = { n: Int -> ByteBuffer.allocate(16).putLong(n * 10_000L).putInt(10_000).putShort(1).put((n - 1).toByte()).put(n.toByte()).array() }
        fromHost(Header(Prs.AUDIO, frameId = 10), plain, 1000)
        for (id in listOf(11, 13, 16)) fromHost(Header(Prs.AUDIO, flags = PairedSound.PAIRED, frameId = id), paired(id), 1000)
        r.step(1_000_000)
        assertEquals(2, r.stats.value.audioSpares)
        assertEquals("only 14 is gone", 1, r.stats.value.audioMissing)
        assertEquals(0, r.stats.value.audioReordered)
    }

    @Test fun audioSequenceGapsAndLatePacketsAreReportedSeparately() {
        val audio = ByteBuffer.allocate(9).putLong(123L).put(1).array()
        for (id in listOf(10, 12, 11, 13)) fromHost(Header(Prs.AUDIO, frameId = id), audio, 1000)
        r.step(1_000_000)
        assertEquals(1, r.stats.value.audioMissing)
        assertEquals(1, r.stats.value.audioReordered)
    }

    private fun answer(sentUs: Long, now: Long, flags: Int = 0) =
        fromHost(Header(Prs.PROBE, flags = flags), ByteBuffer.allocate(16).putLong(now).putLong(sentUs).array(), now)

    @Test fun aDeadPathIsLookedForAgainAndThenGivenUp() {
        r.watch(0); answer(1_000, 2_000)
        r.watch(1_900_000); assertEquals(0, t.lost)
        r.watch(2_100_000); r.watch(2_200_000)
        assertEquals("every address once", 1, t.lost); assertEquals(1, silent)
        // The new way answers: the stream stays there, and what was missed is painted again.
        r.step(2_200_000); answer(2_200_000, 2_250_000); r.flush()
        assertEquals(2, t.confirms); assertEquals(1, sentOf(Prs.IDR).size)
        r.watch(4_000_000); assertEquals(1, t.lost)
        r.watch(9_300_000); r.watch(9_400_000)
        assertEquals("told once", listOf(true), gone)
    }

    @Test fun packetsThatStillComeDoNotHideThatNothingGetsThere() {
        val sound = ByteBuffer.allocate(9).putLong(1L).put(1).array()
        r.watch(0); answer(1_000, 2_000)
        for (i in 1..40) { fromHost(Header(Prs.AUDIO, frameId = i), sound, i * 100_000L); r.watch(i * 100_000L) }
        assertEquals(1, t.lost)
        val before = t.confirms
        fromHost(Header(Prs.AUDIO, frameId = 41), sound, 4_100_000); answer(2_500_000, 4_100_000)
        assertEquals("sent before the search began", before, t.confirms)
        answer(4_000_000, 4_150_000)
        assertEquals(before + 1, t.confirms)
    }

    @Test fun aNewNetworkIsTriedAtOnceAndNoAnswerAtAllIsTold() {
        r.networkChanged(); r.step(0); assertEquals("nothing found yet", 0, t.lost)
        r.watch(0); r.watch(19_000_000); assertTrue(gone.isEmpty())
        r.watch(20_000_000); assertEquals(listOf(false), gone)
        answer(1_000, 20_000_000)
        r.networkChanged(); r.step(20_010_000); assertEquals(1, t.lost)
    }

    @Test fun aRelayOpenedOnTheOldNetworkIsNotWaitedForLong() {
        r.watch(0); answer(1_000, 2_000)
        t.ownRelay = true
        r.networkChanged(); r.step(100_000)
        // Another relay gets the time to open.
        r.watch(4_500_000); assertTrue(gone.isEmpty())
        r.watch(4_700_000); assertEquals(listOf(true), gone)
    }

    @Test fun aComputerThatWaitsKeepsTheStreamThroughAChangeOfNetworks() {
        r.roams = true
        r.watch(0); answer(1_000, 2_000)
        t.ownRelay = true
        r.networkChanged(); r.step(100_000)
        r.watch(10_900_000); assertTrue(gone.isEmpty())
        answer(10_900_000, 10_950_000)
        r.watch(17_000_000); assertTrue("the usual wait again", gone.isEmpty())
        r.watch(18_000_000); assertEquals(listOf(true), gone)
    }

    @Test fun aRelayThatStillAnswersAfterANetworkChangeStays() {
        r.watch(0); answer(1_000, 2_000)
        t.ownRelay = true
        r.networkChanged(); r.step(100_000); answer(100_000, 150_000)
        r.watch(2_900_000); assertTrue(gone.isEmpty())
    }

    /** The relay's answers take numbers from the stream's own count: each one read as a lost packet. */
    @Test fun pathTestAnswersAreNotLoss() {
        val sound = ByteBuffer.allocate(9).putLong(1L).put(1).array()
        r.pathTest = true; t.relayOpen = true
        packetize(1, true, ByteArray(100)).forEach { (h, d) -> fromHost(h, d, 1_000) }
        var id = 0
        fun some(now: Long) = repeat(10) { fromHost(Header(Prs.AUDIO, frameId = id++), sound, now) }
        some(1_100_000); r.step(1_100_000)
        // In its place, ahead of the packets before it, and after the report that misses it.
        some(1_150_000); answer(1_100_000, 1_150_000, Prs.PATH_TEST); some(1_150_000); r.step(1_650_000)
        assertEquals(0f, r.stats.value.downLossPct, 0f); r.step(2_150_000)
        val late = hostSeq++
        some(2_200_000); r.step(2_260_000)
        fromHost(Header(Prs.PROBE, flags = Prs.PATH_TEST), ByteBuffer.allocate(16).putLong(1).putLong(2_150_000).array(), 2_270_000, late)
        some(2_300_000); r.step(2_800_000)
        assertEquals(0f, r.stats.value.downLossPct, 0f)
        // A packet really lost still shows.
        hostSeq += 2
        some(2_900_000); r.step(3_400_000)
        assertTrue(r.stats.value.downLossPct > 0f)
    }

}

class QueueDelayTest {
    @Test fun growingQueueShowsAndSteadyOffsetDoesNot() {
        val q = QueueDelay()
        // host clock 7 s ahead, 3 ms path, a frame every 16 ms
        for (i in 0 until 60) q.add(7_000_000L + i * 16_000L, i * 16_000L + 3_000L)
        assertEquals(0, q.takeMs())
        for (i in 60 until 80) q.add(7_000_000L + i * 16_000L, i * 16_000L + 3_000L + (i - 59) * 2_000L)
        assertTrue(q.takeMs() >= 15)
        assertEquals("reset after each report", 0, q.takeMs())
    }
}
