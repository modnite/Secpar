package com.pcremote.remote

import android.util.Log
import com.pcremote.prs.Transport
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.Inet4Address
import java.net.Inet6Address
import java.net.InetSocketAddress
import java.net.NetworkInterface
import java.net.SocketException
import java.nio.ByteBuffer
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.CompletableFuture
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.TimeUnit
import kotlin.concurrent.thread

/**
 * The phone's PRS socket for one stream (docs/remote-protocol.md): learns its own candidates with
 * STUN, sends to every host candidate until an authenticated packet arrives ([confirm]), then only
 * to that address, and can fall back to a TURN relay. A reader thread demuxes STUN/TURN from PRS.
 */
class PeerSocket(private val stunServer: InetSocketAddress? = null) : Transport {
    private val sock = DatagramSocket().apply { receiveBufferSize = 4 shl 20; sendBufferSize = 1 shl 20 }
    private val prs = ArrayBlockingQueue<Triple<ByteArray, InetSocketAddress, Int>>(1024)
    private val discarded = java.util.concurrent.atomic.AtomicInteger()
    private val pending = ConcurrentHashMap<String, CompletableFuture<StunMsg>>()
    @Volatile private var targets: List<InetSocketAddress> = emptyList()
    @Volatile private var hostRelays: Set<InetSocketAddress> = emptySet()
    @Volatile private var peer: InetSocketAddress? = null
    @Volatile private var lastFrom: InetSocketAddress? = null
    /** How the last packet came: straight (0), through our relay (1) or the one beside it (2). */
    @Volatile private var lastVia = 0
    /** The peer's packets come through our TURN relay, so ours go back that way. */
    @Volatile var viaRelay = false; private set
    @Volatile private var path = 0
    override fun pathId() = path
    /** After a path switch, packets still arriving on the old path don't move the peer back. */
    @Volatile private var holdUntilNs = 0L
    /** Since [lost], until an address answers. */
    @Volatile private var searching = false
    @Volatile var turn: TurnClient? = null; private set
    @Volatile private var closed = false
    private val marks = com.pcremote.prs.Marks { sock.trafficClass = it }
    /** TURN over TLS, when UDP to the relay is blocked. Its address stands for the relay in [rawSend]. */
    @Volatile private var tls: TlsLink? = null
    /** Our address on the relay, once it is open. */
    @Volatile var relayAddress: InetSocketAddress? = null; private set
    /** Counts relays dropped, so one that opens late over the old network is not used. */
    private var relayRound = 0
    /** The relay's TLS connection ended under us: [openRelay] can open another. */
    @Volatile var relayLost: () -> Unit = {}
    /** Called before a direct stream moves to our relay. */
    @Volatile var beforeRelay: () -> Unit = {}

    private val _route = kotlinx.coroutines.flow.MutableStateFlow("Connecting")
    val route: kotlinx.coroutines.flow.StateFlow<String> = _route

    val localPort get() = sock.localPort

    private val reader = Thread({ readLoop() }, "pcr-sock").apply { priority = Thread.MAX_PRIORITY; isDaemon = true; start() }

    private fun readLoop() {
        val buf = ByteArray(2048)
        val p = DatagramPacket(buf, buf.size)
        while (!closed) {
            try { p.setData(buf); sock.receive(p) } catch (_: Exception) { if (closed) return else continue }
            dispatch(buf, p.length, p.socketAddress as InetSocketAddress)
        }
    }

    /** One datagram, or one framed message from the TLS relay link. */
    private fun dispatch(buf: ByteArray, n: Int, from: InetSocketAddress) {
            val first = buf[0].toInt() and 0xFF
            when {
                first in 0x40..0x7F && via(from) > 0 -> relay(via(from))?.unwrap(buf, n)?.let { (data, peerAddr) -> offer(data, peerAddr, via(from)) }
                first <= 0x03 -> StunMsg.decode(buf, n)?.let { m ->
                    val relayed = relay(via(from))?.onIndication(m)
                    if (relayed != null) offer(relayed.first, relayed.second, via(from)) else pending.remove(key(m.txid))?.complete(m)
                }
                else -> offer(buf.copyOf(n), from, 0)
            }
    }

