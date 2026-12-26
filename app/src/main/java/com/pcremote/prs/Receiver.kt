package com.pcremote.prs

import android.util.Log
import com.pcremote.agent.Msg
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import java.nio.ByteBuffer

/** Where PRS datagrams go (see [com.pcremote.remote.PeerSocket]). */
interface Transport {
    fun send(b: ByteArray)
    /** Bytes received into `buf`, or -1 on timeout. */
    fun receive(buf: ByteArray, timeoutMs: Int): Int
    /** The packet just received authenticated: its source is the peer. */
    fun confirm() {}
    /** The stream runs directly and our relay is open: it can carry a test probe. */
    fun otherPathReady(): Boolean = false
    /** One packet through our relay. */
    fun sendOther(b: ByteArray) {}
    /** Moves sending to our relay; arrivals on the old one don't move it back for a moment. */
    fun switchPath() {}
    /** The computer's address while the stream runs straight to it over the internet and [otherPathReady]. */
    fun farPeer(): java.net.InetSocketAddress? = null
    /** While the stream runs through a relay: the computer's own addresses, to get back to a direct path. */
    fun directPaths(): List<java.net.InetSocketAddress> = emptyList()
    fun sendDirect(b: ByteArray, to: java.net.InetSocketAddress) {}
    /** While the stream runs through a relay: the other relayed ways to the computer. */
    fun relayedWays(): List<Way> = emptyList()
    fun sendWay(b: ByteArray, way: Way) {}
    /** How the last packet came. */
    fun lastWay(): Way? = null
    fun switchWay(way: Way) {}
    /** The relayed way takes [currentMs]: open another relay beside ours if one promises a clearly shorter way. */
    fun considerRelay(currentMs: Int) {}
    /** Moves sending straight to that address, held as [switchPath] is. */
    fun switchDirect(to: java.net.InetSocketAddress) {}
    /** Where the last packet came from, when it came straight from the computer. */
    fun directSource(): java.net.InetSocketAddress? = null
    /** Changes whenever packets start taking another route. */
    fun pathId(): Int = 0
    /** Packets that should have reached the computer since the last call and those that didn't; none expected: nothing was heard. */
    fun onArrivals(expected: Int, lost: Int) {}
    /** The path went silent or this device's network changed: send to every address again until [confirm]. True when it ran through this device's own relay. */
    fun lost(): Boolean = false
    fun backlog(): Int = 0
    fun droppedPackets(): Int = 0
    fun close()
}

data class AudioPacket(val id: Int, val captureUs: Long, val opus: ByteArray)
data class Cursor(val x: Int, val y: Int, val visible: Boolean)
data class Stats(val rttMs: Int = 0, val lossPct: Float = 0f, val kbps: Int = 0, val fps: Int = 0, val dropped: Int = 0, val jitterMs: Int = 0, val decodeMs: Int = 0,
    val invalidPackets: Int = 0, val processPeakMs: Int = 0, val packetBacklog: Int = 0, val socketDrops: Int = 0, val audioMissing: Int = 0, val audioReordered: Int = 0,
    /** Lost sound packets that came inside the next one. */
    val audioSpares: Int = 0,
    /** Loss host to here over the last stats sample, and here to host (-1 from hosts before 4.3.2). */
    val downLossPct: Float = 0f, val upLossPct: Float = -1f,
    /** The delay up to a frame's arrival, once it is known. */
    val arrival: Delay.Arrival? = null)

interface ReceiverListener {
    fun onFrame(f: Frame)
    fun onAudio(a: AudioPacket) {}
    fun onBye() {}
    fun onStats(stats: Stats) {}
    /** Nothing gets through any more; every address is being tried. */
    fun onSilent() {}
    /** No way to the computer was found. [answered]: there was one before. Told once. */
    fun onGone(answered: Boolean) {}
    /** With every report: loss in tenths of a percent, the delay above the least seen lately, and the round trip. */
    fun onLink(lossPermille: Int, queueMs: Int, rttMs: Int) {}
}

/**
 * The phone end of a PRS session: PROBE handshake and keepalive, frame assembly with FEC, REPORT every
 * 100 ms, IDR requests, input. [run] blocks on its own thread; everything else is safe from any thread.
 */
