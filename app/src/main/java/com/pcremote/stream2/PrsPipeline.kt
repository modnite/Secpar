package com.pcremote.stream2

import android.util.Base64
import android.util.Log
import android.view.Surface
import com.pcremote.agent.Msg
import com.pcremote.agent.RELAY_HOST
import com.pcremote.agent.RelayInfo
import com.pcremote.prs.AudioPacket
import com.pcremote.prs.AudioPlayer
import com.pcremote.prs.Crypt
import com.pcremote.prs.Cursor
import com.pcremote.prs.Frame
import com.pcremote.prs.Receiver
import com.pcremote.prs.ReceiverListener
import com.pcremote.prs.Stats
import com.pcremote.prs.VideoDecoder
import com.pcremote.remote.PeerSocket
import com.pcremote.remote.StunMsg
import com.pcremote.remote.TurnCreds
import kotlinx.coroutines.flow.StateFlow
import java.net.InetSocketAddress
import kotlin.concurrent.thread

/**
 * The real chain: [PeerSocket] → [Receiver] → [VideoDecoder] on `surface`, plus Opus audio.
 * Sends to every host candidate until one answers; after 2.5 s of silence (0.7 s for a computer
 * reached from outside its network), relays through TURN.
 */
class PrsPipeline(
    ready: Msg.StreamReady,
    agentHost: String,
    private val sock: PeerSocket,
    private val surface: Surface,
    private val relay: RelayInfo?,
    private val sendAgent: (Msg) -> Unit,
    private val onDecoderFailed: () -> Unit,
    private val onEnded: () -> Unit,
    /** No packets from the computer for a moment. */
    private val onSilent: () -> Unit = {},
    /** No way to the computer any more, or none from the start. */
    private val onGone: (answered: Boolean) -> Unit = {},
    private val appVsyncOffsetNs: Long = 0,
    /** Full colour is too much for this device: of 30 or more frames a second, under 80% shown, for 10 seconds. */
    private val onFullColourTooSlow: () -> Unit = {},
    /** Full colour can't be drawn here. The format is fine: the stream goes on in normal colour. */
    private val onFullColourFailed: () -> Unit = {},
    /** A friend's computer has no relay key: the account's TURN credentials instead. */
    private val guestTurn: com.pcremote.remote.TurnServer? = null,
    /** The host answers path-test probes: a direct stream also opens the relay, unannounced, to time it. */
    pathProbe: Boolean = false,
    /** The host answers those the way they came: a relayed stream looks for a shorter relayed way. */
    relayPaths: Boolean = false,
    /** The host answers on its IPv6 address once it hears ours. */
    private val ipv6: Boolean = false,
    camSpare: Boolean = false,
    /** The computer waits out a change of networks. */
    private val roams: Boolean = false,
    cam264: Boolean = false,
    /** For performance hints; without it the stream runs without them. */
    private val context: android.content.Context? = null,
    /** Pictures go to the screen as soon as they are decoded. */
    private val fastest: Boolean = false,
    /** Whose stream this is: file transfers with the same computer make way for it. */
    pcId: String = "",
) : Pipeline {
    private val audio: AudioPlayer
    @Volatile private lateinit var decoder: VideoDecoder
    /** Unpacks full-colour frames onto the view; null for normal colour. */
    @Volatile private var packed: com.pcremote.prs.PackedRenderer? = null
    /** What the decoder was set up for. */
    @Volatile private var shown = ready
    /** The decoder before the current one decoded the same format. */
    @Volatile private var decodedBefore = false
    private val receiver: Receiver
    @Volatile private var closed = false
    private val files = com.pcremote.modes.Yielding.Stream(pcId)
    /** The stream this is, for addresses that follow it. */
    val session = ready.session
    private var relayWorker: Thread? = null
    private var keeper: RelayKeeper? = null
    /** Our IPv6 address was offered, or it is too early for that. */
    private val sixTold = java.util.concurrent.atomic.AtomicBoolean(true)

    init {
        val direct = agentHost.takeIf { it != RELAY_HOST }?.let { StunMsg.parseHostPort("$it:${ready.port}") }
        sock.setTargets(listOfNotNull(direct) + ready.cands.mapNotNull(StunMsg::parseHostPort))
        Log.i(TAG, "host candidates ${ready.cands}, direct $direct")
        context?.let { com.pcremote.prs.Marks.load(java.io.File(it.filesDir, "marks")) }
        val listener = object : ReceiverListener {
            private var kbps = 0; private var path = -1; private var rttLeast = Int.MAX_VALUE
            override fun onLink(lossPermille: Int, queueMs: Int, rttMs: Int) {
                sock.pathId().let { if (it != path) { path = it; rttLeast = Int.MAX_VALUE } }
                if (rttMs > 0) rttLeast = minOf(rttLeast, rttMs)
                // A still picture needs little now and more the moment it moves.
                files.report(com.pcremote.modes.Yielding.Report(sock.remote(), maxOf(kbps, 2_000), lossPermille, maxOf(queueMs, rttMs - minOf(rttLeast, rttMs)), 20))
            }
            private var reports = 0
            // Round trips over the ten reports between log lines: lowest, highest and jitter.
            private var rttMin = Int.MAX_VALUE; private var rttMax = 0; private var rttLast = -1; private var jitterSum = 0; private var jitterN = 0
            // One of the format before can still arrive after the host changed it, and the other way round.
            override fun onFrame(f: Frame) { if (ofFormat(f.header.codec, shown.codec)) decoder.submit(f) }
            override fun onAudio(a: AudioPacket) = audio.play(a)
            override fun onBye() { if (!closed) onEnded() }
            override fun onSilent() { keeper?.pathLost(); this@PrsPipeline.onSilent() }
            override fun onGone(answered: Boolean) = this@PrsPipeline.onGone(answered)
            override fun onStats(stats: Stats) {
                kbps = stats.kbps
                tellSix()
                stats.rttMs.takeIf { it > 0 }?.let { r ->
                    rttMin = minOf(rttMin, r); rttMax = maxOf(rttMax, r)
                    if (rttLast >= 0) { jitterSum += kotlin.math.abs(r - rttLast); jitterN++ }
                    rttLast = r
                }
                if (++reports % 10 == 0) {
                    if (rttMax > 0) Log.i("PcrNet", "rtt $rttMin-$rttMax ms jitter ${if (jitterN > 0) "%.1f".format(jitterSum.toFloat() / jitterN) else "0"} ms")
                    rttMin = Int.MAX_VALUE; rttMax = 0; jitterSum = 0; jitterN = 0
                }
                if (reports % 10 == 0) Log.i("PcrReceive", "fps=${stats.fps} kbps=${stats.kbps} loss=${stats.lossPct} rttMs=${stats.rttMs} jitterMs=${stats.jitterMs} assemblyDrops=${stats.dropped} invalid=${stats.invalidPackets} processPeakMs=${stats.processPeakMs} backlog=${stats.packetBacklog} socketDrops=${stats.socketDrops} audioMissing=${stats.audioMissing} audioReordered=${stats.audioReordered} audioSpares=${stats.audioSpares}")
            }
        }
        receiver = Receiver(sock, Crypt(Base64.decode(ready.key, Base64.DEFAULT), ready.session.toInt()), listener)
        receiver.pathTest = pathProbe
        sock.relayPaths = relayPaths
        guestTurn?.let { sock.near = it.near }
        receiver.roams = roams
        receiver.cam264 = cam264
        receiver.camSpare = camSpare
        audio = AudioPlayer(receiver::audioCaptureToLocalUs)
        decoder = newDecoder(ready)
        val remote = direct == null || guestTurn != null
        if (relay != null || guestTurn != null) {
            // The host doesn't pace or cap a stream through a relay it wasn't told about.
            val told = java.util.concurrent.atomic.AtomicReference<InetSocketAddress?>()
            fun announce() { sock.relayAddress?.let { a -> StunMsg.hostPort(a)?.let { if (!closed) { told.set(a); Log.i(TAG, "relaying via TURN at $it"); sendAgent(Msg.StreamCand(it)) } } } }
            sock.beforeRelay = { if (told.get() != sock.relayAddress) announce() }
            val k = RelayKeeper(if (remote) 700L else 2_500L, pathProbe, sock::confirmed, { sock.viaRelay }, { sock.relayAddress != null },
                open = { openRelay(relay, guestTurn) }, drop = sock::dropRelay, announce = ::announce)
            keeper = k
            sock.relayLost = k::relayLost
            relayWorker = thread(name = "pcr-turn-start") { try { k.run() } catch (_: InterruptedException) { } }
        }
        if (remote) startSix()
        thread(name = "pcr-rx", priority = Thread.MAX_PRIORITY) {
            runCatching { audio.prepare() }.onFailure { Log.w(TAG, "Audio preparation failed", it) }
            if (!closed) receiver.run()
        }
    }

    /** A direct path over IPv4 answers well within 0.4 s; a relay is asked for at 0.7 s. */
    private fun startSix() {
        if (!ipv6) return
        thread(name = "pcr-six") {
            Thread.sleep(400)
            sixTold.set(false)
            // Later ones come with the stream's own reports.
            for (i in 1..10) { tellSix(); if (closed || sixTold.get()) break; Thread.sleep(300) }
        }
    }

    /** No direct way over IPv4 so far: both ends try IPv6 as well. */
    private fun tellSix() {
        if (closed || sixTold.get() || !sock.needsDirect() || sixTold.getAndSet(true)) return
        val c = sock.ownSix()
        Log.i(TAG, if (c != null) "asks for IPv6" else "no IPv6 here")
        if (c != null) offer(Msg.StreamCand(c, public = true))
    }

    private fun openRelay(relay: RelayInfo?, guestTurn: com.pcremote.remote.TurnServer?) {
        for (fresh in listOf(false, true)) {
            val t = guestTurn ?: relay?.let { TurnCreds.fetch(it, fresh) } ?: return Unit.also { Log.i(TAG, "no TURN relay configured") }
            if (closed) return
            if (sock.openRelay(t) != null) { Log.i(TAG, "relay open"); return }
            if (guestTurn != null || closed) break
        }
        Log.w(TAG, "TURN allocation failed")
    }

    private fun newDecoder(r: Msg.StreamReady): VideoDecoder {
        packed?.release()
        // Full colour: the frames are twice the picture's height, decoded into the renderer.
        val renderer = if (r.chroma == "444") com.pcremote.prs.PackedRenderer(surface, r.w, r.h) { onFullColourFailed() } else null
        packed = renderer
        Log.i(TAG, "colour ${if (renderer != null) "full colour (4:4:4)" else "4:2:0"} ${r.w}x${r.h}")
        // A renderer with its own input takes the decoder's output directly; otherwise frame by frame.
        val direct = renderer?.input
        return VideoDecoder(direct ?: surface, r.codec, r.w, if (renderer != null) r.h * 2 else r.h, r.fps,
            // A picture twice as tall can be too much for a decoder that handles the format itself.
            { if (renderer != null) onFullColourFailed() else onDecoderFailed() }, receiver::requestIdr, appVsyncOffsetNs,
            if (renderer != null && direct == null) renderer::frame else null, context, surface, fastest)
            .also { d ->
                d.holdMs = holdMs
                d.onRendered = { receiver.decodeMs = d.decodeMs }
                if (renderer != null) {
                    var slow = 0
                    var drawnAt = renderer.drawn
                    // A still screen sends few frames: only frames that arrived and were not drawn count. The
                    // decoder can keep up while the GPU merges frames, so the renderer's own count decides.
                    d.onPace = { _, arrived ->
                        val drawn = (renderer.drawn - drawnAt) / 5
                        drawnAt = renderer.drawn
                        Log.i(TAG, "full colour drawnFps=$drawn arrivedFps=$arrived drawMs=${"%.1f".format(renderer.drawMs)}")
                        slow = if (arrived >= 30 && drawn < arrived * 0.8) slow + 1 else 0
                        if (slow == 2) onFullColourTooSlow()
                    }
                }
            }
    }

    /** The host's public address, found after its `stream.ready`: try it like the others. */
    fun addPublic(c: String) {
        val a = StunMsg.parseHostPort(c) ?: return
        Log.i(TAG, "host public address $c")
        sock.addTarget(a)
        receiver.tryPaths()
        thread(name = "pcr-turn-permit") { sock.turn?.permit(listOf(a)) }
    }

    /** The host's relayed address (`stream.cand` from the host): talk relay-to-relay. */
    fun addCandidate(c: String, relays: List<kotlinx.serialization.json.JsonArray> = emptyList()) {
        if (relays.isNotEmpty()) sock.hostTimes = relays.take(16).mapNotNull { r ->
            runCatching { (r[0] as kotlinx.serialization.json.JsonPrimitive).content to (r[1] as kotlinx.serialization.json.JsonPrimitive).content.toInt() }.getOrNull()
        }.toMap()
        val a = StunMsg.parseHostPort(c) ?: return
        Log.i(TAG, "host candidate $c")
        sock.addHostRelay(a)
        thread(name = "pcr-turn-permit") { sock.turn?.permit(listOf(a)) }
    }

    override val stats: StateFlow<Stats> get() = receiver.stats
    val route get() = sock.route
    /** The decoder never showed a picture of this stream: the format is at fault, not a moment's trouble. */
    val undecodable get() = !closed && !played && !decoder.noneFree && surface.isValid
    override val played get() = decodedBefore || decoder.decoded > 0
    val codec get() = shown.codec
    val decoderName get() = decoder.name
    /** Where the delay comes from, part by part. */
    fun delayParts(s: Stats) = com.pcremote.prs.Delay.parts(s.arrival, decoder.decodeOnlyMs, decoder.displayMs)
    val fullColour get() = packed != null

    /** How long the picture waits, to meet late sound. */
    @Volatile private var holdMs = 0
    /** Holds the picture back by [ms] (SettingsModel.matchSoundMs), only while the sound goes to Bluetooth. */
    fun matchSound(ms: Int) {
        val want = when {
            ms == 0 || !audio.bluetooth -> 0
            ms != com.pcremote.settings.SettingsModel.SOUND_AUTO -> ms
            // Sound and picture arrive together; the picture then takes its own time to decode.
            else -> ((audio.heardAfterMs ?: USUAL_BLUETOOTH_MS) - decoder.decodeMs).coerceIn(0, 400)
        }
        // Each change is a short stop or jump in the picture, so a wavering measurement makes none.
        if (want == holdMs || (want > 0 && ms < 0 && kotlin.math.abs(want - holdMs) < 30)) return
        Log.i(TAG, "picture held for sound: $want ms")
        holdMs = want; decoder.holdMs = want
    }
    val bluetoothSound get() = audio.bluetooth
    val sounding get() = audio.sounding

    /** Gives the video decoder up for another stream; the last picture stays on the view. */
    @Volatile private var resting = false
    fun rest() { if (!resting) { resting = true; Log.i(TAG, "decoder given to another stream"); decoder.release() } }
    /** Decodes again after [rest]. */
    fun wake() {
        if (!resting || closed) return
        resting = false
        decodedBefore = true
        decoder = newDecoder(shown)
        receiver.requestIdr()
    }

    private var rateDecoder: VideoDecoder? = null
    private var rateAtNs = 0L
    private var decodedAt = 0
    private var drawnAt = 0
    private var rates = -1f to -1f

    /** A picture has reached the surface. */
    val hasPicture get() = packed?.let { it.drawn > 0 } ?: decoder.drew

    /** Decoded and drawn frames per second over the last half second or more, as the desktop strip shows. */
    fun frameRates(): Pair<Float, Float> {
        val d = decoder
        val drawn = packed?.drawn ?: d.rendered
        val now = System.nanoTime()
        if (d !== rateDecoder) { rateDecoder = d; rateAtNs = now; decodedAt = d.decoded; drawnAt = drawn; return rates }
        val span = (now - rateAtNs) / 1e9f
        if (span >= 0.5f) {
            rates = (d.decoded - decodedAt).coerceAtLeast(0) / span to (drawn - drawnAt).coerceAtLeast(0) / span
            rateAtNs = now; decodedAt = d.decoded; drawnAt = drawn
        }
        return rates
    }
    fun audioDetails() = audio.details()
    fun reopenAudio() = audio.reopen()
    private var muted = false
    fun setMuted(on: Boolean) { muted = on; audio.setMuted(on); soundOn() }
    fun setVolume(v: Float) { audio.volume = v; soundOn() }

    /** Ways to this device on its new network, for the computer once it can be told. */
    @Volatile private var offers = emptyList<Msg.StreamCand>()
    private val moves = java.util.concurrent.atomic.AtomicInteger()

    /**
     * This device moved to another network. A computer that waits for it ([roams]) hears the new public
     * address, and from [keeper] the new relay's; the same stream goes on.
     */
    fun networkChanged() {
        receiver.networkChanged()
        keeper?.networkChanged()
        if (!roams) return
        val move = moves.incrementAndGet()
        offers = emptyList()
        startSix()
        thread(name = "pcr-moved") {
            fun over() = closed || moves.get() != move
            // The new network can take a moment before it answers.
            for (i in 1..4) {
                val a = PeerSocket.CLOUDFLARE_STUN?.let(sock::publicNow)
                if (over()) return@thread
                if (a != null) { offer(Msg.StreamCand(a, public = true)); break }
                Thread.sleep(300)
            }
        }
    }

    private fun offer(c: Msg.StreamCand) { synchronized(moves) { offers = offers + c }; sendAgent(c) }

    /** The control connection is back: what was said on the old one may never have arrived. */
    fun offerAgain() { if (!closed && receiver.searching) offers.forEach(sendAgent) }

    fun setWired(on: Boolean) { receiver.wired = on }
    private fun soundOn() { receiver.soundOn = !muted && audio.volume > 0f }
    fun sendMic(payload: ByteArray) { if (!closed) receiver.sendMic(payload) }
    fun sendCam(payload: ByteArray) { if (!closed) receiver.sendCam(payload) }
    /** Where a [CamCapture]'s pictures go. */
    val camOut = object : CamOut {
        override val step get() = receiver.camStep
        override val video get() = receiver.camVideo
        override val room get() = receiver.camRoom
        override fun full() = receiver.camFullAsked()
        override fun starts() = receiver.camStarts()
        override fun send(packet: ByteArray) = sendCam(packet)
    }
    fun askCamFull() = receiver.askCamFull()
    val cursor: StateFlow<Cursor> get() = receiver.cursor
    val cursorKnown: StateFlow<Boolean> get() = receiver.cursorKnown

    override fun sendInput(m: Msg) = receiver.sendInput(m)

    override fun reconfigure(ready: Msg.StreamReady) {
        // Only the rate changed: the decoder goes on.
        val same = shown.codec == ready.codec && shown.w == ready.w && shown.h == ready.h && shown.chroma == ready.chroma
        if (same || resting) { shown = ready; return decoder.rate(ready.fps) }
        decodedBefore = played && shown.codec == ready.codec
        decoder.release() // frees the surface before the new decoder configures on the next keyframe
        shown = ready
        decoder = newDecoder(ready)
        receiver.requestIdr()
    }

    override fun close() {
        closed = true
        files.close()
        keeper?.close()
        relayWorker?.interrupt()
        relayWorker = null
        decoder.release()
        rateDecoder = null
        val renderer = packed
        packed = null
        renderer?.release()
        audio.release()
        thread(name = "pcr-rx-stop") { receiver.stop() }
    }

    private companion object {
        const val TAG = "PcrPipeline"
        /** Bluetooth's delay with the usual codecs, when the device doesn't tell it. */
        const val USUAL_BLUETOOTH_MS = 180
    }
}

/** Whether a frame marked [codec] (docs/stream-protocol.md: 1 H.264, 2 HEVC, 3 AV1) is of the format called [name]. */
internal fun ofFormat(codec: Int, name: String): Boolean = when (codec) {
    1 -> name == "h264"
    2 -> name == "hevc"
    3 -> name == "av1"
    else -> true
}