    private fun via(from: InetSocketAddress) = when (from) { turn?.server -> 1; second?.server -> 2; else -> 0 }
    private fun relay(via: Int) = when (via) { 1 -> turn; 2 -> second; else -> null }

    private fun offer(b: ByteArray, from: InetSocketAddress, via: Int) {
        val item = Triple(b, from, via)
        if (!prs.offer(item)) { if (prs.poll() != null) discarded.incrementAndGet(); prs.offer(item) }
    }
    override fun backlog() = prs.size
    override fun droppedPackets() = discarded.get()

    private fun key(t: ByteArray) = t.joinToString("") { "%02x".format(it) }

    /** Sends a STUN/TURN request and waits for the matching response (retransmits at 0, 250, 750 ms). */
    fun transact(m: StunMsg, to: InetSocketAddress, key: ByteArray? = null, timeoutMs: Long = 1500): StunMsg? {
        val f = CompletableFuture<StunMsg>()
        pending[key(m.txid)] = f
        val bytes = m.encode(key)
        val start = System.currentTimeMillis()
        try {
            for (at in longArrayOf(0, 250, 750)) {
                val wait = start + at - System.currentTimeMillis()
                if (wait > 0) runCatching { return f.get(wait, TimeUnit.MILLISECONDS) }
                if (f.isDone) return f.get()
                rawSend(bytes, to)
            }
            return runCatching { f.get(maxOf(1, start + timeoutMs - System.currentTimeMillis()), TimeUnit.MILLISECONDS) }.getOrNull()
        } finally { pending.remove(key(m.txid)) }
    }

    /** This socket's candidates: LAN addresses plus the STUN-reflexive one. Blocking (≤ 1.5 s) for that one. */
    fun candidates(): List<String> = (lanCandidates() + listOfNotNull(stunServer?.let(::askPublic))).distinct()

    private fun askPublic(server: InetSocketAddress) =
        transact(StunMsg(StunMsg.BINDING), server)?.let(StunMsg::mapped)?.let(StunMsg::hostPort)

    /** The public address, once [findPublic] has it. */
    @Volatile var public: String? = null; private set

    /** The public address on the network this device is on now. Blocks up to 1.5 s. */
    fun publicNow(server: InetSocketAddress): String? = askPublic(server)?.also { public = it }

    /** Asks for the public address in the background and hands it to [tell]. */
    fun findPublic(server: () -> InetSocketAddress?, tell: (String) -> Unit) {
        thread(name = "pcr-stun") {
            val began = System.nanoTime()
            val a = server()?.let(::askPublic)
            Log.i(TAG, "public address ${a ?: "unknown"} after ${(System.nanoTime() - began) / 1_000_000} ms")
            if (a != null && !closed) { public = a; tell(a) }
        }
    }

    fun lanCandidates(): List<String> {
        val port = sock.localPort
        return runCatching {
            NetworkInterface.getNetworkInterfaces().toList().filter { it.isUp && !it.isLoopback }
                .flatMap { it.inetAddresses.toList() }.filterIsInstance<Inet4Address>().map { "${it.hostAddress}:$port" }
        }.getOrDefault(emptyList()).distinct()
    }

    /** Where to send before a peer is confirmed. */
    fun setTargets(t: List<InetSocketAddress>) { targets = t.distinct() }

    /** An address of the host's own that came later. */
    fun addTarget(a: InetSocketAddress) { targets = (targets + a).distinct() }

    /** The host's own relayed address: talking to it is relayed too. */
    fun addHostRelay(a: InetSocketAddress) { hostRelays = hostRelays + a; targets = (targets + a).distinct() }

    fun confirmed() = peer != null

    /** Opens TURN over TLS (RFC 8656 over TCP framing) and returns the address that stands for it. */
    private fun openTls(host: String, port: Int): InetSocketAddress? {
        val link = runCatching { TlsLink(host, port, ::dispatch, ::linkDied) }.onFailure { Log.w(TAG, "TURN over TLS: ${it.message}") }.getOrNull() ?: return null
        tls = link
        return link.addr
    }

