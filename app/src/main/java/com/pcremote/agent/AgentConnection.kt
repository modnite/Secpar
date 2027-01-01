package com.pcremote.agent

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.selects.select
import kotlinx.coroutines.withTimeoutOrNull
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString
import okio.ByteString.Companion.toByteString
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger

/** [DISCONNECTED]: the computer's owner ended this device's session on purpose; no reconnecting by itself. */
enum class FailReason { UNREACHABLE, UNAUTHORIZED, REVOKED, BAD_OTP, PIN_TIMEOUT, CERT_MISMATCH, DISCONNECTED, DENIED, NO_ANSWER }

sealed interface AgentState {
    data object Connecting : AgentState
    data class Online(val pc: PcInfo, val caps: Set<String>) : AgentState
    data class Failed(val reason: FailReason) : AgentState
    data object Closed : AgentState
}

/** Minimal socket seam so the connection logic is testable without a network. */
interface Ws {
    fun send(text: String): Boolean
    fun send(bytes: ByteArray): Boolean
    fun close()
    /** Bytes queued but not yet written to the network. */
    fun queueSize(): Long = 0
}

interface WsListener {
    fun onOpen()
    fun onText(s: String)
    fun onBinary(b: ByteArray) {}
    fun onFailure(t: Throwable, certMismatch: Boolean)
    fun onClosed()
}

fun interface WsFactory {
    fun open(host: String, port: Int, fingerprint: String, listener: WsListener): Ws
}

/** `wss://host:port/v1`, with IPv6 literals bracketed. */
fun wsUrl(host: String, port: Int): String {
    val h = host.trim('[', ']')
    return if (':' in h) "wss://[$h]:$port/v1" else "wss://$h:$port/v1"
}

/** Real WSS sockets with the certificate pinned to the pairing fingerprint. */
/**
 * Sockets with Nagle off. Input is a stream of tiny frames; with Nagle on, each waits for the host's
 * (delayed, up to 200 ms) ACK of the previous one, so the pointer moves in bursts.
 */
object NoDelaySockets : javax.net.SocketFactory() {
    private val d = javax.net.SocketFactory.getDefault()
    private fun nd(s: java.net.Socket) = s.apply { tcpNoDelay = true }
    override fun createSocket() = nd(d.createSocket())
    override fun createSocket(h: String, p: Int) = nd(d.createSocket(h, p))
    override fun createSocket(h: String, p: Int, la: java.net.InetAddress, lp: Int) = nd(d.createSocket(h, p, la, lp))
    override fun createSocket(h: java.net.InetAddress, p: Int) = nd(d.createSocket(h, p))
    override fun createSocket(h: java.net.InetAddress, p: Int, la: java.net.InetAddress, lp: Int) = nd(d.createSocket(h, p, la, lp))
}

object OkHttpWs : WsFactory {
    private val base = OkHttpClient.Builder().socketFactory(NoDelaySockets).build()

    override fun open(host: String, port: Int, fingerprint: String, listener: WsListener): Ws = openUrl(wsUrl(host, port), fingerprint, listener)

    /** Any address of the computer with this certificate. */
    fun openUrl(url: String, fingerprint: String, listener: WsListener): Ws {
        val tm = PinnedTrust.trustManager(fingerprint)
        val client = base.newBuilder()
            .sslSocketFactory(PinnedTrust.sslSocketFactory(tm), tm)
            .hostnameVerifier { _, _ -> true } // identity is the pinned certificate, not the name
            .connectTimeout(2, TimeUnit.SECONDS)
            .readTimeout(0, TimeUnit.MILLISECONDS)
            .build()
        val ws = client.newWebSocket(Request.Builder().url(url).build(), object : WebSocketListener() {
            override fun onOpen(webSocket: WebSocket, response: Response) = listener.onOpen()
            override fun onMessage(webSocket: WebSocket, text: String) = listener.onText(text)
            override fun onMessage(webSocket: WebSocket, bytes: ByteString) = listener.onBinary(bytes.toByteArray())
            override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { webSocket.close(code, null) } // echo the close
            override fun onClosed(webSocket: WebSocket, code: Int, reason: String) = listener.onClosed()
            override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) =
                listener.onFailure(t, PinnedTrust.isPinMismatch(t))
        })
        return object : Ws {
            override fun send(text: String) = ws.send(text)
            override fun send(bytes: ByteArray) = ws.send(bytes.toByteString())
            override fun close() { ws.close(1000, null) }
            override fun queueSize() = ws.queueSize()
        }
    }
}

