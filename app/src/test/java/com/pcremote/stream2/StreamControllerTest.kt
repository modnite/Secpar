package com.pcremote.stream2

import com.pcremote.agent.Msg
import com.pcremote.prs.Stats
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class StreamControllerTest {
    private class FakePipeline(val ready: Msg.StreamReady, val fail: () -> Unit) : Pipeline {
        override val stats = MutableStateFlow(Stats())
        val inputs = ArrayList<Msg>(); val resized = ArrayList<Msg.StreamReady>(); var closed = false
        override var played = false
        override fun sendInput(m: Msg) { inputs += m }
        override fun reconfigure(ready: Msg.StreamReady) { resized += ready }
        override fun close() { closed = true }
    }

    private val scope = TestScope()
    private val sent = ArrayList<Msg>()
    private val incoming = MutableSharedFlow<Msg>(extraBufferCapacity = 8)
    private val made = ArrayList<FakePipeline>()
    private val c = StreamController(scope, { sent += it; true }, incoming, { r, f -> FakePipeline(r, f).also { made += it } }, listOf("hevc", "h264"), live = { live })
    private var live = false
    private fun ready(codec: String = "hevc", w: Int = 1920, session: Long = 7) = Msg.StreamReady(codec, w, w * 9 / 16, 60, 5000, session, "a2V5")

    @Test fun aPublicAddressFoundWhileAskingGoesIntoTheNextAsk() = scope.run {
        var known = emptyList<String>()
        val c = StreamController(scope, { sent += it; true }, incoming, { r, f -> FakePipeline(r, f) }, listOf("h264"),
            prepare = { listOf("192.168.1.7:4000") }, late = { known })
        c.start(StreamRequest(1920, 1080, 60, 8_000)); runCurrent()
        known = listOf("203.0.113.5:4000")
        advanceTimeBy(1_600); runCurrent()
        val asks = sent.filterIsInstance<Msg.StreamStart>()
        assertEquals(listOf(listOf("192.168.1.7:4000"), listOf("192.168.1.7:4000", "203.0.113.5:4000")), asks.map { it.cands })
        assertTrue(asks.all { it.lateCands })
        c.stop()
    }

    @Test fun startReadyReceivingThenStopOnLeave() = scope.run {
        c.start(StreamRequest(2400, 1080, 120, 40_000)); runCurrent()
        assertEquals(Msg.StreamStart(2400, 1080, 120, listOf("hevc", "h264"), 40_000), sent.single())
        assertEquals(StreamUi.Connecting, c.ui.value)
        incoming.tryEmit(ready()); runCurrent()
        assertEquals(StreamUi.Streaming("hevc", 1920, 1080, 60), c.ui.value)
        c.sendInput(Msg.MouseMove(1, 2))
        assertEquals(listOf<Msg>(Msg.MouseMove(1, 2)), made.single().inputs)
        advanceTimeBy(10_000); runCurrent()
        assertEquals("no re-asking once streaming", 1, sent.count { it is Msg.StreamStart })
        c.stop()
        assertTrue(made.single().closed)
        assertEquals(Msg.StreamStop, sent.last())
    }

    @Test fun aStreamThatNeverArrivesCanBeAskedForAgain() = scope.run {
        c.start(StreamRequest(1920, 1080, 60, 20_000)); runCurrent()
        incoming.tryEmit(ready()); runCurrent()
        c.unanswered()
        assertTrue(made.single().closed); assertEquals(Msg.StreamStop, sent.last())
        assertEquals(StreamUi.Failed("timeout", ""), c.ui.value)
        c.stop()
    }

    @Test fun resolutionChangeReconfiguresSamePipeline() = scope.run {
        c.start(StreamRequest(1920, 1080, 60, 20_000)); runCurrent()
        incoming.tryEmit(ready()); runCurrent()
        incoming.tryEmit(ready(w = 1280)); runCurrent()
        assertEquals(1, made.size)
        assertEquals(1280, made.single().resized.single().w)
        assertEquals(StreamUi.Streaming("hevc", 1280, 720, 60), c.ui.value)
    }

    @Test fun pickingASizeSendsStreamSizeAndKeepsTheSession() = scope.run {
        c.start(StreamRequest(1920, 1080, 60, 20_000)); runCurrent()
        incoming.tryEmit(ready()); runCurrent()
        c.selectSize(1280, 720)
        assertEquals(Msg.StreamSize(1280, 720), sent.last())
        incoming.tryEmit(ready(w = 1280)); runCurrent()
        assertEquals(1, made.size)
        assertEquals(1, made.single().resized.size)
        assertEquals(1, sent.count { it is Msg.StreamStart })
    }

    @Test fun rateAndColourChangeTheRunningStreamOnAHostThatCan() = scope.run {
        live = true
        c.start(StreamRequest(1920, 1080, 60, 20_000)); runCurrent()
        incoming.tryEmit(ready()); runCurrent()
        assertTrue(c.setRate(30, 8_000))
        assertEquals(Msg.StreamRate(30, 8_000), sent.last())
        c.setFullColour(true)
        assertEquals(Msg.StreamRate(30, 8_000, "444"), sent.last())
        c.setSmooth(true)
        assertEquals(Msg.StreamRate(30, 8_000, "444", smooth = true), sent.last())
        c.setSmooth(false)
        incoming.tryEmit(ready().copy(chroma = "444", fps = 30)); runCurrent()
        assertTrue(c.dropFullColour())
        assertEquals(Msg.StreamRate(30, 8_000), sent.last())
        assertEquals(listOf(1, 1, false), listOf(made.size, sent.count { it is Msg.StreamStart }, made.single().closed))
        // A host that says no gets the stream asked for again, now and from then on.
        c.setRate(120, 8_000)
        incoming.tryEmit(Msg.Error("unsupported", of = "stream.rate")); runCurrent()
        assertTrue(made.single().closed)
        assertEquals(Msg.StreamStart(1920, 1080, 120, listOf("hevc", "h264"), 8_000), sent.last())
        incoming.tryEmit(ready(session = 8)); runCurrent()
        c.setRate(60, 8_000); runCurrent()
        assertEquals(3, sent.count { it is Msg.StreamStart })
    }

    @Test fun anOlderHostGetsTheStreamAskedForAgain() = scope.run {
        c.start(StreamRequest(1920, 1080, 60, 20_000)); runCurrent()
        incoming.tryEmit(ready()); runCurrent()
        c.setRate(30, 8_000); runCurrent()
        assertTrue(made.single().closed)
        assertEquals(Msg.StreamStart(1920, 1080, 30, listOf("hevc", "h264"), 8_000), sent.last())
        assertEquals(0, sent.count { it is Msg.StreamRate })
    }

    @Test fun aPickedCodecAsksForTheStreamAgainOnlyWhenItChangesIt() = scope.run {
        live = true
        c.start(StreamRequest(1920, 1080, 60, 20_000)); runCurrent()
        incoming.tryEmit(ready("h264")); runCurrent()
        assertEquals("already H.264", false, c.setCodecs(listOf("h264")))
        assertEquals(1, sent.count { it is Msg.StreamStart })
        assertTrue(c.setCodecs(listOf("hevc", "h264"))); runCurrent()
        assertEquals(listOf("hevc", "h264"), (sent.last() as Msg.StreamStart).codecs)
        assertTrue(made.single().closed)
    }

    @Test fun decoderFailureFallsBackToNextCodec() = scope.run {
        c.start(StreamRequest(1920, 1080, 60, 20_000)); runCurrent()
        incoming.tryEmit(ready("hevc")); runCurrent()
        made.single().fail(); runCurrent()
        assertTrue(made.single().closed)
        assertEquals(Msg.StreamStop, sent[1])
        assertEquals(listOf("h264"), (sent[2] as Msg.StreamStart).codecs)
        incoming.tryEmit(ready("h264", session = 8)); runCurrent()
        assertEquals(2, made.size)
        made.last().fail(); runCurrent()
        assertEquals(StreamUi.Failed("no_decoder", ""), c.ui.value)
    }

    @Test fun retriesWhileAgentConnectsThenTimesOut() = scope.run {
        c.start(StreamRequest(1920, 1080, 60, 20_000)); runCurrent()
        advanceTimeBy(4_000); runCurrent()
        assertTrue(sent.count { it is Msg.StreamStart } >= 3)
        advanceTimeBy(6_000); runCurrent()
        assertEquals(StreamUi.Failed("timeout", ""), c.ui.value)
    }

    @Test fun hostErrorShowsFailure() = scope.run {
        c.start(StreamRequest(1920, 1080, 60, 20_000)); runCurrent()
        incoming.tryEmit(Msg.StreamError("no_encoder", "no GPU encoder")); runCurrent()
        assertEquals(StreamUi.Failed("no_encoder", "no GPU encoder"), c.ui.value)
    }

    @Test fun aDecoderThatStopsMidStreamGetsOneMoreTry() = scope.run {
        c.start(StreamRequest(1920, 1080, 60, 20_000)); runCurrent()
        incoming.tryEmit(ready("hevc")); runCurrent()
        made.last().played = true
        made.last().fail(); runCurrent()
        assertEquals(listOf("hevc", "h264"), (sent.last() as Msg.StreamStart).codecs)
        incoming.tryEmit(ready("hevc", session = 8)); runCurrent()
        made.last().played = true
        made.last().fail(); runCurrent()
        assertEquals(listOf("h264"), (sent.last() as Msg.StreamStart).codecs)
    }

    @Test fun theFormatThatFailedIsTheOneTheHostMovedTo() = scope.run {
        c.start(StreamRequest(1920, 1080, 60, 20_000)); runCurrent()
        incoming.tryEmit(ready("hevc")); runCurrent()
        incoming.tryEmit(ready("h264")); runCurrent()
        made.single().fail(); runCurrent()
        assertEquals(listOf("hevc"), (sent.last() as Msg.StreamStart).codecs)
    }

    @Test fun aFailureOfAStreamAlreadyStoppedAsksForNothing() = scope.run {
        c.start(StreamRequest(1920, 1080, 60, 20_000, fullColour = true)); runCurrent()
        incoming.tryEmit(ready("hevc")); runCurrent()
        c.stop()
        assertEquals(StreamUi.Connecting, c.ui.value)
        made.single().fail(); c.dropFullColour(); runCurrent(); advanceTimeBy(5_000)
        assertEquals(1, sent.count { it is Msg.StreamStart })
        // and one replaced since leaves the new stream alone
        c.start(StreamRequest(1920, 1080, 60, 20_000)); runCurrent()
        incoming.tryEmit(ready("hevc", session = 8)); runCurrent()
        made.first().fail(); runCurrent()
        assertEquals(false, made.last().closed)
    }

    @Test fun anAnswerToTheStreamJustStoppedDoesNotCallOffTheNextAsk() = scope.run {
        val c = StreamController(scope, { sent += it; true }, incoming, { r, f -> FakePipeline(r, f).also { made += it } }, listOf("hevc", "h264"),
            prepare = { kotlinx.coroutines.delay(100); emptyList() })
        c.start(StreamRequest(1920, 1080, 60, 20_000)); advanceTimeBy(200); runCurrent()
        c.setCodecs(listOf("h264")); runCurrent()
        incoming.tryEmit(ready("hevc")); runCurrent()
        assertTrue(made.isEmpty())
        advanceTimeBy(200); runCurrent()
        assertEquals(listOf("h264"), (sent.last() as Msg.StreamStart).codecs)
        incoming.tryEmit(ready("h264", session = 8)); runCurrent()
        assertEquals("h264", made.single().ready.codec)
        c.stop()
    }
}