    /** Relays through TURN unless another way got there first: allocate, permit the host candidates, return the relayed address. */
    private fun useTurn(server: InetSocketAddress, user: String, pass: String, round: Int): InetSocketAddress? {
        val t = TurnClient(this, server, user, pass)
        val relayed = t.allocate() ?: return null
        // before permitting, so the first relayed packets are recognised
        val won = synchronized(this) { (turn == null && !closed && round == relayRound).also { if (it) { turn = t; relayAddress = relayed } } }
        if (!won) { t.close(); return null }
        Thread({ t.permit(targets) }, "pcr-turn-permit").start()
        return relayed
    }

    /**
     * Opens the relay over UDP and, 300 ms behind, over TLS on 443 for networks that block UDP.
     * The first to allocate is used. Blocks until one did or both failed. A community relay that
     * doesn't take us leaves Secpar's own.
     */
    fun openRelay(t: TurnServer): InetSocketAddress? =
        openOne(t) ?: t.fallback?.takeIf { !closed }?.let { Log.i(TAG, "the community relay didn't take us: Secpar's"); openRelay(it) }

    private fun linkDied(link: TlsLink) {
        if (tls !== link || turn?.server != link.addr) return // still opening: the allocation fails by itself
        dropRelay()
        relayLost()
    }

    private fun openOne(t: TurnServer): InetSocketAddress? {
        val won = CompletableFuture<InetSocketAddress?>()
        val round = synchronized(this) { relayRound }
        val udp = Thread({
            val server = runCatching { InetSocketAddress(t.host, t.port) }.getOrNull()?.takeIf { !it.isUnresolved }
            server?.let { useTurn(it, t.user, t.pass, round) }?.let(won::complete)
        }, "pcr-turn-udp").apply { start() }
        val tls = Thread({
            udp.join(300)
            if (!won.isDone && !closed && t.tlsHost != null) openTls(t.tlsHost, t.tlsPort)?.let { addr ->
                val relayed = if (won.isDone) null else useTurn(addr, t.user, t.pass, round)
                if (relayed != null) won.complete(relayed) else { tls?.close(); tls = null }
            }
        }, "pcr-turn-tls-start").apply { start() }
        Thread({ udp.join(); tls.join(); won.complete(null) }, "pcr-turn-wait").start()
        return won.get()
    }

    /** The relay knew this device by its old network's address: [openRelay] has to open another. */
    fun dropRelay() {
        val old = synchronized(this) { relayRound++; relayAddress = null; turn.also { turn = null } }
        old?.drop()
        synchronized(this) { second.also { second = null } }?.drop()
        tls?.close(); tls = null
    }

    private fun rawSend(b: ByteArray, to: InetSocketAddress) {
        val link = tls
        if (link != null && to == link.addr) link.write(b) else runCatching { sock.send(DatagramPacket(b, b.size, to)) }
    }

    internal fun sendRaw(b: ByteArray, to: InetSocketAddress) = rawSend(b, to)

    override fun send(b: ByteArray) = marks.send(b, answered = peer != null) { sendOut(b) }

    /** The stream took another way: marks start with a trial there. */
    private fun marksPath() {
        val to = peer ?: return
        val relay = if (viaRelay) turn?.server else null
        val local = runCatching { DatagramSocket().use { s -> s.connect(relay ?: to); s.localAddress.hostAddress } }.getOrNull()
        marks.path(com.pcremote.prs.Marks.network(local, to, viaRelay))
    }

    override fun onArrivals(expected: Int, lost: Int) { marks.report(expected, lost)?.let { Log.i(TAG, it.line) } }

    private fun sendOut(b: ByteArray) {
        val t = turn
        val p = peer
        when {
            p != null && t != null && viaRelay -> t.send(b, p)
            p != null -> rawSend(b, p)
            else -> {
                for (a in targets) rawSend(b, a)
                t?.let { tc -> for (a in targets) tc.send(b, a) }
            }
        }
    }