/**
 * One logical connection to a PC Remote Host. Tries [hosts] in order, authenticates with
 * `hello` or `pair`, pings while online, and reconnects with backoff after a drop until [close].
 */
/** The `pad.kind` message for the chosen controller kind, when the host can create it. */
internal fun padKindFor(kind: String, caps: Set<String>): Msg.PadKind? =
    if (kind != "x360" && "pad.$kind" in caps) Msg.PadKind(kind) else null

class AgentConnection(
    private val hosts: List<String>,
    private val port: Int,
    private val fingerprint: String,
    private val scope: CoroutineScope,
    private val factory: WsFactory = OkHttpWs,
    private val continueAfterPinMismatch: Boolean = false,
    /** This person's own computer, not a friend's. */
    private val own: Boolean = true,
    /** Further ways that start together with the first host (see [farHosts]), asked for at every try. */
    private val far: () -> List<String> = { emptyList() },
) {
    private val _state = MutableStateFlow<AgentState>(AgentState.Closed)
    val state: StateFlow<AgentState> = _state
    private val _incoming = MutableSharedFlow<Msg>(extraBufferCapacity = 64)
    val incoming: SharedFlow<Msg> = _incoming
    private val _remote = MutableStateFlow<Msg.Remote?>(null)
    val remote: StateFlow<Msg.Remote?> = _remote
    private val _locked = MutableStateFlow(false)
    /** The PC shows its lock or sign-in screen (from `welcome` and `lock`). */
    val locked: StateFlow<Boolean> = _locked
    private val _binary = MutableSharedFlow<ByteArray>(extraBufferCapacity = 8)
    val binary: SharedFlow<ByteArray> = _binary

    /**
     * If set, every binary frame goes here synchronously on the socket thread (no drops);
     * file transfers use this. Otherwise frames go to [binary], which may drop under load.
     */
    @Volatile var binaryListener: ((ByteArray) -> Unit)? = null

    @Volatile private var ws: Ws? = null
    /** The host from [hosts] that the current connection reached. */
    @Volatile var connectedHost: String? = null
        private set
    /** Ids of connection attempts and of the live session; one counter so none is ever reused. */
    private val ids = AtomicInteger()
    @Volatile private var session = 0
    private fun nextSession() { session = ids.incrementAndGet() }
    @Volatile private var closed = false
    @Volatile private var handshake: CompletableDeferred<Msg>? = null
    @Volatile private var rxSincePing = true
    @Volatile private var rxSinceCheck = true
    private var checkJob: Job? = null
    /** Ends the wait before the next try to reconnect. */
    private val again = kotlinx.coroutines.channels.Channel<Unit>(kotlinx.coroutines.channels.Channel.CONFLATED)
    /** A friend's connection: the grant works once, so it can't say hello again. */
    @Volatile private var guestMode = false
    /** What the friend's computer wants to hear when this comes back to the stream it kept. Null: it keeps none. */
    @Volatile private var guestBack: String? = null
    /** Coming back to a friend's computer: tries that fail aren't the end yet. */
    @Volatile private var returning = false
    /**
     * Set when the host ended a running session on purpose (`disconnected` or `revoked`): the
     * drop that follows must not reconnect by itself, or the phone pops straight back onto the
     * host's "Connected to this computer" list (owner's report, 2026-12-14). Only a new [hello]
     * (the person opening the computer again, or Retry) clears it.
     */
    @Volatile private var endedByHost: String? = null
    /** The paired computer's id, so an ending by its owner outlives this connection (see [endedByHost]). */
    @Volatile var endKey: String? = null
    @Volatile private var lastOnline: AgentState.Online? = null
    /** The code of the last `error` frame that refused a handshake. */
    @Volatile var lastError: String? = null
        private set
    @Volatile var lastErrorMsg: String = ""
        private set
    private var token: String? = null
    private var device = ""
    private var pingJob: Job? = null
    private var reconnectJob: Job? = null

    private enum class Open { OK, REFUSED, MISMATCH }

    private class Try(val id: Int, val host: String, val ws: Ws, val result: Deferred<Open>)

    /**
     * Tries [hosts] in order, but never waits more than [STAGGER_MS] on a silent one before starting
     * the next, so a dead address costs a fraction of a second instead of its whole timeout. The
     * first to open wins. What is remembered of the computer starts at once beside them. The relay
     * only starts once all of them have answered, or after a second.
     */
    private suspend fun connectAny(): Ws? = coroutineScope {
        val tries = ArrayList<Try>()
        val waiting = ArrayList<Try>()
        fun abandon(except: Try?) = tries.forEach { if (it !== except) { it.result.cancel(); it.ws.close() } }
        fun failed(reason: FailReason): Ws? { nextSession(); abandon(null); if (!returning) _state.value = AgentState.Failed(reason); return null }
        fun win(t: Try): Ws { abandon(t); session = t.id; ws = t.ws; connectedHost = if (isFar(t.host)) RELAY_HOST else t.host
            if (fingerprint.isNotBlank() && (t.host == RELAY_HOST || isFar(t.host))) Met.came(fingerprint, t.host == RELAY_HOST)
            return t.ws
        }

        /** Waits up to [limit] ms for a connection to open. Null: none did (all answered, or time ran out). */
        suspend fun settle(limit: Long, enough: () -> Boolean = { waiting.isEmpty() }): Try? {
            var won: Try? = null
            var certMismatch = false
            withTimeoutOrNull(limit) {
                while (!enough()) {
                    for (t in waiting.toList()) {
                        if (!t.result.isCompleted) continue
                        waiting.remove(t)
                        when (t.result.await()) {
                            Open.OK -> { won = t; return@withTimeoutOrNull }
                            // No authentication is sent before pinned TLS opens. An overlapping LAN
                            // address may belong to another machine; try the next pinned route safely.
                            // The address it had before is another computer's now.
                            Open.MISMATCH -> if (isFar(t.host)) t.ws.close() else { t.ws.close(); certMismatch = true; if (!continueAfterPinMismatch) return@withTimeoutOrNull }
                            Open.REFUSED -> t.ws.close()
                        }
                    }
                    if (won != null || (certMismatch && !continueAfterPinMismatch)) return@withTimeoutOrNull
                    if (enough()) return@withTimeoutOrNull
                    select<Unit> { waiting.forEach { t -> t.result.onAwait { } } }
                }
            }
            if (certMismatch && !continueAfterPinMismatch && won == null) mismatched = true
            return won
        }

        fun start(h: String): Try {
            val id = ids.incrementAndGet()
            val opened = CompletableDeferred<Open>()
            val socket = factory.open(h, port, fingerprint, listenerFor(id, opened))
            val limit = when { h == RELAY_HOST -> 8_000L; isFar(h) -> 5_000L; else -> 2_000L }
            val t = Try(id, h, socket, async {
                withTimeoutOrNull(limit) { opened.await() } ?: run {
                    opened.complete(Open.REFUSED) // a late onOpen for this attempt is ignored
                    Open.REFUSED
                }
            })
            tries += t
            waiting += t
            return t
        }

        /** Every address on this network has answered. */
        fun near() = waiting.none { !isFar(it.host) }

        mismatched = false
        val begun = System.nanoTime()
        far().forEach(::start)
        for (h in hosts) {
            if (closed) { abandon(null); return@coroutineScope null }
            if (h == RELAY_HOST && waiting.isNotEmpty()) {
                // It was the last to work: only this network gets a moment first.
                val last = Met.get(fingerprint).far
                val left = (if (last) LAN_MS else FAR_MS) - (System.nanoTime() - begun) / 1_000_000
                if (left > 0) settle(left) { if (last) near() else waiting.isEmpty() }?.let { return@coroutineScope win(it) }
            }
            if (mismatched) return@coroutineScope failed(FailReason.CERT_MISMATCH)
            start(h)
            (if (h == hosts.last()) settle(Long.MAX_VALUE) else settle(STAGGER_MS, ::near))?.let { return@coroutineScope win(it) }
            if (mismatched) return@coroutineScope failed(FailReason.CERT_MISMATCH)
        }
        // the relay is last, so settle() above already waited for the direct ones when it came up
        settle(Long.MAX_VALUE)?.let { return@coroutineScope win(it) }
        if (mismatched) return@coroutineScope failed(FailReason.CERT_MISMATCH)
        failed(FailReason.UNREACHABLE) // late callbacks from the abandoned attempts must not revive this connection
    }
    @Volatile private var mismatched = false

    private fun listenerFor(id: Int, opened: CompletableDeferred<Open>) = object : WsListener {
        override fun onOpen() { opened.complete(Open.OK) }

        override fun onText(s: String) {
            if (id != session) return
            rxSincePing = true; rxSinceCheck = true
            val m = Wire.decode(s) ?: return
            if (m is Msg.Remote) _remote.value = m
            if (m is Msg.Ways || m is Msg.IntroRoom) { Met.heard(fingerprint, m); return }
            if (m is Msg.Lock) _locked.value = m.locked
            if (m is Msg.Error && handshake == null && m.code in HOST_ENDED) endedByHost = m.code
            if (m is Msg.Error && handshake == null && m.code == "guest_ended") guestBack = null
            // A probe's answer: the round trip for the ping bars.
            if (m is Msg.Pong) probeAt.getAndSet(0L).takeIf { it != 0L }?.let { at ->
                _rtt.value = (_rtt.value + ((System.nanoTime() - at) / 1_000_000L).toInt().coerceAtLeast(1)).takeLast(com.pcremote.ui.components.PING_HISTORY)
            }
            val hs = handshake
            if (hs != null && !hs.isCompleted) hs.complete(m) else _incoming.tryEmit(m)
        }

        override fun onBinary(b: ByteArray) {
            if (id != session) return
            rxSincePing = true; rxSinceCheck = true
            binaryListener?.invoke(b) ?: _binary.tryEmit(b)
        }

        override fun onFailure(t: Throwable, certMismatch: Boolean) {
            if (opened.complete(if (certMismatch) Open.MISMATCH else Open.REFUSED)) return
            dropped(id)
        }

        override fun onClosed() {
            if (!opened.complete(Open.REFUSED)) dropped(id)
        }
    }

    @Synchronized
    private fun dropped(id: Int) {
        if (id != session || closed) return
        pingJob?.cancel()
        ws = null
        if (guestMode) {
            val back = guestBack
            // The relay answered and the computer isn't there yet: the next try doesn't wait for an answer.
            if (returning) { handshake?.complete(Msg.Ok()); return }
            if (back == null || _state.value !is AgentState.Online) { _state.value = AgentState.Closed; return }
            _state.value = AgentState.Connecting
            guestReturn(back)
            return
        }
        endedByHost?.let { code ->
            reconnectJob?.cancel()
            if (code == "disconnected") endKey?.let { key -> lastOnline?.let { hostEnded[key] = it } }
            _state.value = AgentState.Failed(if (code == "revoked") FailReason.REVOKED else FailReason.DISCONNECTED)
            return
        }
        val wasOnline = _state.value is AgentState.Online
        _state.value = AgentState.Connecting
        if (wasOnline && token != null) startReconnect()
    }

    /** Back to the stream a friend's computer keeps for ten seconds after the connection dropped. */
    private fun guestReturn(back: String) {
        returning = true
        reconnectJob = scope.launch {
            val done = withTimeoutOrNull(GUEST_RETURN_MS) {
                while (isActive && !closed) {
                    val s = connectAny()
                    if (s != null) when (val r = exchange(s, Msg.Guest("", device.takeIf { it.isNotBlank() }, keep = true, back = back))) {
                        is Msg.Welcome -> { returning = false; _locked.value = r.locked; online(r.pc, r.caps.toSet()); return@withTimeoutOrNull true }
                        is Msg.Error -> return@withTimeoutOrNull false
                        else -> { nextSession(); s.close(); ws = null }
                    }
                    withTimeoutOrNull(BACKOFF_MS.first()) { again.receive() }
                }
                false
            }
            returning = false
            if (done != true && !closed) { nextSession(); ws?.close(); ws = null; _state.value = AgentState.Closed }
        }
    }

    @Synchronized
    private fun startReconnect() {
        if (reconnectJob?.isActive == true) return
        reconnectJob = scope.launch {
            for (d in BACKOFF_MS) {
                withTimeoutOrNull(d) { again.receive() }
                if (closed || endedByHost != null) return@launch
                doHello()
                when (val s = _state.value) {
                    is AgentState.Online -> return@launch
                    is AgentState.Failed -> if (s.reason != FailReason.UNREACHABLE) return@launch
                    else -> {}
                }
            }
            while (!closed && isActive && endedByHost == null) { // keep trying every 10 s
                withTimeoutOrNull(BACKOFF_MS.last()) { again.receive() }
                if (endedByHost != null) return@launch
                doHello()
                if (_state.value !is AgentState.Failed || (_state.value as AgentState.Failed).reason != FailReason.UNREACHABLE) return@launch
            }
        }
    }

    private suspend fun exchange(s: Ws, m: Msg): Msg? {
        val hs = CompletableDeferred<Msg>()
        handshake = hs
        s.send(Wire.encode(m))
        return withTimeoutOrNull(HANDSHAKE_TIMEOUT_MS) { hs.await() }.also { handshake = null }
    }

    private fun fail(code: String?, s: Ws, msg: String = "") {
        lastError = code; lastErrorMsg = msg
        nextSession() // the close echo from this socket arrives later and must be ignored
        s.close()
        ws = null
        _state.value = AgentState.Failed(
            when (code) {
                "revoked" -> FailReason.REVOKED
                "bad_otp" -> FailReason.BAD_OTP
                "pin_timeout" -> FailReason.PIN_TIMEOUT
                "denied", "not_nearby" -> FailReason.DENIED
                "no_answer" -> FailReason.NO_ANSWER
                null -> FailReason.UNREACHABLE
                else -> FailReason.UNAUTHORIZED
            }
        )
    }

    private suspend fun doHello() {
        _state.value = AgentState.Connecting
        val s = connectAny() ?: return
        when (val r = exchange(s, Msg.Hello(1, token!!, device))) {
            is Msg.Welcome -> { _locked.value = r.locked; online(r.pc, r.caps.toSet()) }
            is Msg.Error -> fail(r.code, s)
            else -> fail(null, s)
        }
    }

    @Synchronized
    private fun online(pc: PcInfo, caps: Set<String>) {
        _state.value = AgentState.Online(pc, caps).also { lastOnline = it }
        Met.greet(fingerprint, pc.id, own, caps).forEach { ws?.send(Wire.encode(it)) }
        padKindFor(com.pcremote.settings.PadKinds.current, caps)?.let { ws?.send(Wire.encode(it)) }
        pingJob?.cancel()
        val id = session
        pingJob = scope.launch {
            var missed = 0
            while (isActive && id == session) {
                delay(PING_MS)
                missed = if (rxSincePing) 0 else missed + 1
                rxSincePing = false
                if (missed >= 3) { ws?.close(); dropped(id); return@launch }
                ws?.send(Wire.encode(Msg.Ping))
            }
        }
    }

    /**
     * The network changed or the stream went silent. A dead connection is noticed within [CHECK_MS]
     * instead of over half a minute, and one that is down tries again now. A friend's computer that
     * keeps no stream is left alone: the grant works once.
     */
    @Synchronized
    fun check() {
        if (closed || guestMode && guestBack == null) return
        if (_state.value !is AgentState.Online) { again.trySend(Unit); return }
        if (checkJob?.isActive == true) return
        val id = session
        rxSinceCheck = false
        ws?.send(Wire.encode(Msg.Ping))
        checkJob = scope.launch {
            delay(CHECK_MS)
            if (!rxSinceCheck && id == session) { ws?.close(); dropped(id) }
        }
    }

    /** Connects with a stored device token. Watch [state] for the result. */
    suspend fun hello(token: String, device: String) {
        closed = false
        endedByHost = null
        endKey?.let { hostEnded.remove(it) } // the person opened it again
        reconnectJob?.cancel()
        this.token = token
        this.device = device
        doHello()
    }

    /**
     * Joins a friend's computer with a one-time [grant]: the first frame is `guest`, the host answers
     * `welcome` or `error`. Watch [state] for the result and read [lastError] when it fails.
     * [device] is this phone's name, shown beside the friend's name on the host.
     */
    suspend fun guest(grant: String, device: String = android.os.Build.MODEL ?: "") {
        closed = false
        guestMode = true
        lastError = null
        _state.value = AgentState.Connecting
        val s = connectAny() ?: return
        this.device = device
        // Without a grant the account service is down: what the computer gave this device before counts.
        val pass = if (grant.isEmpty()) Met.get(fingerprint).pass.takeIf { it.isNotEmpty() } else null
        var r = exchange(s, Msg.Guest(grant, device.takeIf { it.isNotBlank() }, keep = true, pass = pass))
        if (r is Msg.NearbyWaiting) r = answer(NEARBY_WAIT_MS) // the owner is being asked there
        when (r) {
            is Msg.Welcome -> { guestBack = r.back?.takeIf { it.isNotEmpty() && it.length <= 100 }; _locked.value = r.locked; online(r.pc, r.caps.toSet()) }
            is Msg.Error -> fail(r.code, s, r.msg)
            else -> fail(null, s)
        }
    }

    /** First-time pairing with the account's one-time token; returns the long-lived device token. */
    suspend fun pair(otp: String, device: String, pin: String): Result<String> {
        closed = false
        this.device = device
        _state.value = AgentState.Connecting
        val s = connectAny() ?: return Result.failure(IllegalStateException((_state.value as? AgentState.Failed)?.reason?.name))
        return when (val r = exchange(s, Msg.Pair(otp, device, pin))) {
            is Msg.Paired -> { token = r.token; online(r.pc, emptySet()); Result.success(r.token) }
            is Msg.Error -> { fail(r.code, s); Result.failure(IllegalStateException(r.code)) }
            else -> { fail(null, s); Result.failure(IllegalStateException("timeout")) }
        }
    }

    /**
     * Asks a computer on the same network to trust this device. The first device after setup is
     * trusted at once; later ones wait while a trusted device or the computer's owner answers.
     */
    suspend fun nearby(device: String, wait: Long = NEARBY_WAIT_MS): Result<String> {
        closed = false
        this.device = device
        _state.value = AgentState.Connecting
        val s = connectAny() ?: return Result.failure(IllegalStateException((_state.value as? AgentState.Failed)?.reason?.name))
        var r = exchange(s, Msg.Nearby(device))
        if (r is Msg.NearbyWaiting) r = answer(wait)
        return when (r) {
            is Msg.Paired -> { token = r.token; online(r.pc, emptySet()); Result.success(r.token) }
            is Msg.Error -> { fail(r.code, s); Result.failure(IllegalStateException(r.code)) }
            else -> { fail("no_answer", s); Result.failure(IllegalStateException("no_answer")) }
        }
    }

    private suspend fun answer(ms: Long): Msg? {
        val hs = CompletableDeferred<Msg>()
        handshake = hs
        return withTimeoutOrNull(ms) { hs.await() }.also { handshake = null }
    }

    fun send(m: Msg): Boolean = ws?.send(Wire.encode(m)) ?: false

    private val probeAt = java.util.concurrent.atomic.AtomicLong(0L)
    private val _rtt = kotlinx.coroutines.flow.MutableStateFlow<List<Int>>(emptyList())
    /** The last round trips of [probe], oldest first, for the Computers page's ping bars (as on the desktop). */
    val rtt: kotlinx.coroutines.flow.StateFlow<List<Int>> = _rtt

    /** Sends a ping and times its pong. One at a time; a probe with no answer is dropped by the next. */
    fun probe() {
        if (_state.value !is AgentState.Online) return
        probeAt.set(System.nanoTime())
        if (ws?.send(Wire.encode(Msg.Ping)) != true) probeAt.set(0L)
    }

    /** Sends only while authenticated; reads the live state, so it's safe to capture in long-lived callbacks. */
    fun sendIfOnline(m: Msg): Boolean = _state.value is AgentState.Online && send(m)

    fun backlog(): Long = ws?.queueSize() ?: 0
    fun sendBinary(b: ByteArray): Boolean = ws?.send(b) ?: false

    @Synchronized
    fun close() {
        closed = true
        reconnectJob?.cancel()
        pingJob?.cancel()
        val s = ws
        ws = null
        nextSession()
        _state.value = AgentState.Closed
        s?.close()
    }

    companion object {
        /** A connection to a paired PC: its LAN/public hosts, then the rendezvous relay. */
        fun forPc(pc: PairedPc, scope: CoroutineScope) = AgentConnection(pc.allHosts, pc.port, pc.fingerprint, scope, RoutingWs(pc), continueAfterPinMismatch = pc.accountOwner != null, far = { farHosts(pc.fingerprint) })
            .also { it.endKey = pc.id }

        private val hostEnded = java.util.concurrent.ConcurrentHashMap<String, AgentState.Online>()

        /**
         * The computer's owner disconnected this device on that computer: what it looked like
         * before, so Computers can still show it, without connecting again by itself. Cleared
         * when the person opens that computer (any [hello] on a connection for it).
         */
        fun endedByHost(pcId: String): AgentState.Online? = hostEnded[pcId]

        /** Error codes with which the host ends a running session on purpose. */
        private val HOST_ENDED = setOf("disconnected", "revoked")
        private val BACKOFF_MS = longArrayOf(1_000, 2_000, 5_000, 10_000)
        private const val GUEST_RETURN_MS = 12_000L
        private const val PING_MS = 10_000L
        private const val CHECK_MS = 4_000L
        private const val STAGGER_MS = 200L
        /** How long the ways without the meeting point have before it is asked. */
        private const val FAR_MS = 1_000L
        private const val LAN_MS = 300L
        private const val HANDSHAKE_TIMEOUT_MS = 8_000L
        /** The host waits two minutes for its owner; a little longer here. */
        const val NEARBY_WAIT_MS = 125_000L
    }
}
