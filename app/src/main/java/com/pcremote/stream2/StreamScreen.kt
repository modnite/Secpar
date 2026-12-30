package com.pcremote.stream2

import android.app.Activity
import android.content.Context
import android.content.pm.ActivityInfo
import android.graphics.BitmapFactory
import android.util.Base64
import android.view.SurfaceHolder
import android.view.SurfaceView
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.material3.Icon
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.drawscope.withTransform
import androidx.compose.ui.layout.layout
import androidx.compose.ui.unit.Constraints
import com.pcremote.stream.ZoomPan
import com.pcremote.ui.theme.MidnightShapes
import kotlin.math.abs
import kotlin.math.roundToInt
import androidx.compose.foundation.layout.*
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.input.pointer.PointerEventType
import androidx.compose.ui.input.pointer.motionEventSpy
import androidx.compose.ui.input.pointer.pointerHoverIcon
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChanged
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import com.pcremote.R
import com.pcremote.agent.AgentState
import com.pcremote.agent.Msg
import com.pcremote.modes.KeepScreenOn
import com.pcremote.modes.TrackpadModel
import com.pcremote.modes.KeyInput
import com.pcremote.ui.components.PING_HISTORY
import com.pcremote.modes.rememberAgentSession
import com.pcremote.modes.toMsg
import com.pcremote.modes.touchesTaken
import com.pcremote.prs.CodecPicker
import com.pcremote.prs.Cursor
import com.pcremote.settings.SettingsModel
import com.pcremote.stream.KeyEvt
import com.pcremote.stream.LinkState
import com.pcremote.stream.Shortcut
import com.pcremote.stream.StreamOverlay
import com.pcremote.stream.ToolbarActions
import com.pcremote.stream.ToolbarState
import com.pcremote.ui.components.GhostButton
import com.pcremote.ui.components.PrimaryButton
import com.pcremote.ui.theme.LocalMidnight
import com.pcremote.ui.theme.rememberHaptics
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.flatMapLatest
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch

/** The formats this device asks for, from the Codec setting and what it can decode. */
private fun offeredCodecs(settings: SettingsModel): List<String> =
    CodecPicker.offer(CodecPicker.supported(), settings.codec, settings.failedCodec(com.pcremote.BuildConfig.VERSION_CODE))