    override fun receive(buf: ByteArray, timeoutMs: Int): Int {
        val (b, from, via) = prs.poll(timeoutMs.toLong(), TimeUnit.MILLISECONDS) ?: return -1
        lastFrom = from
        lastVia = via
        b.copyInto(buf)
        return b.size
    }

    /** The last packet authenticated: talk only to where it came from (follows address changes too). */
    override fun confirm() {
        val f = lastFrom ?: return
        if (peer != null && System.nanoTime() < holdUntilNs) return
        val relayed = lastVia > 0
        // The search went out through the relay as well, and a host that heard that copy last answers
        // there: the direct path that answered keeps the stream while the host follows it.
        if (searching) { searching = false; if (!relayed) holdUntilNs = System.nanoTime() + 2_000_000_000L }
        _route.value = if (relayed || f in hostRelays) "Relay" else "Direct"
        if (f != peer || relayed != viaRelay) { runCatching { Log.i(TAG, "peer ${if (peer == null) "found" else "moved"}: $f${if (relayed) " (relay)" else ""}") }; peer = f; viaRelay = relayed; path++; marksPath() }
    }

    /** No direct way so far: nothing answers, or only a relay does. */
    fun needsDirect() = peer == null || relayed()

    /** This device's address for a direct way over IPv6. Null: it has none that may be told. The socket takes both kinds. */
    fun ownSix(): String? = runCatching {
        DatagramSocket().use { s -> s.connect(TOWARD_SIX); s.localAddress as? Inet6Address }
    }.getOrNull()?.takeIf(::mayTell)?.let { "[${it.hostAddress!!.substringBefore('%')}]:${sock.localPort}" }

    private fun relayed() = viaRelay || peer in hostRelays

    /** The stream leaves the local network. */
    fun remote(): Boolean = relayed() || peer?.address?.let { !(it.isSiteLocalAddress || it.isLinkLocalAddress || it.isLoopbackAddress) } != false

    override fun otherPathReady() = peer != null && !relayed() && turn != null

    override fun sendOther(b: ByteArray) { turn?.send(b, peer ?: return) }

    override fun switchPath() {
        val to = peer ?: return
        beforeRelay()
        moveTo(to, relay = true)
        Log.i(TAG, "switched to the relay")
    }

    override fun farPeer() = peer?.takeIf { otherPathReady() && remote() }

    override fun directPaths(): List<InetSocketAddress> {
        if (second != null && System.nanoTime() > secondUntilNs) closeSecond()
        return if (relayed()) targets.filter { it !in hostRelays } else emptyList()
    }

    /** Another relay beside ours, to see if the way over it is shorter. Tried once a stream. */
    @Volatile private var second: TurnClient? = null
    private var secondAddress: InetSocketAddress? = null
    @Volatile private var secondUntilNs = 0L
    private var secondTried = false
    /** Our round trips to the community relays, and the computer's. */
    @Volatile var near: List<Pair<TurnServer, Int>> = emptyList()
    @Volatile var hostTimes: Map<String, Int> = emptyMap()
    /** The computer answers each test the way it came (`relaypaths`). */
    @Volatile var relayPaths = false

    private fun closeSecond() { synchronized(this) { second.also { second = null } }?.close() }

    override fun relayedWays(): List<com.pcremote.prs.Way> {
        val p = peer ?: return emptyList()
        if (!relayPaths || !relayed()) return emptyList()
        val now = com.pcremote.prs.Way(p, if (viaRelay) 1 else 0)
        return targets.flatMap { a ->
            if (a in hostRelays) listOf(com.pcremote.prs.Way(a, 0))
            else if (!TurnClient.isPublicV4(a)) emptyList()
            else listOfNotNull(turn?.let { 1 }, second?.takeIf { secondAddress != null }?.let { 2 }).map { com.pcremote.prs.Way(a, it) }
        }.filter { it != now }.take(8)
    }

    override fun sendWay(b: ByteArray, way: com.pcremote.prs.Way) { if (way.via == 0) rawSend(b, way.to) else relay(way.via)?.send(b, way.to) }

