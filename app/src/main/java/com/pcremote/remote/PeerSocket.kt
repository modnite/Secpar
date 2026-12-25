package com.pcremote.remote

import android.util.Log
import com.pcremote.prs.Transport
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.Inet4Address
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
    private val prs = ArrayBlockingQueue<Triple<ByteArray, InetSocketAddress, Boolean>>(1024)
    private val discarded = java.util.concurrent.atomic.AtomicInteger()
    private val pending = ConcurrentHashMap<String, CompletableFuture<StunMsg>>()
    @Volatile private var targets: List<InetSocketAddress> = emptyList()
    @Volatile private var hostRelays: Set<InetSocketAddress> = emptySet()
    @Volatile private var peer: InetSocketAddress? = null
    @Volatile private var lastFrom: InetSocketAddress? = null
    @Volatile private var lastRelayed = false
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
                first in 0x40..0x7F && from == turn?.server -> turn?.unwrap(buf, n)?.let { (data, peerAddr) -> offer(data, peerAddr, true) }
                first <= 0x03 -> StunMsg.decode(buf, n)?.let { m ->
                    val relayed = if (from == turn?.server) turn?.onIndication(m) else null
                    if (relayed != null) offer(relayed.first, relayed.second, true) else pending.remove(key(m.txid))?.complete(m)
                }
                else -> offer(buf.copyOf(n), from, false)
            }
    }

    private fun offer(b: ByteArray, from: InetSocketAddress, relayed: Boolean) {
        val item = Triple(b, from, relayed)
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
        val (b, from, relayed) = prs.poll(timeoutMs.toLong(), TimeUnit.MILLISECONDS) ?: return -1
        lastFrom = from
        lastRelayed = relayed
        b.copyInto(buf)
        return b.size
    }

    /** The last packet authenticated: talk only to where it came from (follows address changes too). */
    override fun confirm() {
        val f = lastFrom ?: return
        if (peer != null && System.nanoTime() < holdUntilNs) return
        val relayed = lastRelayed
        // The search went out through the relay as well, and a host that heard that copy last answers
        // there: the direct path that answered keeps the stream while the host follows it.
        if (searching) { searching = false; if (!relayed) holdUntilNs = System.nanoTime() + 2_000_000_000L }
        _route.value = if (relayed || f in hostRelays) "Relay" else "Direct"
        if (f != peer || relayed != viaRelay) { runCatching { Log.i(TAG, "peer ${if (peer == null) "found" else "moved"}: $f${if (relayed) " (relay)" else ""}") }; peer = f; viaRelay = relayed; path++; marksPath() }
    }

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

    override fun directPaths() = if (relayed()) targets.filter { it !in hostRelays } else emptyList()

    override fun sendDirect(b: ByteArray, to: InetSocketAddress) = rawSend(b, to)

    override fun directSource() = lastFrom.takeIf { !lastRelayed && it !in hostRelays }

    override fun switchDirect(to: InetSocketAddress) {
        moveTo(to, relay = false)
        Log.i(TAG, "switched to a direct path: $to answers")
    }

    private fun moveTo(to: InetSocketAddress, relay: Boolean) {
        peer = to; viaRelay = relay; path++; marksPath()
        holdUntilNs = System.nanoTime() + 2_000_000_000L
        _route.value = if (relay) "Relay" else "Direct"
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
        turn?.close()
        tls?.close()
        sock.close()
    }

    companion object {
        private const val TAG = "PcrPeer"
        val CLOUDFLARE_STUN get() = runCatching { InetSocketAddress(ipv4(java.net.InetAddress.getAllByName("stun.cloudflare.com").toList()), 3478) }.getOrNull()

        /** Hosts are reached over IPv4, and Android lists IPv6 first: asked there, the server sees an address nobody can use. */
        internal fun ipv4(all: List<java.net.InetAddress>) = all.firstOrNull { it is Inet4Address } ?: all.first()
    }
}