/** Screen mode on our own engine: fullscreen video, trackpad or direct touch, keyboard, PC cursor. */
@OptIn(androidx.compose.ui.ExperimentalComposeUiApi::class)
@Composable
fun StreamScreen(
    pcId: String,
    /** False while this stream waits behind another (StreamHost): no sound, no input, no bar. */
    front: Boolean = true,
    switch: StreamSwitch? = null,
    onBar: (ToolbarState) -> Unit = {},
    /** Its first picture is on its surface. */
    onPicture: () -> Unit = {},
    onBack: () -> Unit,
    /** The page says the stream failed, or no longer does. */
    onFailure: (Boolean) -> Unit = {},
    /** The next stream needs this one's decoder: the picture stands still meanwhile. */
    lend: Boolean = false,
    /** Asks the stream on screen for its decoder. False when it already gave it. */
    borrow: () -> Boolean = { false },
) {
    val ctx = LocalContext.current
    val session = rememberAgentSession(pcId) ?: run { LaunchedEffect(Unit) { onBack() }; return }
    val settings = remember { SettingsModel.get(ctx) }
    val scope = rememberCoroutineScope()
    val haptics = rememberHaptics()
    val agent by session.conn.state.collectAsState()
    com.pcremote.guest.GuestSessionEffects(session, front, onBack)
    var shareClipboard by remember { mutableStateOf(settings.shareClipboard) }
    com.pcremote.modes.ClipboardSync(session, agent, shareClipboard && front)
    val toolbar = remember {
        ToolbarState().apply {
            pcName = session.pc.name; connecting = session.pc.name
            sizeW = settings.resolution.first; sizeH = settings.resolution.second
            this.shareClipboard = settings.shareClipboard; audioOn = settings.playHostAudio
            fullColour = settings.fullColour; smooth = settings.smooth; statsPinned = settings.statsPinned
            decoder = settings.decoder; codec = settings.codec
            hevcDecoder = runCatching { "hevc" in CodecPicker.supported() }.getOrDefault(true)
            fps = settings.frameRate; bitrateMbps = settings.bitrateMbps; matchSoundMs = settings.matchSoundMs
            com.pcremote.prs.CodecPicker.preference = settings.decoder
            softwareDecoder = runCatching { com.pcremote.prs.CodecPicker.hasSoftware() }.getOrDefault(false)
        }
    }
    LaunchedEffect(Unit) { onBar(toolbar) }
    val shown by rememberUpdatedState(front)
    // Taking over from another computer: the bar stays open or closed, and muted stays muted.
    LaunchedEffect(front) {
        if (front) switch?.before?.takeIf { it !== toolbar }?.let {
            toolbar.showPerf = it.showPerf; toolbar.statsPinned = it.statsPinned; toolbar.muted = it.muted; toolbar.volume = it.volume
            toolbar.trackpad = it.trackpad; toolbar.buttonHidden = it.buttonHidden
        }
    }
    toolbar.computers = if (front) switch?.others.orEmpty() else emptyList()
    LaunchedEffect(front, switch?.failed) {
        if (front) switch?.failed?.let { toolbar.notice = it; switch.failedShown() }
    }

    // Leaving the stream ends the session: with "Auto-send logs" on, the log goes.
    DisposableEffect(Unit) {
        val began = System.currentTimeMillis()
        onDispose {
            val minutes = (System.currentTimeMillis() - began) / 60_000
            if (shown) com.pcremote.account.Diagnostics.afterSession(ctx, "This device's stream from a host ended after about $minutes min.")
        }
    }
    // The network link (Wi-Fi signal and rates, or Ethernet or mobile data) in the log every 30 s.
    LaunchedEffect(Unit) {
        while (true) {
            kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) { NetLink.describe(ctx) }?.let { android.util.Log.i("PcrLink", it) }
            delay(30_000)
        }
    }
    // One back gesture is easy to make by accident mid-game, so the first one only says how to
    // leave, on the stream's fading notice line, and a second within 3 s disconnects (owner, 2026-12-18).
    var lost by remember { mutableStateOf<StreamUi.Failed?>(null) }
    var backAt by remember { androidx.compose.runtime.mutableLongStateOf(0L) }
    BackHandler(front) {
        val now = android.os.SystemClock.uptimeMillis()
        // Nothing streams yet, or it failed: the screen's own Cancel or Back.
        if (!toolbar.connected || lost != null || backAt != 0L && now - backAt < BACK_AGAIN_MS) onBack()
        else { backAt = now; toolbar.notice = "Back again to disconnect" }
    }

    var surface by remember { mutableStateOf<SurfaceHolder?>(null) }
    // The holder stays the same object when its surface is a new one.
    var surfaces by remember { mutableIntStateOf(0) }
    var cursorShape by remember { mutableStateOf<HostPointer.Shape?>(null) }
    var cursorShapes by remember { mutableIntStateOf(0) }
    var pipe by remember { mutableStateOf<PrsPipeline?>(null) }
    val heat = remember { HeatSteps() }
    var attempt by remember { mutableIntStateOf(0) }

    // one socket per stream.start: STUN runs on it before asking, so its candidates go in the request
    val asked = remember { java.util.concurrent.atomic.AtomicReference<com.pcremote.remote.PeerSocket?>() }
    val nextSock = remember { java.util.concurrent.atomic.AtomicReference<com.pcremote.remote.PeerSocket?>() }
    // A host that takes the public address later gets the start at once, and may send its own the same way.
    fun late() = (session.conn.state.value as? com.pcremote.agent.AgentState.Online)?.caps?.contains("latecand") == true
    val hostPublic = remember { java.util.concurrent.CopyOnWriteArrayList<Pair<Long, String>>() }
    // A host that moves to another screen with a new stream (Linux) says goodbye on the old one first:
    // that goodbye, and any from a stream already replaced, must not leave the computer.
    val moving = remember { java.util.concurrent.atomic.AtomicBoolean(false) }
    // Set once the controller exists: its own pipelines report when full colour is too slow.
    val currentStream = remember { java.util.concurrent.atomic.AtomicReference<StreamController?>() }
    val dropFullColour = remember { java.util.concurrent.atomic.AtomicReference<(() -> Boolean)?>() }
    val controller = remember(attempt) {
        StreamController(scope, session::send, session.conn.incoming, { ready, failed ->
            val sock = nextSock.getAndSet(null) ?: com.pcremote.remote.PeerSocket()
            lateinit var created: PrsPipeline
            created = PrsPipeline(ready, session.conn.connectedHost ?: session.pc.allHosts.first(), sock, surface!!.surface, session.pc.relay,
                // The host ends a stream when its control connection drops (a relay or Wi-Fi blip):
                // the goodbye often arrives before this phone notices the drop. Ask for the stream
                // again rather than leaving the computer; the control connection reconnects by
                // itself, and a computer that is really gone shows the failure with Retry and Back.
                { m -> session.send(m) }, {
                    // Remembered, so the next stream does not start with the same failure. Not for a stream
                    // behind another: this device may only have no room for a second decoder.
                    if (shown && created.codec != "h264" && created.undecodable) settings.codecFailed(created.codec, com.pcremote.BuildConfig.VERSION_CODE)
                    failed()
                }, onEnded = { if (pipe === created && !moving.get()) scope.launch { attempt++ } },
                // The control connection may be just as dead without having noticed.
                onSilent = { session.conn.check() },
                onGone = { answered -> scope.launch {
                    if (pipe === created) { if (answered) attempt++ else currentStream.get()?.unanswered() }
                } },
                appVsyncOffsetNs = (ctx as? Activity)?.window?.decorView?.display?.appVsyncOffsetNanos ?: 0L,
                onFullColourTooSlow = { scope.launch {
                    if (dropFullColour.get()?.invoke() == true) toolbar.colourNotice = "Full colour off · too slow to draw here"
                } },
                onFullColourFailed = { scope.launch {
                    settings.fullColourFailed(ready.w, ready.h, com.pcremote.BuildConfig.VERSION_CODE)
                    if (dropFullColour.get()?.invoke() == true) toolbar.colourNotice = "Full colour off" else failed()
                } },
                guestTurn = com.pcremote.guest.GuestSessions.find(session.pc.id)?.turn,
                pathProbe = (agent as? com.pcremote.agent.AgentState.Online)?.caps?.contains("pathprobe") == true,
                relayPaths = (agent as? com.pcremote.agent.AgentState.Online)?.caps?.contains("relaypaths") == true,
                ipv6 = (agent as? com.pcremote.agent.AgentState.Online)?.caps?.contains("ipv6") == true,
                camSpare = (agent as? com.pcremote.agent.AgentState.Online)?.caps?.contains("camspare") == true,
                roams = (agent as? com.pcremote.agent.AgentState.Online)?.caps?.contains("roam") == true,
                cam264 = (agent as? com.pcremote.agent.AgentState.Online)?.caps?.contains("cam264") == true,
                context = ctx.applicationContext, fastest = settings.fastestFrames, pcId = session.pc.id)
            hostPublic.filter { it.first == ready.session }.forEach { created.addPublic(it.second) }
            created.setMuted(toolbar.muted || !shown); created.setVolume(toolbar.volume)
            pipe = created
            moving.set(false)
            created
        }, offeredCodecs(settings), prepare = {
            kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) {
                val late = late()
                val s = com.pcremote.remote.PeerSocket(if (late) null else com.pcremote.remote.PeerSocket.CLOUDFLARE_STUN)
                nextSock.getAndSet(s)?.close()
                // Reached from outside its network: the relay's credentials are ready by the time a direct path fails.
                val relay = session.pc.relay
                if (session.conn.connectedHost == com.pcremote.agent.RELAY_HOST && relay != null && com.pcremote.guest.GuestSessions.find(session.pc.id)?.turn == null)
                    kotlin.concurrent.thread(name = "pcr-turn-creds") { com.pcremote.remote.TurnCreds.fetch(relay) }
                if (late) s.findPublic({ com.pcremote.remote.PeerSocket.CLOUDFLARE_STUN }) { c -> session.send(Msg.StreamCand(c, public = true)) }
                asked.set(s)
                s.candidates().also { if (!isActive && nextSock.compareAndSet(s, null)) s.close() } // stopped meanwhile
            }
        }, late = { if (late()) listOfNotNull(asked.get()?.public) else null }, live = { (session.conn.state.value as? com.pcremote.agent.AgentState.Online)?.caps?.contains("liverate") == true })
    }
    dropFullColour.set(controller::dropFullColour)
    currentStream.set(controller)
    controller.roomMade = { !shown && borrow() }
    controller.onColourNotice = { line -> scope.launch { toolbar.colourNotice = line } }
    val ui by controller.ui.collectAsState()

    // start once the agent is online and the surface exists; stop when either goes away. A running
    // stream rides out a control connection that is reconnecting (a relay blip): the video comes
    // over its own UDP path and the host keeps it for a while, so tearing it down at once only
    // made the phone drop and restart its stream while a laptop on the LAN held steady (owner,
    // 2026-12-11). A host that ends it anyway says goodbye, and that restarts it as before.
    // Twenty seconds at most (the host keeps a stream that long): a computer that is really gone
    // shows the failure with Retry and Back, as before.
    // Disconnected on the computer by its owner: leave the stream, don't ask for it again. Computers
    // shows a notice that clears itself, without Retry.
    LaunchedEffect(agent) {
        if ((agent as? AgentState.Failed)?.reason == com.pcremote.agent.FailReason.DISCONNECTED) {
            if (shown) com.pcremote.agent.HostEndedNotice.show(session.pc.name)
            onBack()
        } else if (!shown && (agent as? AgentState.Failed)?.let { it.reason != com.pcremote.agent.FailReason.UNREACHABLE } == true) onBack()
    }
    val reconnecting = agent is AgentState.Connecting ||
        (agent as? AgentState.Failed)?.reason == com.pcremote.agent.FailReason.UNREACHABLE
    var rideOver by remember { mutableStateOf(false) }
    LaunchedEffect(reconnecting, attempt) { rideOver = false; if (reconnecting) { delay(RIDE_OUT_MS); rideOver = true } }
    val riding = reconnecting && !rideOver && pipe != null
    // The picture may stand still while the connection is made again: say so, but not for a blink.
    var reconnectShown by remember { mutableStateOf(false) }
    LaunchedEffect(riding) { reconnectShown = false; if (riding) { delay(1000); reconnectShown = true } }
    val reconnectText = stringResource(R.string.pcr_conn_reconnecting)
    toolbar.switching = when { !front -> null; reconnectShown && riding -> reconnectText; else -> switch?.connecting }
    var wasOnline by remember { mutableStateOf(false) }
    LaunchedEffect(agent) { if (agent is AgentState.Online) wasOnline = true }
    lost = if (front) connectionFailure(agent, wasOnline, rideOver)?.let { StreamUi.Failed(it, "") } else null
    val ready = (agent is AgentState.Online || riding) && surface != null
    // A reconnect takes the computer's offers away for a moment; the bar keeps its controls meanwhile.
    var caps by remember { mutableStateOf(emptySet<String>()) }
    (agent as? AgentState.Online)?.let { caps = it.caps }
    DisposableEffect(controller, ready, surfaces) {
        if (ready) {
            val wanted = request(ctx, settings).copy(display = savedDisplay(ctx, pcId))
            // Not another try where it failed before: that costs seconds at every start.
            val base = HeatSteps.cooler(if (wanted.fullColour && settings.fullColourFailedAt(wanted.w, wanted.h, com.pcremote.BuildConfig.VERSION_CODE)) {
                toolbar.fullColour = false; wanted.copy(fullColour = false)
            } else wanted, heat.steps, 1080)
            // a friend hears the computer only when the grant has audio
            val friendNoAudio = com.pcremote.guest.GuestSessions.isGuest(pcId) && !com.pcremote.guest.GuestSessions.allows(pcId, "audio")
            controller.start(if (friendNoAudio) base.copy(audio = false) else base)
        }
        onDispose { controller.stop(); pipe = null; nextSock.getAndSet(null)?.close() }
    }
    LaunchedEffect(lend, pipe) { pipe?.apply { if (lend) rest() else wake() } }
    LaunchedEffect(front, pipe) { pipe?.apply { setMuted(toolbar.muted || !front); setVolume(toolbar.volume) } }
    LaunchedEffect(front, pipe) {
        val waiting = pipe?.takeIf { !front } ?: return@LaunchedEffect
        while (!waiting.hasPicture) delay(30)
        onPicture()
    }
    val zoom = remember { ZoomPan() }
    @OptIn(ExperimentalLayoutApi::class)
    val imeShown = WindowInsets.isImeVisible
    LaunchedEffect(imeShown, toolbar.keyboardOpen) { toolbar.imeChanged(imeShown) }
    // What mobile data or heat take off the settings, on the running stream. True when it changes something.
    var onMobile by remember { mutableStateOf<Boolean?>(null) }
    fun followLimits(): Boolean {
        val r = HeatSteps.cooler(request(ctx, settings), heat.steps, (controller.ui.value as? StreamUi.Streaming)?.h ?: 1080)
        moving.set(true); scope.launch { delay(3_000); moving.set(false) }
        return controller.limit(r.w, r.h, r.fps, r.maxKbps)
    }
    // a picked size is pending until the host answers with a new stream.ready; older hosts never do
    val resize = remember { ResizeWait() }
    var resizeTick by remember { mutableIntStateOf(0) }
    LaunchedEffect(resizeTick) {
        while (true) {
            val next = resize.nextChangeMs(System.currentTimeMillis())
            toolbar.resizeNotice = resize.showNotice(System.currentTimeMillis())
            delay(next ?: break)
        }
    }
    LaunchedEffect(session) {
        session.conn.incoming.collect { m ->
            if (m is Msg.StreamReady) { resize.answered(); toolbar.resizeNotice = false }
            if (m is Msg.Access) AccessNotice.of(m)?.let { toolbar.notice = it }
            if (m is Msg.StreamCand) {
                val of = m.session
                if (!m.public) pipe?.addCandidate(m.c, m.relays)
                // Its IPv6 address, in answer to ours: only the running stream asked for it.
                else if (of == null) pipe?.addPublic(m.c)
                else {
                    if (hostPublic.size >= 16) hostPublic.removeAt(0)
                    hostPublic.add(of to m.c)
                    pipe?.takeIf { it.session == of }?.addPublic(m.c)
                }
            }
            if (m is Msg.StreamDisplays) {
                if (m.current != toolbar.display) zoom.reset()
                toolbar.displays = m.list; toolbar.display = m.current
            }
            if (m is Msg.CursorShape) runCatching {
                val b = Base64.decode(m.png, Base64.DEFAULT)
                val bitmap = BitmapFactory.decodeByteArray(b, 0, b.size)
                if (bitmap != null && bitmap.width in 1..512 && bitmap.height in 1..512)
                    cursorShape = HostPointer.Shape(++cursorShapes, bitmap, m.hx, m.hy, m.name)
            }
        }
    }

    // stats → toolbar
    val stats by remember(pipe) { pipe?.stats ?: MutableStateFlow(com.pcremote.prs.Stats()) }.collectAsState()
    val streaming = ui as? StreamUi.Streaming
    toolbar.connected = streaming != null
    toolbar.hostSlow = streaming?.hostEncoder == "slow"
    toolbar.connecting = if (streaming == null && ui is StreamUi.Connecting) session.pc.name else null
    toolbar.link = if (stats.lossPct > 5f || stats.rttMs > 80) LinkState.POOR else LinkState.GOOD
    val route by remember(pipe) { pipe?.route ?: MutableStateFlow("Connecting") }.collectAsState()
    // Each stats sample adds its round trip to the ping bars; the strip shows the ping there, not in its text.
    LaunchedEffect(stats) { if (stats.rttMs > 0) toolbar.rttHistory = (toolbar.rttHistory + stats.rttMs).takeLast(PING_HISTORY) }
    LaunchedEffect(pipe) { toolbar.rttHistory = emptyList() }
    // The network can change mid-stream.
    LaunchedEffect(pipe) {
        val p = pipe ?: return@LaunchedEffect
        while (true) {
            p.setWired(NetLink.wired(ctx))
            // The bitrate limit for mobile data holds in both directions.
            val mobile = NetLink.mobile(ctx)
            if (mobile != null && mobile != onMobile) {
                val first = onMobile == null
                onMobile = mobile
                if (!first && followLimits()) toolbar.notice = if (mobile) "Mobile data · lower bitrate" else "Wi-Fi · full bitrate"
            }
            toolbar.bluetoothSound = p.bluetoothSound
            p.matchSound(toolbar.matchSoundMs)
            delay(3_000)
        }
    }
    HeatEffect(front && streaming != null, heat) {
        if (followLimits()) toolbar.notice = if (heat.steps > 0) "Device is hot · lower quality" else "Quality restored"
    }
    HeadphonesEffect(front && pipe != null) {
        if (!toolbar.muted) { toolbar.muted = true; pipe?.setMuted(true); toolbar.notice = "Headphones disconnected · muted" }
    }
    OtherSoundEffect(front && pipe != null && settings.pauseOtherSound) { pipe?.sounding == true }
    if (front) ScreenRateEffect(streaming?.fps ?: 0)
    DisposableEffect(session) {
        val stop = NetLink.onChange(ctx) {
            android.util.Log.i("PcrLink", "the network changed")
            pipe?.networkChanged(); session.conn.check()
        }
        onDispose { stop() }
    }
    LaunchedEffect(session) {
        session.conn.state.collect { if (it is com.pcremote.agent.AgentState.Online) pipe?.offerAgain() }
    }
    // The bar shows the short form, as the desktop does; the full line is on the Stats for nerds page
    // (the desktop's tooltip on the same numbers).
    val strip = streaming?.let {
        val (decoded, drawn) = pipe?.frameRates() ?: (-1f to -1f)
        StripStats(it.w, it.h, it.fps, route, 0, stats.kbps, stats.fps, pipe?.decoderName.orEmpty(),
            decoded, drawn, pipe?.fullColour == true,
            if (stats.kbps > 0 || stats.fps > 0) stats.downLossPct else -1f, stats.upLossPct, it.hostEncoder)
    }
    // Until the first stats sample the bar says it is waiting, as the desktop does.
    toolbar.perfText = strip?.takeIf { stats.kbps > 0 || stats.fps > 0 }?.let(::compactText).orEmpty()
    toolbar.perfDetails = strip?.let(::stripText).orEmpty()
    LaunchedEffect(stats, pipe) { toolbar.delay = pipe?.delayParts(stats).orEmpty() }

    // latest controller: a retry builds a new one, and handlers created earlier must reach it
    val currentController by rememberUpdatedState(controller)
    val send: (Msg) -> Unit = { currentController.sendInput(it) }
    // As the surface goes, not by an effect a frame later: until then the decoder draws on a dead
    // surface and fails, and a stream answered then has none to start on.
    fun stopStream() { currentController.stop(); pipe = null; nextSock.getAndSet(null)?.close() }
    val desktop = remember { DesktopInput(send) }
    // Controllers go over the stream, so they stay through a control connection that is reconnecting.
    var padOffered by remember { mutableStateOf(false) }
    val padNow = (agent as? AgentState.Online)?.caps?.contains("pad")
    LaunchedEffect(padNow) { padNow?.let { padOffered = it } }
    com.pcremote.modes.PhysicalPadsEffect(send, session.conn.incoming, padOffered && front, keepOnDispose = true, online = agent is AgentState.Online)
    val activity = ctx as? com.pcremote.MainActivity
    // Behind another stream there is as little on top as in a small picture-in-picture window.
    val inPip = !front || activity?.pipVisible == true
    DisposableEffect(activity, streaming?.w, streaming?.h, front) {
        if (!front) return@DisposableEffect onDispose {}
        activity?.configureStreamPip(streaming != null, streaming?.w ?: 16, streaming?.h ?: 9)
        onDispose { activity?.configureStreamPip(false) }
    }
    DisposableEffect(activity, controller, front) {
        if (!front) return@DisposableEffect onDispose {}
        activity?.onStreamHidden = {
            stopStream()
            // This page stays until its exit animation has run, which waits for the app to be seen again.
            if (!com.pcremote.guest.GuestSessions.isGuest(pcId)) {
                session.conn.close()
                // The small window closed by hand is meant to end it; a locked device or a call isn't.
                if (activity?.pipVisible != true) StreamReturn.hidden(pcId, android.os.SystemClock.elapsedRealtime())
            }
            onBack()
        }
        onDispose { activity?.onStreamHidden = null }
    }
    val captureView = remember { java.util.concurrent.atomic.AtomicReference<android.view.View?>() }
    var captured by remember { mutableStateOf(false) }
    var hardwarePointerInView by remember { mutableStateOf(false) }
    val capture = remember {
        DesktopCapture(desktop::release, { on ->
            captured = on
            captureView.get()?.let { view ->
                if (on) { view.requestFocus(); view.requestPointerCapture() } else view.releasePointerCapture()
            }
        }, freePointer = true)
    }
    LaunchedEffect(inPip, streaming != null) {
        capture.setRequested(streaming != null && !inPip)
    }
    DisposableEffect(activity, streaming != null, front) {
        if (!front) return@DisposableEffect onDispose {}
        if (streaming != null) {
            activity?.desktopInput = desktop
            activity?.desktopCapture = capture
            activity?.captureMetaKey(true)
            capture.setRequested(true)
        }
        onDispose {
            capture.setRequested(false)
            if (streaming != null) activity?.captureMetaKey(false)
            if (activity?.desktopInput === desktop) { activity.desktopInput = null; activity.desktopCapture = null }
        }
    }
    // dock keyboard chords: kept here, never forwarded to the PC (the PC's held Ctrl and Alt are released first)
    DisposableEffect(activity, front) {
        if (!front) return@DisposableEffect onDispose {}
        activity?.streamChords = { chord ->
            desktop.release()
            when (chord) {
                StreamChord.DISCONNECT -> onBack()
                StreamChord.TOGGLE_BUTTON -> toolbar.buttonHidden = !toolbar.buttonHidden
            }
        }
        onDispose { activity?.streamChords = null }
    }
    // This device's microphone on the computer, as on the desktop: the menu row asks, the computer
    // answers dev.ready, then MIC packets flow on the stream until either side stops it.
    toolbar.micOffered = "mic" in caps && MicCapture.supported
    val mic = remember { java.util.concurrent.atomic.AtomicReference<MicCapture?>() }
    val currentPipe by rememberUpdatedState(pipe)
    val micStopped: (String?) -> Unit = { reason ->
        mic.getAndSet(null)?.stop()
        toolbar.micLive = false
        if (toolbar.micOn) { toolbar.micOn = false; reason?.let { toolbar.notice = if ("microphone" in it) it else "Microphone: $it" } }
    }
    val askMic = rememberLauncherForActivityResult(androidx.activity.result.contract.ActivityResultContracts.RequestPermission()) { granted ->
        if (granted && toolbar.micOn) session.send(Msg.DevStart("mic"))
        else micStopped("allow Secpar to use the microphone in Android's settings")
    }
    // The camera the same way (cap `cam`): the stream bar's Camera glyph asks, dev.ready starts it.
    val camSupported = remember { CamCapture.supported(ctx) }
    toolbar.camOffered = "cam" in caps && camSupported
    val cam = remember { java.util.concurrent.atomic.AtomicReference<CamCapture?>() }
    val camStopped: (String?) -> Unit = { reason ->
        cam.getAndSet(null)?.stop()
        toolbar.camLive = false
        if (toolbar.camOn) { toolbar.camOn = false; reason?.let { toolbar.notice = if ("camera" in it) it else "Camera: $it" } }
    }
    val askCam = rememberLauncherForActivityResult(androidx.activity.result.contract.ActivityResultContracts.RequestPermission()) { granted ->
        if (granted && toolbar.camOn) session.send(camStart(agent, settings))
        else camStopped("allow Secpar to use the camera in Android's settings")
    }
    // Capture from the source chosen in Settings or the stream bar.
    val startMic: () -> MicCapture = {
        MicCapture(ctx, settings.micSource, { currentPipe?.sendMic(it) }, { reason ->
            scope.launch { session.send(Msg.DevStop("mic")); micStopped(reason) }
        })
    }
    // The host's answer says what size its camera has.
    val camHeight = remember { java.util.concurrent.atomic.AtomicInteger(720) }
    val camOut = remember { object : CamOut {
        private val now get() = currentPipe?.camOut
        override val step get() = now?.step ?: com.pcremote.prs.CamRate.STEPS[0]
        override val video get() = now?.video ?: false
        override val room get() = now?.room ?: false
        override fun full() = now?.full() ?: false
        override fun starts() { now?.starts() }
        override fun send(packet: ByteArray) { now?.send(packet) }
    } }
    val startCam: () -> CamCapture = {
        CamCapture(ctx, settings.camSource, camHeight.get(), camOut) { reason ->
            scope.launch { session.send(Msg.DevStop("cam")); camStopped(reason) }
        }
    }
    LaunchedEffect(session) {
        session.conn.incoming.collect { m ->
            when {
                m is Msg.DevReady && m.kind == "mic" -> if (toolbar.micOn && mic.get() == null) {
                    toolbar.micLive = true
                    mic.set(startMic())
                }
                m is Msg.DevStop && m.kind == "mic" -> micStopped(m.msg)
                m is Msg.DevReady && m.kind == "cam" -> if (toolbar.camOn && cam.get() == null) {
                    toolbar.camLive = true
                    camHeight.set(if (m.h == 1080) 1080 else 720)
                    cam.set(startCam())
                }
                m is Msg.DevKey && m.kind == "cam" -> currentPipe?.askCamFull()
                m is Msg.DevStop && m.kind == "cam" -> camStopped(m.msg)
                // The host lets go of the device at once; capture here stops with it.
                m is Msg.Access -> { if ("mic" in m.off) micStopped(null); if ("cam" in m.off) camStopped(null) }
                // A computer that predates the microphone or camera: never end the stream over it.
                m is Msg.Error && (m.of == "dev.start" || m.of == "dev.stop") -> { micStopped(m.msg.ifEmpty { null }); camStopped(m.msg.ifEmpty { null }) }
            }
        }
    }
    // A new stream (a reconnect) starts without the computer's microphone: ask again. So does a
    // control connection that came back under a stream that kept running.
    val online = agent is AgentState.Online
    LaunchedEffect(pipe, online) {
        mic.getAndSet(null)?.stop(); toolbar.micLive = false
        if (pipe != null && online && toolbar.micOn) session.send(Msg.DevStart("mic"))
        cam.getAndSet(null)?.stop(); toolbar.camLive = false
        if (pipe != null && online && toolbar.camOn) session.send(camStart(agent, settings))
    }
    // Android takes the camera from an app nobody sees; it comes back on with the app.
    val owner = androidx.lifecycle.compose.LocalLifecycleOwner.current
    DisposableEffect(owner) {
        val watch = androidx.lifecycle.LifecycleEventObserver { _, event ->
            when (event) {
                androidx.lifecycle.Lifecycle.Event.ON_STOP -> cam.getAndSet(null)?.stop()
                androidx.lifecycle.Lifecycle.Event.ON_START -> if (toolbar.camOn && toolbar.camLive && cam.get() == null) cam.set(startCam())
                else -> {}
            }
        }
        owner.lifecycle.addObserver(watch)
        onDispose { owner.lifecycle.removeObserver(watch) }
    }
    DisposableEffect(Unit) {
        onDispose {
            mic.getAndSet(null)?.stop(); if (toolbar.micOn) session.send(Msg.DevStop("mic")); toolbar.micOn = false; toolbar.micLive = false
            cam.getAndSet(null)?.stop(); if (toolbar.camOn) session.send(Msg.DevStop("cam")); toolbar.camOn = false; toolbar.camLive = false
        }
    }
    val slop = with(androidx.compose.ui.platform.LocalDensity.current) { com.pcremote.modes.FingerScroll.SLOP_DP.dp.toPx() }
    val trackpad = remember { TrackpadModel(settings.pointerSpeed, settings.naturalScroll, slop, settings.smoothScroll) }
    val pointer = remember(pipe) { LocalPointer() }
    val direct = remember { DirectTouchModel(settings.naturalScroll, slop, settings.smoothScroll) }
    toolbar.mouseCaptured = captured
    toolbar.canCaptureMouse = false
    toolbar.canPip = activity?.supportsPip == true
    val switchNow by rememberUpdatedState(switch)
    val actions = remember {
        object : ToolbarActions {
            override fun shortcut(s: Shortcut) = s.events().forEach { send(it.toMsg()) }
            override fun captureMouse() { capture.setUiOpen(false); capture.setRequested(true) }
            override fun pictureInPicture() { activity?.enterStreamPip() }
            override fun keyboard() = toolbar.tapKeyboard()
            override fun setTrackpad(on: Boolean) { toolbar.trackpad = on }
            override fun disconnect() = onBack()
            override fun switchComputer(id: String) { switchNow?.pick?.invoke(id) }
            override fun keys(events: List<KeyEvt>) = events.forEach { send(it.toMsg()) }
            override fun setShareClipboard(on: Boolean) { shareClipboard = on; settings.shareClipboard = on }
            override fun audioDetails() = pipe?.audioDetails().orEmpty()
            override fun copyText(text: String) {
                val cm = ctx.getSystemService(Context.CLIPBOARD_SERVICE) as android.content.ClipboardManager
                cm.setPrimaryClip(android.content.ClipData.newPlainText("Audio details", text))
            }
            override fun reopenAudio() { pipe?.reopenAudio() }
            override fun setMuted(on: Boolean) { pipe?.setMuted(on) }
            override fun setMic(on: Boolean) {
                if (!on) { session.send(Msg.DevStop("mic")); micStopped(null); return }
                if (androidx.core.content.ContextCompat.checkSelfPermission(ctx, android.Manifest.permission.RECORD_AUDIO)
                    == android.content.pm.PackageManager.PERMISSION_GRANTED) session.send(Msg.DevStart("mic"))
                else askMic.launch(android.Manifest.permission.RECORD_AUDIO)
            }
            override fun micSources() = MicSources.list(ctx)
            override fun camSources() = CamSources.list(ctx)
            override fun micSource() = settings.micSource
            override fun camSource() = settings.camSource
            // The host's device stays; only what feeds it changes.
            override fun pickMic(id: String) {
                if (id == settings.micSource) return
                settings.micSource = id
                mic.getAndSet(null)?.let { it.stop(); mic.set(startMic()) }
            }
            override fun pickCam(id: String) {
                if (id == settings.camSource) return
                settings.camSource = id
                cam.getAndSet(null)?.let { it.stop(); cam.set(startCam()) }
            }
            override fun setCam(on: Boolean) {
                if (!on) { session.send(Msg.DevStop("cam")); camStopped(null); return }
                if (androidx.core.content.ContextCompat.checkSelfPermission(ctx, android.Manifest.permission.CAMERA)
                    == android.content.pm.PackageManager.PERMISSION_GRANTED) session.send(camStart(agent, settings))
                else askCam.launch(android.Manifest.permission.CAMERA)
            }
            override fun selectDisplay(id: String) {
                // The old stream says goodbye at once; Windows keeps its stream, so the guard lapses by itself.
                moving.set(true); scope.launch { kotlinx.coroutines.delay(3_000); moving.set(false) }
                currentController.selectDisplay(id); if (!com.pcremote.guest.GuestSessions.isGuest(pcId)) saveDisplay(ctx, pcId, id); zoom.reset()
            }
            override fun setFullColour(on: Boolean) {
                // Saved as the setting too. The old stream ends as the new one is asked for, so the
                // reconnect guard holds for a moment, as for a display switch.
                settings.fullColour = on; if (on) settings.fullColourRetry()
                moving.set(true); scope.launch { kotlinx.coroutines.delay(3_000); moving.set(false) }
                currentController.setFullColour(on)
            }
            override fun setSmooth(on: Boolean) {
                settings.smooth = on
                moving.set(true); scope.launch { kotlinx.coroutines.delay(3_000); moving.set(false) }
                currentController.setSmooth(on)
            }
            override fun setDecoder(preference: String) {
                settings.decoder = preference
                com.pcremote.prs.CodecPicker.preference = preference
                moving.set(true); scope.launch { kotlinx.coroutines.delay(3_000); moving.set(false) }
                currentController.restart()
            }
            override fun setCodec(choice: String) {
                settings.codec = choice
                moving.set(true); scope.launch { kotlinx.coroutines.delay(3_000); moving.set(false) }
                currentController.setCodecs(offeredCodecs(settings))
            }
            override fun setRate(fps: Int, bitrateMbps: Int) {
                // Saved as the settings too, as the size is. The stream is asked for again.
                settings.frameRate = fps; settings.bitrateMbps = bitrateMbps
                heat.picked(android.os.SystemClock.elapsedRealtime())
                val r = request(ctx, settings)
                moving.set(true); scope.launch { kotlinx.coroutines.delay(3_000); moving.set(false) }
                currentController.setRate(r.fps, r.maxKbps)
            }
            override fun setVolume(v: Float) { pipe?.setVolume(v) }
            override fun setMatchSound(ms: Int) { settings.matchSoundMs = ms; pipe?.matchSound(ms) }
            override fun setStatsPinned(on: Boolean) { settings.statsPinned = on }
            override fun selectSize(w: Int, h: Int) {
                settings.resolution = w to h; heat.picked(android.os.SystemClock.elapsedRealtime())
                currentController.selectSize(w, h)
                // Automatic follows the size; otherwise the old size's limit stayed.
                if (settings.bitrateMbps == 0) request(ctx, settings).let { r ->
                    moving.set(true); scope.launch { kotlinx.coroutines.delay(3_000); moving.set(false) }
                    currentController.setRate(r.fps, r.maxKbps)
                }
                resize.asked(System.currentTimeMillis()); resizeTick++
            }
        }
    }

    val c = LocalMidnight.current
    var box by remember { mutableStateOf(IntSize.Zero) }
    LaunchedEffect(box) { zoom.setContentSize(box.width.toFloat(), box.height.toFloat()) }
    Box(Modifier.fillMaxSize().background(Color.Black).onSizeChanged { box = it }) {
        val pic = streaming?.let { fit(box, it.w, it.h) }
        // A captured mouse pushed past the picture's edge lets go into the black bar (LetterboxEscape).
        val letterbox = remember { LetterboxEscape() }
        val escapePic = rememberUpdatedState(pic); val escapeBox = rememberUpdatedState(box)
        val escapeStream = rememberUpdatedState(streaming); val escapePipe = rememberUpdatedState(pipe)
        fun escapes(event: android.view.MotionEvent): Boolean {
            val p = escapePic.value ?: return false
            val s = escapeStream.value ?: return false
            val cur = escapePipe.value?.cursor?.value ?: return false
            if (event.actionMasked != android.view.MotionEvent.ACTION_MOVE || !capture.hostRelative || cur.visible
                || desktop.buttonsHeld || zoom.isZoomed || !event.isFromSource(android.view.InputDevice.SOURCE_MOUSE_RELATIVE)) { letterbox.reset(); return false }
            var dx = event.getAxisValue(android.view.MotionEvent.AXIS_X); var dy = event.getAxisValue(android.view.MotionEvent.AXIS_Y)
            for (i in 0 until event.historySize) {
                dx += event.getHistoricalAxisValue(android.view.MotionEvent.AXIS_X, i); dy += event.getHistoricalAxisValue(android.view.MotionEvent.AXIS_Y, i)
            }
            return letterbox.moved(dx, dy, cur.x, cur.y, s.w, s.h, p.left, p.top, p.w, p.h, escapeBox.value.width, escapeBox.value.height)
        }
        // the video surface, letterboxed to the stream's aspect
        AndroidView(
            factory = { context ->
                SurfaceView(context).apply {
                    captureView.set(this)
                    isFocusable = true
                    isFocusableInTouchMode = true
                    setOnCapturedPointerListener { _, event ->
                        if (capture.forwarding && escapes(event)) { capture.escape(); true }
                        else capture.forwarding && desktop.mouse(event)
                    }
                    setOnGenericMotionListener { view, event ->
                        if (capture.relative && capture.forwarding && event.isFromSource(android.view.InputDevice.SOURCE_MOUSE)) {
                            capture.refresh(); true
                        } else false
                    }
                    setOnFocusChangeListener { view, focused ->
                        if (focused && capture.forwarding && capture.relative) view.requestPointerCapture() else if (!focused) desktop.release()
                    }
                    post { capture.refresh() }
                    // Movement as it happens: batched, it waits for the next screen refresh. Given back
                    // with the view, or the rest of the app would keep it.
                    if (android.os.Build.VERSION.SDK_INT >= 30) addOnAttachStateChangeListener(object : android.view.View.OnAttachStateChangeListener {
                        override fun onViewAttachedToWindow(v: android.view.View) { v.post { if (v.isAttachedToWindow) v.requestUnbufferedDispatch(UNBUFFERED) } }
                        override fun onViewDetachedFromWindow(v: android.view.View) { v.requestUnbufferedDispatch(android.view.InputDevice.SOURCE_CLASS_NONE) }
                    })
                    holder.addCallback(object : SurfaceHolder.Callback {
                        override fun surfaceCreated(h: SurfaceHolder) { surface = h; surfaces++ }
                        override fun surfaceChanged(h: SurfaceHolder, f: Int, w: Int, hh: Int) {}
                        override fun surfaceDestroyed(h: SurfaceHolder) { surface = null; stopStream() }
                    })
                }
            },
            // letterboxed to the stream's aspect, then zoomed (placed in the layout phase: no recomposition per pinch frame)
            modifier = if (pic != null) Modifier.layout { m, c ->
                val z = zoom.scale
                val pl = m.measure(Constraints.fixed((pic.w * z).roundToInt(), (pic.h * z).roundToInt()))
                layout(c.maxWidth, c.maxHeight) { pl.place((pic.left * z + zoom.tx).roundToInt(), (pic.top * z + zoom.ty).roundToInt()) }
            } else Modifier.fillMaxSize(),
        )
        // the PC's pointer (desktop capture leaves it out; the host sends it separately)
        if (streaming != null && pic != null) HostCursor(pipe, pointer, cursorShape, streaming, pic, zoom, toolbar, box) { hardwarePointerInView }
        // touch input over the whole screen
        if (!inPip && streaming != null && pic != null) {
            // A mouse over the picture shows the host's pointer as this device's own (HostPointer), or
            // none while the host hides it; after a moment hidden (a game) the mouse is captured and
            // sends movements until the host shows its pointer again.
            // Only what changes the screen is read here: a moving pointer must not recompose the stream.
            val hostCur = remember(pipe) { pipe?.cursor ?: MutableStateFlow(Cursor(0, 0, false)) }.collectAsState()
            val hostVisible by remember(hostCur) { derivedStateOf { hostCur.value.visible } }
            val cursorKnown by remember(pipe) { pipe?.cursorKnown ?: MutableStateFlow(false) }.collectAsState()
            var cursorEverShown by remember(pipe) { mutableStateOf(false) }
            LaunchedEffect(hostVisible) { if (hostVisible) cursorEverShown = true }
            // A pointer on another of the host's screens is hidden here, but no game asked for the mouse.
            val elsewhere by remember(hostCur, streaming.w, streaming.h) {
                derivedStateOf { LetterboxEscape.offScreen(hostCur.value.x, hostCur.value.y, streaming.w, streaming.h) }
            }
            LaunchedEffect(hostVisible, cursorKnown, cursorEverShown, hardwarePointerInView, elsewhere) {
                if (hostVisible || !cursorKnown || !cursorEverShown || elsewhere) capture.setHostRelative(false)
                else if (hardwarePointerInView) {
                    delay(HostPointer.HIDDEN_MS)
                    // Not in the middle of a drag: capturing lets go of the held button. Windows
                    // can hide its pointer while something is dragged.
                    while (desktop.buttonsHeld) delay(50)
                    capture.setHostRelative(true)
                }
            }
            DisposableEffect(capture) { onDispose { capture.setHostRelative(false) } }
            val hostPointer = remember { HostPointer() }
            val deviceCursors = remember { settings.deviceCursors }
            val sxIcon = pic.w.toFloat() / streaming.w
            val iconStep by remember(sxIcon) { derivedStateOf { HostPointer.step(sxIcon * zoom.scale) } }
            val shapeNow = cursorShape
            val hoverIcon = when {
                !hardwarePointerInView || !cursorKnown -> androidx.compose.ui.input.pointer.PointerIcon.Default
                !hostVisible && (!cursorEverShown || elsewhere) -> androidx.compose.ui.input.pointer.PointerIcon.Default
                !hostVisible -> androidx.compose.ui.input.pointer.PointerIcon(
                    android.view.PointerIcon.getSystemIcon(ctx, android.view.PointerIcon.TYPE_NULL))
                // "This device's look": the system's own pointer of the same kind.
                shapeNow != null && deviceCursors && HostPointer.systemType(shapeNow.name) != null ->
                    androidx.compose.ui.input.pointer.PointerIcon(
                        android.view.PointerIcon.getSystemIcon(ctx, HostPointer.systemType(shapeNow.name)!!))
                shapeNow != null -> androidx.compose.ui.input.pointer.PointerIcon(hostPointer.icon(shapeNow, iconStep / 8f))
                else -> androidx.compose.ui.input.pointer.PointerIcon.Default
            }
            val touchpad = remember { TouchpadWatch() }
            val asPen = settings.stylusPen && (agent as? AgentState.Online)?.caps?.contains("pen") == true
            val stylus = remember(pic, asPen) { StylusWatch(StylusModel(asPen), send) { x, y ->
                (zoom.toStreamX(x) - pic.left) / pic.w to (zoom.toStreamY(y) - pic.top) / pic.h
            } }
            DisposableEffect(stylus) { onDispose { stylus.leave() } }
            Box(Modifier.fillMaxSize().pointerHoverIcon(hoverIcon).motionEventSpy { e ->
                touchpad.see(e)
                if (stylus.see(e)) {
                    val seen = stylus.seen
                    scope.launch { delay(StylusWatch.GONE_MS); if (stylus.seen == seen) stylus.leave() }
                }
            }.freeMouse(
                androidx.compose.ui.geometry.Rect(pic.left.toFloat(),pic.top.toFloat(),(pic.left+pic.w).toFloat(),(pic.top+pic.h).toFloat()),
                zoom,desktop,{capture.forwarding},{hardwarePointerInView=it;capture.pointerInPicture(it)},{capture.pictureClicked()},touchpad
            ).pointerInput(toolbar.trackpad, pic, pointer, streaming.w, streaming.h, stylus) {
                kotlinx.coroutines.coroutineScope {
                    val gestures = this
                    var hold: Job? = null
                    var view = false // this gesture zooms/pans the view instead of driving the PC
                    var span0 = 0f // finger distance when the second finger landed
                    val pinchStart = 40.dp.toPx()
                    val still = 1.dp.toPx()
                    fun emit(ms: List<Msg>) { ms.forEach(send); if (ms.any { it is Msg.MouseButton && it.down }) haptics.click() }
                    try {
                        awaitPointerEventScope {
                            while (true) {
                                val e = awaitPointerEvent()
                                if (e.changes.any { it.type == androidx.compose.ui.input.pointer.PointerType.Mouse } || touchpad.active) continue
                                if (e.touchesTaken() || stylus.near(e.changes.firstOrNull()?.uptimeMillis ?: 0L)) { view = false; hold?.cancel(); emit(trackpad.cancel() + direct.cancel()); continue }
                                hardwarePointerInView = false
                                val t = e.changes.firstOrNull()?.uptimeMillis ?: 0L
                                val down = e.changes.filter { it.pressed }
                                if (down.size < 2) span0 = 0f
                                if (down.size == 2 && !view) {
                                    val span = (down[0].position - down[1].position).getDistance()
                                    if (span0 == 0f) span0 = span
                                    // fingers spreading or pinching zoom; a zoomed direct-touch view pans with two fingers
                                    if (abs(span - span0) > pinchStart || (!toolbar.trackpad && zoom.isZoomed)) {
                                        view = true; hold?.cancel(); emit(trackpad.cancel() + direct.cancel())
                                    }
                                }
                                if (view) {
                                    if (down.size >= 2) {
                                        val (a, b) = down
                                        val prevSpan = (a.previousPosition - b.previousPosition).getDistance()
                                        val mid = (a.position + b.position) / 2f; val prevMid = (a.previousPosition + b.previousPosition) / 2f
                                        if (prevSpan > 0f) zoom.pinch((a.position - b.position).getDistance() / prevSpan, mid.x, mid.y)
                                        zoom.pan(mid.x - prevMid.x, mid.y - prevMid.y)
                                    }
                                    e.changes.forEach { it.consume() }
                                    if (down.isEmpty()) view = false
                                    continue
                                }
                                for (ch in e.changes) {
                                    val id = ch.id.value.toInt()
                                    val p = ch.position
                                    val fx = (zoom.toStreamX(p.x) - pic.left) / pic.w; val fy = (zoom.toStreamY(p.y) - pic.top) / pic.h
                                    when {
                                        ch.pressed && !ch.previousPressed -> {
                                            hold?.cancel()
                                            if (toolbar.trackpad) {
                                                emit(trackpad.down(id, p.x, p.y, t))
                                                hold = gestures.launch { delay(TrackpadModel.HOLD_MS); emit(trackpad.hold(id, t + TrackpadModel.HOLD_MS)) }
                                            } else {
                                                emit(direct.down(fx, fy, p.x, p.y, t))
                                                hold = gestures.launch { delay(DirectTouchModel.LONG_MS); emit(direct.longPress()) }
                                            }
                                        }
                                        ch.pressed && ch.positionChanged() -> {
                                            if ((p - ch.previousPosition).getDistance() > still) hold?.cancel()
                                            emit(if (toolbar.trackpad) pointer.map(trackpad.move(id, p.x, p.y, t), streaming.w, streaming.h, android.os.SystemClock.uptimeMillis()) else direct.move(fx, fy, p.x, p.y, p.y - ch.previousPosition.y, p.x - ch.previousPosition.x))
                                        }
                                        !ch.pressed && ch.previousPressed -> { hold?.cancel(); emit(if (toolbar.trackpad) trackpad.up(id, t) else direct.up(t)) }
                                    }
                                    ch.consume()
                                }
                            }
                        }
                    } finally { hold?.cancel(); desktop.releaseMouse(); hardwarePointerInView = false; emit(trackpad.cancel() + direct.cancel()) }
                }
            })
        }
        // Under the open bar, and under its menus.
        if (!inPip && zoom.isZoomed) ZoomChip(zoom.scale, Modifier.align(Alignment.TopCenter).padding(top = if (toolbar.showPerf || toolbar.resizeNotice) 60.dp else 12.dp), zoom::reset)
        // The bar sits over the video: dark in every theme, with the chosen accent (as on the desktop).
        if (!inPip) com.pcremote.ui.theme.MidnightTheme(dark = true, accent = LocalMidnight.current.accentChoice,
            customAccent = LocalMidnight.current.customAccent) {
            StreamOverlay(toolbar, actions) { capture.setUiOpen(it) }
        }
        // Files on this computer, over the stream (owner, 2026-12-15). A friend's guest stream has none.
        toolbar.filesOffered = !com.pcremote.guest.GuestSessions.isGuest(pcId) && "fsbrowse" in caps
        if (!toolbar.filesOffered) toolbar.filesOpen = false
        if (!inPip && toolbar.filesOpen) com.pcremote.modes.StreamFilesSheet(pcId, "fsedit" in caps) { toolbar.filesOpen = false }
        // On the lock or sign-in screen: one tap and a fingerprint types the PIN
        val locked by session.conn.locked.collectAsState()
        val unlock = com.pcremote.modes.rememberUnlocker(pcId, session::send, session.conn.incoming)
        val canUnlock = (agent as? com.pcremote.agent.AgentState.Online)?.caps?.contains("unlock") == true
        androidx.compose.animation.AnimatedVisibility(!inPip && locked && canUnlock && streaming != null && !toolbar.keyboardOpen, Modifier.align(Alignment.BottomCenter).padding(bottom = 28.dp)) {
            com.pcremote.ui.components.PrimaryButton(androidx.compose.ui.res.stringResource(R.string.pcr_unlock_fp), unlock,
                icon = R.drawable.lucide_fingerprint)
        }
        if (!inPip) com.pcremote.modes.NearbyAskBanner(session.conn, Modifier.align(Alignment.TopCenter).padding(top = 56.dp, start = 12.dp, end = 12.dp))
        if (!inPip && toolbar.keyboardOpen && streaming != null) {
            KeyInput(send, toolbar.bar, toolbar.imeAsk, desktop)
        }
        val failure = (ui as? StreamUi.Failed) ?: lost
        LaunchedEffect(failure != null, front) { if (front) onFailure(failure != null) }
        failure?.let { f ->
            if (!front) { LaunchedEffect(f) { onBack() }; return@let }
            com.pcremote.ui.theme.MidnightTheme(dark = true, accent = LocalMidnight.current.accentChoice, customAccent = LocalMidnight.current.customAccent) { Failure(f, retry = {
                attempt++
                if (agent !is AgentState.Online) {
                    rideOver = false; wasOnline = false
                    scope.launch { session.conn.hello(session.pc.token, android.os.Build.MODEL) }
                }
            }, back = onBack) }
        }
    }
}

@OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)
@Composable
internal fun Failure(f: StreamUi.Failed, retry: () -> Unit, back: () -> Unit) {
    val c = LocalMidnight.current
    val msg = when (f.code) {
        "no_encoder" -> R.string.pcr_s2_err_no_encoder
        "capture_failed" -> R.string.pcr_s2_err_capture
        "busy" -> R.string.pcr_s2_err_busy
        "connection_limit" -> R.string.secpar_connection_limit
        "no_decoder" -> R.string.pcr_s2_err_no_decoder
        "unreachable" -> R.string.pcr_conn_unreachable
        "removed" -> R.string.pcr_conn_revoked
        "cert" -> R.string.pcr_cert_mismatch
        else -> R.string.pcr_s2_err_timeout
    }
    val clipboard = androidx.compose.ui.platform.LocalClipboardManager.current
    val title = stringResource(R.string.pcr_s2_err_title)
    val text = stringResource(msg)
    Box(Modifier.fillMaxSize().background(c.bg.copy(alpha = 0.96f)), contentAlignment = Alignment.Center) {
        Column(Modifier.widthIn(max = 420.dp).padding(16.dp), horizontalAlignment = Alignment.CenterHorizontally) {
            Text(title, color = c.text, style = MaterialTheme.typography.titleLarge)
            Spacer(Modifier.height(8.dp))
            Text(text, color = c.textDim, style = MaterialTheme.typography.bodyMedium, textAlign = androidx.compose.ui.text.style.TextAlign.Center)
            Spacer(Modifier.height(16.dp))
            androidx.compose.foundation.layout.FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally),
                verticalArrangement = Arrangement.spacedBy(0.dp)) {
                com.pcremote.ui.components.CopyButton(stringResource(R.string.pcr_copy_error), { "$title: $text (${f.code})" })
                GhostButton(stringResource(R.string.pcr_s2_back), onClick = back, compact = true)
                PrimaryButton(stringResource(R.string.pcr_s2_retry), onClick = retry)
            }
        }
    }
}