class Receiver(
    private val transport: Transport,
    private val crypt: Crypt,
    private val listener: ReceiverListener,
    private val clock: () -> Long = { System.nanoTime() / 1000 },
) {
    private val sendLock = Any()
    private var seq = 0
    private val input = InputSender()
    private val moves = MovePace()
    private var cursorSeq = 0
    private val assembler = FrameAssembler(::delivered, ::requestWhole, ::requestResend, onRecover = ::requestSweep, onArrival = { queue.add(it.header.captureUs, it.firstUs) })
    private val queue = QueueDelay()
    private var path = 0

    private val _cursor = MutableStateFlow(Cursor(0, 0, false))
    val cursor: StateFlow<Cursor> = _cursor
    /** The host has reported its pointer this stream (a host that paints it into the video never does). */
    private val _cursorKnown = MutableStateFlow(false)
    val cursorKnown: StateFlow<Boolean> = _cursorKnown
    private val _stats = MutableStateFlow(Stats())
    val stats: StateFlow<Stats> = _stats

    /** Average decode time, fed by the decoder. */
    @Volatile var decodeMs = 0

    /** Whether the sound is played right now; a host sends none while it isn't. */
    @Volatile var soundOn = true
    /** This device is on a cable, so a host on one too may send its packets closer together. */
    @Volatile var wired = false

    // receive-thread state
    private var lastProbeUs = Long.MIN_VALUE / 2
    private var lastVideoUs = Long.MIN_VALUE / 2
    private var lastReportUs = 0L
    private var lastStatsUs = 0L
    private var lastWaitsUs = 0L
    private var peerT = 0L
    private var rttUs = 0L
    private data class ClockSample(val atUs: Long, val rttUs: Long, val offsetUs: Long)
    private val clockSamples = java.util.ArrayDeque<ClockSample>()
    @Volatile private var clockReady = false
    @Volatile private var offsetUs = 0L // host clock − our clock
    private val seqs = SeqWindow()
    private var counting = false
    private var maxSeq = 0L
    private var periodStartSeq = 0L
    private var periodReceived = 0L
    private var lossPermille = 0
    private var statExpected = 0L
    private var statMissing = 0L
    private val upLoss = UpLoss()
    private val delay = Delay()
    private var lastFrameId = 0
    private var jitterUs = 0.0
    private var prevArrival = 0L
    private var prevCapture = 0L
    private var lastAudioId: Int? = null
    private var audioMissing = 0
    private var audioReordered = 0
    private var audioSpares = 0
    private var lostAtUs: Long? = null
    private var statFrames = 0
    private var statBytes = 0L
    private var invalidPackets = 0
    private var processPeakUs = 0L
    @Volatile private var running = true
    /** The host answers path-test probes (`pathprobe`): time the other path and move to it when quicker. */
    @Volatile var pathTest = false
    /** The host takes spare packets for camera pictures (`camspare`). */
    @Volatile var camSpare = false
    /** The host takes the camera as H.264 (`cam264`). */
    @Volatile var cam264 = false
    private val paths = PathTimes()
    private val direct = DirectTimes()
    private val lossy = Lossy()
    private val ways = WayTimes()
    private var waysAtUs = 0L
    /** The direct address the stream left because it lost packets. */
    private var leftPath: java.net.InetSocketAddress? = null
    private var pathTestAtUs = 0L
    private var switchedAtUs = Long.MIN_VALUE / 2
    /** Path-test answers that left a hole in the packet numbers, or will: not packets lost on the way here. */
    private var testHoles = 0L
    // Whether the path still works, see [watch].
    private var startedUs: Long? = null
    private var heardUs: Long? = null
    private var answeredUs: Long? = null
    private var unansweredUs = 0L
    @Volatile private var searchUs: Long? = null
    /** The network changed under a stream that ran through this device's relay. */
    private var relayLeft = false
    private var goneTold = false
    @Volatile private var newNetwork = false
    /** The computer waits out a change of networks (`roam`), so one stream can go on through it. */
    @Volatile var roams = false
    private var movedUs: Long? = null
    /** Looking for the way to the computer. */
    val searching get() = searchUs != null

    fun run() {
        val buf = ByteArray(2048)
        lastStatsUs = clock()
        while (running) {
            val n = runCatching { transport.receive(buf, 5) }.getOrElse { if (running) -1 else break }
            if (n > 0) {
                val before = clock()
                onPacket(buf, n, before)
                processPeakUs = maxOf(processPeakUs, clock() - before)
            } else watch(clock())
            step(clock())
        }
    }

    fun stop() {
        if (!running) return
        running = false
        outbox.shutdown()
        send(Header(Prs.BYE), ByteArray(0))
        transport.close()
    }

    /** Callers may be on the main thread, where Android forbids network I/O: hand off to [outbox]. */
    private val outbox = java.util.concurrent.ScheduledThreadPoolExecutor(1) { Thread(it, "pcr-tx").apply { priority = Thread.MAX_PRIORITY } }
        .apply { executeExistingDelayedTasksAfterShutdownPolicy = false }

    private fun later(f: () -> Unit) { runCatching { outbox.execute(f) } } // rejected once stopped: nothing to send to

    /** Waits until everything handed to the sender has gone out (tests). */
    internal fun flush() { runCatching { outbox.submit {}.get() } }

    fun requestIdr() = later { send(Header(Prs.IDR), ByteArray(0)) }
    /** A key frame after a loss. */
    private fun requestWhole() = askRepair(false)
    /** A lost frame a refresh sweep, or a frame from an older picture, can heal (hosts without either send a key frame). */
    private fun requestSweep() = askRepair(true)
    private fun askRepair(gentle: Boolean) {
        val body = repairRequest(gentle, assembler.lostFrom)
        later { send(Header(Prs.IDR), body) }
    }

    /** Asks the host for lost video packets again (hosts before 4.2.0-r21 ignore it). */
    private fun requestResend(frameId: Int, frags: IntArray) {
        val n = minOf(frags.size, 400)
        val b = java.nio.ByteBuffer.allocate(4 + 2 * n).putInt(frameId)
        for (i in 0 until n) b.putShort(frags[i].toShort())
        val payload = b.array()
        later { send(Header(Prs.NACK), payload) }
    }

    fun sendInput(m: Msg) {
        val now = clock()
        synchronized(moves) { moves.offer(m, now).forEach { number(it, now) } }
    }

    /** Ids are assigned in call order; called under the [moves] lock. */
    private fun number(m: Msg, nowUs: Long) {
        val payload = input.payload(m, nowUs)
        later { send(Header(Prs.INPUT), payload) }
    }

    private fun repeatInput(payload: ByteArray?) { if (payload != null) later { send(Header(Prs.INPUT), payload) } }

    private var micNumber = 0

    /**
     * One microphone packet ([Prs.MIC]): `payload` is captureUs then 20 ms of Opus. Numbered here and
     * not by the capture: the host drops what is older than the newest it played, so another
     * microphone in the same stream goes on where the one before it stopped.
     */
    fun sendMic(payload: ByteArray) = later { send(Header(Prs.MIC, frameId = micNumber++), payload) }

    /** What the camera's pictures should be now. */
    @Volatile var camStep = CamRate.STEPS[0]; private set
    /** Whether they go out as H.264. Stays so until the camera starts again ([camStarts]). */
    @Volatile var camVideo = false; private set
    private val camFull = java.util.concurrent.atomic.AtomicBoolean()
    private var camRate: CamRate? = null
    private val camSpares = CamSpares()
    @Volatile private var camSparePercent = 0
    private var rttLeastUs = Long.MAX_VALUE
    @Volatile private var camSentUs = Long.MIN_VALUE / 2
    private val camWaiting = java.util.concurrent.LinkedBlockingDeque<ByteArray>()
    private val camBusy = java.util.concurrent.atomic.AtomicBoolean()
    // sender-thread state
    private var camNumber = 0
    private var camPicture: List<ByteArray>? = null
    private var camCount = 0
    private var camPiece = 0

    /**
     * One camera frame ([Prs.CAM]): `payload` is captureUs then a JPEG or H.264, sent in pieces of one
     * shard each. The pieces go over four 5 ms turns: seventy at once filled Wi-Fi and router queues,
     * and input waited behind them. What is still waiting when a JPEG comes is not sent; H.264
     * pictures need the ones before them, so those wait in line.
     */
    fun sendCam(payload: ByteArray) {
        if (payload.isEmpty() || payload.size > 2048 * Prs.SHARD) return
        camSentUs = clock()
        if (!CamRate.isVideo(payload)) camWaiting.clear()
        else if (camWaiting.size >= CAM_LINE) { camFull.set(true); return }
        camWaiting.add(payload)
        if (camBusy.compareAndSet(false, true)) later(::sendCamTurn)
    }

    /** Room for another H.264 picture: with two in line the next is left out before it is made. */
    val camRoom get() = camWaiting.size < 2

    fun camStarts() {
        camFull.set(false)
        camVideo = cam264 && CamRate.asVideo(rttLeastUs < NEAR_US, camStep)
    }

    /** The host missed a picture that the next ones need. */
    fun askCamFull() = camFull.set(true)
    /** Whether a full picture was asked for since the last call. */
    fun camFullAsked() = camFull.getAndSet(false)

    private fun sendCamTurn() {
        val picture = camPicture ?: camWaiting.poll()?.let(::camPackets)?.also { camPicture = it; camPiece = 0; camNumber++ }
        if (picture != null) {
            val until = minOf(picture.size, camPiece + (picture.size + CAM_TURNS - 1) / CAM_TURNS)
            for (i in camPiece until until) send(Header(Prs.CAM, frameId = camNumber, frag = i, count = camCount), picture[i])
            camPiece = until
            if (until == picture.size) camPicture = null
            runCatching { outbox.schedule(::sendCamTurn, 5, java.util.concurrent.TimeUnit.MILLISECONDS) }
            return
        }
        camBusy.set(false)
        // One that came in between saw this still busy.
        if (camWaiting.isNotEmpty() && camBusy.compareAndSet(false, true)) later(::sendCamTurn)
    }

    /** The picture's pieces, then its spare packets. */
    private fun camPackets(picture: ByteArray): List<ByteArray> {
        camCount = (picture.size + Prs.SHARD - 1) / Prs.SHARD
        return List(camCount) { picture.copyOfRange(it * Prs.SHARD, minOf(picture.size, (it + 1) * Prs.SHARD)) } +
            CamSpares.of(picture, if (camSpare) camSparePercent else 0)
    }

    /** The host's answer to a probe says how the way up is doing: the camera's pictures follow it. */
    private fun followCam(nowUs: Long, sent: Int, lost: Int) {
        rttLeastUs = minOf(rttLeastUs, rttUs)
        camSpares.answer(nowUs, sent, lost)
        camSparePercent = camSpares.percent(nowUs)
        if (nowUs - camSentUs > 2_000_000) { camRate = null; camStep = if (rttLeastUs < NEAR_US) CamRate.STEPS[0] else CamRate.STEPS[3]; return }
        val rate = camRate ?: CamRate(rttLeastUs < NEAR_US, nowUs).also { camRate = it }
        camStep = rate.answer(nowUs, sent, lost, (rttUs / 1000).toInt())
        if (cam264 && CamRate.asVideo(rttLeastUs < NEAR_US, camStep)) camVideo = true
    }

    /** Converts a host capture timestamp to our clock (PROBE-estimated offset). */
    fun hostToLocalUs(hostUs: Long) = hostUs - offsetUs
    fun audioCaptureToLocalUs(hostUs: Long): Long? = if (clockReady) hostToLocalUs(hostUs) else null

    internal fun onPacket(buf: ByteArray, len: Int, nowUs: Long) {
        val (h, plain) = crypt.open(Crypt.HOST_TO_PHONE, buf, len) ?: run { invalidPackets++; return }
        val n = seqs.accept(h.seq) ?: return // came twice
        // A path-test reply came on the other path: timed, but the stream stays where it is.
        if (h.typ == Prs.PROBE && (h.flags and Prs.PATH_TEST) != 0) {
            val relayed = transport.directPaths().isNotEmpty()
            val source = transport.directSource()
            // Answers from the other path are expected holes since their test went out; the rest aren't.
            val other = relayed == (source != null)
            val ours = plain.size >= 16 && lossy.answer(ByteBuffer.wrap(plain).getLong(8), other)
            val counted = other && (ours || !relayed)
            // Its number is one of the stream's. One that comes ahead, or after its report went out, leaves a hole there.
            if (counting) {
                if (n > maxSeq) testHoles = if (counted) maxOf(testHoles, 1) else testHoles + 1
                else if (n > periodStartSeq) { periodReceived++; if (counted && testHoles > 0) testHoles-- }
            }
            if (plain.size >= 16) {
                val echo = ByteBuffer.wrap(plain).getLong(8)
                if (echo != 0L && nowUs - echo in 0..10_000_000) {
                    val ms = ((nowUs - echo) / 1000).toInt()
                    if (relayed) { if (source != null) direct.answer(source, ms) else transport.lastWay()?.let { ways.answer(it, ms) } } else if (source == null) paths.other(ms)
                }
            }
            return
        }
        // While searching, packets still on their way over the old path prove nothing: only an answer to a probe sent since does.
        val answers = h.typ == Prs.PROBE && plain.size >= 16 && ByteBuffer.wrap(plain).getLong(8).let { it != 0L && it >= (searchUs ?: 0L) }
        if (searchUs == null || answers) transport.confirm()
        transport.pathId().let { if (it != path) { path = it; forgetTimes() } }
        if (answers) { answeredUs = nowUs; unansweredUs = nowUs; searchUs = null; relayLeft = false; movedUs = null }
        // What changed on the screen meanwhile never came, and a still screen sends nothing that would show it.
        heardUs.let { if (it == null) unansweredUs = nowUs else if (nowUs - it >= 1_000_000) requestSweep() }
        heardUs = nowUs
        // Loss counts from the first video packet: before that the host punches to several
        // addresses, and those PROBEs' sequence numbers never reach us (they'd look like loss).
        if (!counting && (h.typ == Prs.VIDEO || h.typ == Prs.FEC)) { counting = true; maxSeq = n; periodStartSeq = n - 1 }
        // A resent packet carries its first number: counted in a later report, it hid as much real loss.
        if (counting && n > periodStartSeq) { maxSeq = maxOf(maxSeq, n); periodReceived++ }
        statBytes += len
        when (h.typ) {
            Prs.VIDEO, Prs.FEC -> { lastVideoUs = nowUs; assembler.onShard(h, plain, nowUs) }
            Prs.AUDIO -> for (piece in PairedSound.pieces(h.frameId, h.flags, plain)) {
                val gap = lastAudioId?.let { piece.id - it - 1 }
                if (piece.id != h.frameId) { // the spare of the packet before: only needed if that one is missing
                    if (gap == null || gap < 0) continue
                    audioSpares++
                }
                if (gap != null) {
                    if (gap >= 0) audioMissing += gap
                    else audioReordered++
                }
                if (gap == null || gap >= 0) lastAudioId = piece.id
                listener.onAudio(piece)
            }
            // One that was overtaken on the way would put the pointer back where it was.
            Prs.CURSOR -> if (plain.size >= 5 && (!_cursorKnown.value || h.seq - cursorSeq > 0)) {
                cursorSeq = h.seq
                val b = ByteBuffer.wrap(plain)
                _cursor.value = Cursor(b.getShort(0).toInt(), b.getShort(2).toInt(), plain[4].toInt() != 0)
                _cursorKnown.value = true
            }
            Prs.PROBE -> if (plain.size >= 16) {
                val b = ByteBuffer.wrap(plain)
                peerT = b.getLong(0)
                val echo = b.getLong(8)
                val (reached, lost) = upLoss.onAnswer(plain)
                transport.onArrivals(reached, lost)
                repeatInput(input.onAnswer(plain, clock()))
                if (echo != 0L && nowUs - echo in 0..10_000_000) {
                    rttUs = nowUs - echo
                    followCam(nowUs, reached, lost)
                    delay.answer(nowUs, rttUs, plain)
                    paths.current((rttUs / 1000).toInt())
                    assembler.onRtt(rttUs)
                    // A lifetime minimum freezes the clock estimate after an
                    // unusually fast probe. Host/phone clock drift and changed
                    // routes must not make live audio permanently look stale.
                    clockSamples.addLast(ClockSample(nowUs,rttUs,peerT + rttUs / 2 - nowUs))
                    while (clockSamples.size > 16 || nowUs - clockSamples.first.atUs > 10_000_000) clockSamples.removeFirst()
                    // Keep recent good samples when an old minimum expires;
                    // one slow echo must not suddenly become the clock anchor.
                    offsetUs = clockSamples.minWithOrNull(compareBy<ClockSample> { it.rttUs }.thenByDescending { it.atUs })!!.offsetUs
                    clockReady = true
                }
            }
            Prs.BYE -> listener.onBye()
        }
    }

    internal fun step(nowUs: Long) {
        assembler.tick(nowUs)
        synchronized(moves) { moves.due(nowUs)?.let { number(it, nowUs) } }
        repeatInput(input.due(nowUs))
        // fast probing until video flows; back to fast if it stops (network change, host restart)
        if (newNetwork) { newNetwork = false; if (heardUs != null) { relayLeft = search(nowUs); movedUs = nowUs } }
        val gap = if (searchUs == null && nowUs - lastVideoUs < 1_000_000) 500_000 else 200_000
        if (nowUs - lastProbeUs >= gap) {
            lastProbeUs = nowUs
            send(Header(Prs.PROBE), ByteBuffer.allocate(16).putLong(nowUs).putLong(peerT).array())
        }
        if (nowUs - lastReportUs >= 100_000) { lastReportUs = nowUs; report() }
        testPaths(nowUs)
        if (nowUs - lastWaitsUs >= 10_000_000) {
            lastWaitsUs = nowUs
            val (n, avg, max) = assembler.takeWaits().let { Triple(it[0], it[1] / 1000, it[2] / 1000) }
            // How long frames waited for resends: the delay on top of the network a far viewer feels.
            if (n > 0) runCatching { Log.i("PcrReceive", "held $n frames waited for resent packets, $avg ms avg, $max ms longest") }
        }
        if (nowUs - lastStatsUs >= 500_000) {
            val secs = (nowUs - lastStatsUs) / 1e6
            _stats.value = Stats((rttUs / 1000).toInt(), lossPermille / 10f, (statBytes * 8 / 1000 / secs).toInt(),
                (statFrames / secs).toInt(), assembler.dropped, (jitterUs / 1000).toInt(), decodeMs,
                invalidPackets, (processPeakUs / 1000).toInt(), transport.backlog(), transport.droppedPackets(), audioMissing = audioMissing, audioReordered = audioReordered, audioSpares = audioSpares,
                downLossPct = if (statExpected > 0) (statMissing * 1000 / statExpected).coerceAtMost(1000) / 10f else 0f, upLossPct = upLoss.pct(), arrival = delay.arrival())
            statExpected = 0; statMissing = 0
            listener.onStats(_stats.value)
            processPeakUs = 0
            lastStatsUs = nowUs; statFrames = 0; statBytes = 0
        }
    }

    /** This device moved to another network, or a VPN went on or off: look for the way at once. */
    fun networkChanged() { newNetwork = true }

    /**
     * Called while no packet waits. The computer answers a probe twice a second: without answers the
     * path is dead (Wi-Fi to mobile data, a VPN switched on or off), so every address is tried again.
     * Packets can go on arriving for a while when only the way there broke. A host ends a stream it
     * hasn't heard for 5 s, so past that only a new one helps.
     */
    internal fun watch(nowUs: Long) {
        val started = startedUs ?: nowUs.also { startedUs = it }
        val heard = heardUs
        if (heard != null && searchUs == null && (nowUs - heard >= SILENT_US || nowUs - unansweredUs >= UNANSWERED_US)) {
            runCatching { Log.i("PcrReceive", "no answer for ${(nowUs - unansweredUs) / 1000} ms, trying every address") }
            search(nowUs)
            listener.onSilent()
        }
        val answered = answeredUs
        // The relay was opened for the address this device had before. Another one is opened meanwhile;
        // if that brings no answer either, a new stream does, before the host gives this one up (5 s).
        val roaming = roams && movedUs != null
        val gone = if (roaming) ROAM_US else GONE_US
        val relayGone = !roaming && relayLeft && searchUs?.let { nowUs - it >= RELAY_GONE_US } == true
        if (!goneTold && (relayGone || if (answered != null) nowUs - answered >= gone else nowUs - started >= NEVER_US)) {
            goneTold = true
            listener.onGone(answered != null)
        }
    }

    private fun search(nowUs: Long): Boolean {
        searchUs = nowUs
        lastProbeUs = Long.MIN_VALUE / 2
        forgetTimes()
        return transport.lost()
    }

    /** Another path has its own round trip and its own usual delay. */
    private fun forgetTimes(stillAway: Boolean = false) {
        paths.clear(); direct.clear(); ways.clear(); queue.reset(); assembler.newRoute()
        if (!stillAway) { lossy.moved(); leftPath = null }
        rttLeastUs = Long.MAX_VALUE; camRate = null
    }

    @Volatile private var newPath = false
    /** The computer sent another address of its own: a relayed stream tries it at once. */
    fun tryPaths() { newPath = true }

    /** Direct: our relay is timed once a second. Relayed: the computer's own addresses are, and one that answers takes over. */
    private fun testPaths(nowUs: Long) {
        if (newPath) { newPath = false; pathTestAtUs = nowUs - 60_000_000 }
        if (!pathTest || nowUs - switchedAtUs < 10_000_000) return
        // Several of these can be on their way at once.
        fun hole() { testHoles = maxOf(testHoles, minOf(testHoles + 1, 2 + rttUs / Lossy.TEST_EVERY_US)) }
        fun probe() = ByteBuffer.allocate(16).putLong(nowUs).putLong(peerT).array()
        fun test(send: (ByteArray) -> Unit) = synchronized(sendLock) { upLoss.sentTest(seq); send(crypt.seal(Crypt.PHONE_TO_HOST, Header(Prs.PROBE, flags = Prs.PATH_TEST, seq = seq++), probe())) }
        val own = transport.directPaths()
        // A direct path that loses packets, and the relay beside it; on the relay, the path that was left.
        val left = leftPath
        val far = if (own.isEmpty()) transport.farPeer() else null
        if ((if (left != null) own.isNotEmpty() else far != null) && lossy.testDue(nowUs)) {
            lossy.sent(nowUs)
            hole()
            (left ?: far)?.let { to -> test { transport.sendDirect(it, to) } }
            if (left == null) test(transport::sendOther)
        }
        var forLoss = false
        var stillAway = false
        if (own.isNotEmpty()) {
            if (nowUs - pathTestAtUs >= direct.everyUs) {
                pathTestAtUs = nowUs
                direct.round()
                for (to in own.take(8)) test { transport.sendDirect(it, to) }
            }
            val now = paths.currentMs()
            val back = now?.let(direct::good)?.takeIf { lossy.mayReturn(nowUs) }
            if (back != null) transport.switchDirect(back)
            else {
                if (nowUs - waysAtUs >= ways.everyUs) {
                    waysAtUs = nowUs
                    ways.round()
                    for (way in transport.relayedWays()) test { transport.sendWay(it, way) }
                    if (now != null) transport.considerRelay(now)
                }
                transport.switchWay(now?.let(ways::better) ?: return)
                stillAway = left != null
            }
        } else {
            if (nowUs - pathTestAtUs < 1_000_000 || !transport.otherPathReady()) return
            pathTestAtUs = nowUs
            hole()
            paths.test()
            test(transport::sendOther)
            forLoss = far != null && !paths.otherFaster() && paths.otherClose() && lossy.leave(nowUs, _stats.value.kbps / 1000f)
            if (!forLoss && !paths.otherFaster()) return
            transport.switchPath()
        }
        switchedAtUs = nowUs
        path = transport.pathId()
        forgetTimes(stillAway)
        if (forLoss) { lossy.left(nowUs); leftPath = far; runCatching { Log.i("PcrReceive", "left the direct path: it kept losing packets") } }
        // A normal probe on the new path moves the host's stream there.
        lastProbeUs = nowUs
        send(Header(Prs.PROBE), probe())
    }

    private fun report() {
        var expected = 0L
        if (counting) {
            expected = maxSeq - periodStartSeq
            minOf(testHoles, expected - periodReceived).takeIf { it > 0 }?.let { testHoles -= it; periodReceived += it }
            statExpected += expected; statMissing += expected - periodReceived
            lossy.report(lastReportUs, expected, expected - periodReceived, (assembler.dropped + assembler.concealed).toLong())
            lossPermille = if (expected == 0L) 0 else ((expected - periodReceived) * 1000 / expected).toInt()
            if (expected > periodReceived) lostAtUs = lastReportUs
            periodStartSeq = maxSeq; periodReceived = 0
        }
        val queueMs = queue.takeMs()
        assembler.full = queueMs >= FrameAssembler.FULL_MS
        send(Header(Prs.REPORT), reportBytes(lastFrameId, lossPermille, (jitterUs / 1000).toInt(), decodeMs, (rttUs / 1000).toInt(), queueMs, expected.coerceAtMost(65_535).toInt(), !soundOn, wired,
            twice = lostAtUs?.let { lastReportUs - it < PairedSound.TWICE_FOR_US } == true))
        transport.onArrivals(0, 0)
        listener.onLink(maxOf(lossPermille, (upLoss.pct() * 10).toInt()), queueMs, (rttUs / 1000).toInt())
    }

    private fun delivered(f: Frame) {
        // RFC 3550 interarrival jitter, against host capture times
        if (prevArrival != 0L) {
            val d = (f.receivedUs - prevArrival) - (f.header.captureUs - prevCapture)
            jitterUs += (kotlin.math.abs(d) - jitterUs) / 16
        }
        prevArrival = f.receivedUs; prevCapture = f.header.captureUs
        delay.frame(f.receivedUs, f.header.captureUs)
        lastFrameId = f.id; statFrames++
        listener.onFrame(f)
    }

    private fun send(h: Header, plain: ByteArray) = synchronized(sendLock) {
        transport.send(crypt.seal(Crypt.PHONE_TO_HOST, h.copy(seq = seq++), plain))
    }

    companion object {
        /** An answer this quick comes from the same network, where the camera may start at its best. */
        private const val NEAR_US = 6_000L
        /** Without any packet, and without an answer while packets still come, before every address is tried. */
        private const val SILENT_US = 2_000_000L
        private const val UNANSWERED_US = 3_000_000L
        /** Without an answer until the stream is given up, and the same when there never was one. */
        private const val GONE_US = 7_000_000L
        /** After a change of networks, with a computer that keeps the stream for 12 s. */
        private const val ROAM_US = 11_000_000L
        private const val RELAY_GONE_US = 4_500_000L
        private const val NEVER_US = 20_000_000L
        private const val NAMES_LOSSES = 8
        /** The body of a request after a loss, as `secpar_stream::frame::repair_request`: 1 for a gentle repair or 0 for a
         *  key frame, then the first frame lost. Older hosts read the first byte only. */
        fun repairRequest(gentle: Boolean, lost: Int?): ByteArray = when {
            lost != null -> ByteBuffer.allocate(5).put(if (gentle) 1 else 0).putInt(lost).array()
            gentle -> byteArrayOf(1)
            else -> ByteArray(0)
        }
        /** H.264 pictures that wait to be sent, at most. */
        private const val CAM_LINE = 8
        private const val CAM_TURNS = 4
        /** Bytes 12-13: frame queueing delay, ms ([QueueDelay]); hosts before 4.2.0-r22 ignore it. */
        /** [packets]: how many packets the report covers, so the host judges loss by packets, not by sparse reports.
         * Byte 16, bit 0 ([muted]): the sound isn't played here, so the host sends none. Bit 1 ([wired]): this device is on a cable.
         * Bit 2 ([twice]): packets went missing lately, so every sound packet should also carry the one before it.
         * Bit 3, always: this client names the frames it lost and knows [FrameHeader.back]. */
        fun reportBytes(lastFrame: Int, lossPermille: Int, jitterMs: Int, decodeMs: Int, rttMs: Int, queueMs: Int = 0, packets: Int = 0, muted: Boolean = false, wired: Boolean = false, twice: Boolean = false): ByteArray =
            ByteBuffer.allocate(17).putInt(lastFrame).putShort(lossPermille.toShort())
                .putShort(jitterMs.coerceIn(0, 65535).toShort()).putShort(decodeMs.coerceIn(0, 65535).toShort())
                .putShort(rttMs.coerceIn(0, 65535).toShort()).putShort(queueMs.coerceIn(0, 65535).toShort()).putShort(packets.coerceIn(0, 65535).toShort()).put(((if (muted) 1 else 0) or (if (wired) 2 else 0) or (if (twice) PairedSound.TWICE else 0) or NAMES_LOSSES).toByte()).array()
    }
}