    override fun lastWay() = lastFrom?.let { com.pcremote.prs.Way(it, lastVia) }

    override fun switchWay(way: com.pcremote.prs.Way) {
        // What is still on its way through the relay before gets here first, then that one closes.
        if (way.via == 2) synchronized(this) {
            val old = turn
            turn = second ?: return; relayAddress = secondAddress
            second = old; secondAddress = null; secondUntilNs = System.nanoTime() + 3_000_000_000L
        }
        if (way.via > 0) beforeRelay()
        moveTo(way.to, relay = way.via > 0)
        Log.i(TAG, "switched to a shorter way: ${way.to}${if (way.via > 0) " (relay)" else ""}")
    }

    override fun considerRelay(currentMs: Int) {
        if (secondTried || !relayPaths || turn == null) return
        val t = RelayPick.nearer(near, hostTimes, currentMs)?.takeIf { InetSocketAddress(it.host, it.port) != turn?.server } ?: return
        secondTried = true
        thread(name = "pcr-turn-second") {
            val c = TurnClient(this, InetSocketAddress(t.host, t.port), t.user, t.pass)
            val round = synchronized(this) { relayRound }
            // Its answers are recognised by their own numbers; relayed packets come later.
            val at = c.allocate()
            val ok = synchronized(this) {
                (at != null && !closed && turn != null && round == relayRound).also { if (it) { second = c; secondAddress = at; secondUntilNs = System.nanoTime() + 20_000_000_000L } }
            }
            Log.i(TAG, "relay ${t.host} beside ours: ${if (ok) "open" else "not open"}")
            if (ok) c.permit(targets) else c.close()
        }
    }

    override fun sendDirect(b: ByteArray, to: InetSocketAddress) = rawSend(b, to)

    override fun directSource() = lastFrom.takeIf { lastVia == 0 && it !in hostRelays }

    override fun switchDirect(to: InetSocketAddress) {
        moveTo(to, relay = false)
        Log.i(TAG, "switched to a direct path: $to answers")
    }

    private fun moveTo(to: InetSocketAddress, relay: Boolean) {
        peer = to; viaRelay = relay; path++; marksPath()
        holdUntilNs = System.nanoTime() + 2_000_000_000L
        _route.value = if (relay || to in hostRelays) "Relay" else "Direct"
    }

    override fun lost(): Boolean {
        val p = peer ?: return false
        val ours = viaRelay
        // An address learned from its packets is in no list.
        if (p !in hostRelays) targets = (targets + p).distinct()
        peer = null; viaRelay = false; holdUntilNs = 0; searching = true
        _route.value = "Connecting"
        return ours
    }

    override fun close() {
        closed = true
        closeSecond()
        turn?.close()
        tls?.close()
        sock.close()
    }

    companion object {
        private const val TAG = "PcrPeer"
        val CLOUDFLARE_STUN get() = runCatching { InetSocketAddress(ipv4(java.net.InetAddress.getAllByName("stun.cloudflare.com").toList()), 3478) }.getOrNull()

        /** Any address out there: the system shows which of its own it would send from. Nothing is sent. */
        private val TOWARD_SIX get() = InetSocketAddress(java.net.InetAddress.getByName("2606:4700:4700::1111"), 53)

        /** A public address, not of a tunnel, and not made from the network card's number, which stays the same everywhere. */
        internal fun mayTell(a: Inet6Address): Boolean {
            val b = a.address.map { it.toInt() and 0xFF }
            val tunnel = (b[0] == 0x20 && b[1] == 0x02) || (b[0] == 0x20 && b[1] == 0x01 && b[2] == 0 && b[3] == 0)
            return b[0] shr 5 == 1 && !tunnel && !(b[11] == 0xFF && b[12] == 0xFE)
        }

        /** Hosts are reached over IPv4, and Android lists IPv6 first: asked there, the server sees an address nobody can use. */
        internal fun ipv4(all: List<java.net.InetAddress>) = all.firstOrNull { it is Inet4Address } ?: all.first()
    }
}