/** The computer's pointer over the picture. On its own, so a moving pointer redraws only this. */
@Composable
private fun HostCursor(pipe: PrsPipeline?, pointer: LocalPointer, shape: HostPointer.Shape?, streaming: StreamUi.Streaming, pic: Pic,
    zoom: ZoomPan, toolbar: ToolbarState, box: IntSize, mouseHere: () -> Boolean) {
    val cur by remember(pipe) { pipe?.cursor ?: MutableStateFlow(Cursor(0, 0, false)) }.collectAsState()
    val sx = pic.w.toFloat() / streaming.w; val sy = pic.h.toFloat() / streaming.h
    // trackpad moves draw the pointer here at once; the PC's report takes over once the finger rests
    val latest by rememberUpdatedState(cur)
    LaunchedEffect(cur) { pointer.host(cur, android.os.SystemClock.uptimeMillis()) }
    val local = pointer.shown
    LaunchedEffect(local) { if (local != null) { delay(LocalPointer.SETTLE_MS + 50); pointer.host(latest, android.os.SystemClock.uptimeMillis()) } }
    val at = local ?: cur
    // zoomed trackpad: the view follows the pointer
    LaunchedEffect(at, toolbar.trackpad) {
        if (toolbar.trackpad && zoom.isZoomed && at.visible)
            zoom.follow(pic.left + at.x * sx, pic.top + at.y * sy, minOf(box.width, box.height) * 0.12f)
    }
    Canvas(Modifier.fillMaxSize()) {
        val cur = at
        if (!cur.visible || mouseHere()) return@Canvas
        withTransform({ translate(zoom.tx, zoom.ty); scale(zoom.scale, zoom.scale, Offset.Zero) }) {
        if (shape != null) {
            val img = shape.image
            drawImage(img, dstOffset = IntOffset((pic.left + (cur.x - shape.hx) * sx).toInt(), (pic.top + (cur.y - shape.hy) * sy).toInt()),
                dstSize = IntSize(maxOf(1, (img.width * sx).toInt()), maxOf(1, (img.height * sy).toInt())))
        } else {
            drawCircle(Color.White, 6.dp.toPx() / zoom.scale, Offset(pic.left + cur.x * sx, pic.top + cur.y * sy))
        }
        }
    }
}

/**
 * What to say when the control connection is why nothing streams, or null while it may still come by
 * itself: a first connection that failed isn't tried again, a lost one is for as long as the page is open.
 */
internal fun connectionFailure(agent: AgentState, wasOnline: Boolean, rideOver: Boolean): String? = when ((agent as? AgentState.Failed)?.reason) {
    null -> "unreachable".takeIf { rideOver && agent is AgentState.Connecting }
    com.pcremote.agent.FailReason.UNREACHABLE -> "unreachable".takeIf { rideOver || !wasOnline }
    com.pcremote.agent.FailReason.DISCONNECTED -> null // the page is closing
    com.pcremote.agent.FailReason.REVOKED, com.pcremote.agent.FailReason.UNAUTHORIZED -> "removed"
    com.pcremote.agent.FailReason.CERT_MISMATCH -> "cert"
    else -> "unreachable"
}

private data class Pic(val left: Int, val top: Int, val w: Int, val h: Int)

private fun fit(box: IntSize, w: Int, h: Int): Pic? {
    if (box.width == 0 || box.height == 0 || w == 0 || h == 0) return null
    val s = minOf(box.width.toFloat() / w, box.height.toFloat() / h)
    val pw = (w * s).toInt(); val ph = (h * s).toInt()
    return Pic((box.width - pw) / 2, (box.height - ph) / 2, pw, ph)
}

/**
 * The stream request, straight from Settings: the saved Resolution (default 1280 x 720; 0 x 0 is the
 * host's own size), Frame rate (default 60) and Bitrate (default Automatic). The menu shows the
 * same size. Mobile data keeps its silent cap.
 */
private fun request(ctx: Context, settings: SettingsModel): StreamRequest {
    val (rw, rh) = settings.resolution
    val cm = ctx.getSystemService(android.net.ConnectivityManager::class.java)
    val cellular = cm?.getNetworkCapabilities(cm.activeNetwork)?.hasTransport(android.net.NetworkCapabilities.TRANSPORT_CELLULAR) == true
    return StreamRequest(rw, rh, settings.frameRate, SettingsModel.requestKbps(settings.bitrateMbps, cellular, rw, rh, settings.frameRate), settings.playHostAudio, fullColour = settings.fullColour, smooth = settings.smooth)
}

@Composable
internal fun Immersive() {
    val activity = LocalContext.current as? Activity ?: return
    DisposableEffect(activity) {
        val prev = activity.requestedOrientation
        (activity as? com.pcremote.MainActivity)?.setStreamWindowActive(true)
        // In a DeX or desktop window the window is shaped with the mouse; a fixed landscape would
        // letterbox it or resize it under the pointer, so only a full-screen phone turns sideways.
        if (!com.pcremote.ui.components.DesktopWindow.isFreeWindow(activity)) activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
        val ctl = WindowCompat.getInsetsController(activity.window, activity.window.decorView)
        ctl.systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        ctl.hide(WindowInsetsCompat.Type.systemBars())
        onDispose {
            ctl.show(WindowInsetsCompat.Type.systemBars())
            activity.requestedOrientation = prev
            (activity as? com.pcremote.MainActivity)?.setStreamWindowActive(false)
        }
    }
}

@Composable
private fun ZoomChip(scale: Float, modifier: Modifier, reset: () -> Unit) {
    val c = LocalMidnight.current
    Row(
        modifier.clip(MidnightShapes.control).background(c.surface.copy(alpha = 0.86f)).clickable(onClick = reset)
            .padding(start = 14.dp, end = 10.dp, top = 6.dp, bottom = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text("%.1f×".format(scale), color = c.text, style = MaterialTheme.typography.labelLarge)
        Spacer(Modifier.width(6.dp))
        Icon(painterResource(R.drawable.lucide_x), stringResource(R.string.pcr_zoom_reset), tint = c.textDim, modifier = Modifier.size(16.dp))
    }
}

/** The display last picked for this PC (empty = the one set on the PC). */
private fun savedDisplay(ctx: Context, pcId: String) =
    ctx.getSharedPreferences("pcr_stream2", Context.MODE_PRIVATE).getString("display_$pcId", "").orEmpty()
private fun saveDisplay(ctx: Context, pcId: String, id: String) =
    ctx.getSharedPreferences("pcr_stream2", Context.MODE_PRIVATE).edit().putString("display_$pcId", id).apply()

/** Touch and mouse, a captured mouse, a captured touchpad, controller sticks. */
private const val UNBUFFERED = android.view.InputDevice.SOURCE_CLASS_POINTER or android.view.InputDevice.SOURCE_CLASS_TRACKBALL or
    android.view.InputDevice.SOURCE_CLASS_POSITION or android.view.InputDevice.SOURCE_CLASS_JOYSTICK

/** How long a running stream waits for its control connection to come back. */
private const val RIDE_OUT_MS = 20_000L
private const val BACK_AGAIN_MS = 3_000L

/** Asks for a camera on the host, in the size chosen in Settings when the host has it. */
private fun camStart(agent: Any?, settings: com.pcremote.settings.SettingsModel) = Msg.DevStart("cam",
    if (settings.camHeight == 1080 && (agent as? com.pcremote.agent.AgentState.Online)?.caps?.contains("cam1080") == true) 1080 else null)
