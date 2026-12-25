package com.pcremote.remote

import com.pcremote.prs.Prs
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.InetSocketAddress
import java.util.concurrent.CopyOnWriteArrayList
import kotlin.concurrent.thread

/** Against sockets on this machine: a computer and a small TURN server. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], application = android.app.Application::class)
class RelayTest {
    private val local = InetAddress.getByName("127.0.0.1")
    private val open = ArrayList<AutoCloseable>()
    private fun socket() = DatagramSocket(0, local).also { it.soTimeout = 300; open += it }
    private fun packet(typ: Int = Prs.INPUT) = byteArrayOf(((Prs.VERSION shl 4) or typ).toByte(), 1, 2)

    /** Answers every request with success, except what [refuse] names. */
    private inner class Relay(val port: Int, val refuse: (Int, Int) -> Boolean = { _, _ -> false }) {
        val sock = socket()
        /** Packets on a channel. */
        val data = java.util.concurrent.atomic.AtomicInteger()
        val types = CopyOnWriteArrayList<Pair<Int, Long>>()
        init {
            sock.soTimeout = 0
            thread(isDaemon = true) {
                val buf = ByteArray(2048)
                runCatching { while (true) {
                    val p = DatagramPacket(buf, buf.size).also(sock::receive)
                    if (buf[0].toInt() and 0xC0 == 0x40) { data.incrementAndGet(); continue }
                    val m = StunMsg.decode(buf, p.length) ?: continue
                    types += m.type to System.nanoTime() / 1_000_000
                    val bad = refuse(m.type, types.count { it.first == m.type })
                    val a = StunMsg(m.type or (if (bad) 0x110 else 0x100), m.txid)
                    if (bad) a.add(StunMsg.ERROR_CODE, byteArrayOf(0, 0, 4, 37))
                    else if (m.type == StunMsg.ALLOCATE) a.add(StunMsg.XOR_RELAYED_ADDRESS, StunMsg.xorAddr(InetSocketAddress("192.0.2.9", port)))
                    val b = a.encode()
                    sock.send(DatagramPacket(b, b.size, p.socketAddress))
                } }
            }
        }
        fun count(type: Int) = types.count { it.first == type }
        val server get() = TurnServer("127.0.0.1", sock.localPort, "u", "p")
    }

    @After fun close() { open.forEach { it.close() } }

    @Test fun theRelayIsToldBeforeTheStreamMovesThereAndOpensAgainOnAnotherNetwork() {
        val host = socket()
        val s = PeerSocket().also { open += AutoCloseable(it::close) }
        packet().let { host.send(DatagramPacket(it, it.size, InetSocketAddress(local, s.localPort))) }
        s.receive(ByteArray(2048), 2_000); s.confirm()
        val first = Relay(1001)
        assertEquals(1001, s.openRelay(first.server)?.port)
        assertEquals(1001, s.relayAddress?.port); assertTrue(s.otherPathReady())
        var told: Pair<Int?, Boolean>? = null
        s.beforeRelay = { told = s.relayAddress?.port to s.viaRelay }
        s.switchPath()
        assertEquals(1001 to false, told); assertTrue(s.viaRelay)
        s.lost(); s.dropRelay()
        assertNull(s.relayAddress); assertNull(s.turn)
        assertEquals(1002, s.openRelay(Relay(1002).server)?.port)
        assertNotEquals(null, s.turn)
    }

    @Test fun aRelayOnAShorterWayOpensBesideOursAndTakesOver() {
        val hosts = socket()
        val far = InetSocketAddress("198.51.100.1", 4000)
        val s = PeerSocket().also { open += AutoCloseable(it::close) }
        val (first, second) = Relay(1007) to Relay(1008)
        s.setTargets(listOf(far)); s.addHostRelay(InetSocketAddress(local, hosts.localPort)); s.relayPaths = true
        packet().let { hosts.send(DatagramPacket(it, it.size, InetSocketAddress(local, s.localPort))) }
        s.receive(ByteArray(2048), 2_000); s.confirm()
        assertEquals(1007, s.openRelay(first.server)?.port)
        assertEquals(listOf(com.pcremote.prs.Way(far, 1)), s.relayedWays())
        s.near = listOf(second.server to 10); s.hostTimes = mapOf("127.0.0.1:${second.server.port}" to 20)
        s.considerRelay(40)
        assertEquals("not clearly shorter", 0, second.types.size)
        s.considerRelay(50)
        val way = com.pcremote.prs.Way(far, 2)
        val until = System.nanoTime() + 5_000_000_000
        while (way !in s.relayedWays() && System.nanoTime() < until) Thread.sleep(10)
        while (second.count(StunMsg.CHANNEL_BIND) == 0 && System.nanoTime() < until) Thread.sleep(10)
        var told: Int? = null
        s.beforeRelay = { told = s.relayAddress?.port }
        s.switchWay(way)
        assertEquals(1008, told); assertTrue(s.viaRelay); assertEquals("Relay", s.route.value)
        Thread.sleep(50)
        s.send(packet())
        while (second.data.get() == 0 && System.nanoTime() < until) Thread.sleep(10)
        assertEquals(1, second.data.get()); assertEquals(0, first.data.get())
    }

    @Test fun aRefreshThatFailedIsTriedAgainSoon() {
        val relay = Relay(1003) { type, n -> type == StunMsg.REFRESH && n == 2 }
        val s = PeerSocket().also { open += AutoCloseable(it::close) }
        val t = TurnClient(s, InetSocketAddress(local, relay.sock.localPort), "u", "p", refreshMs = 600, retryMs = 100)
        assertNotNull(t.allocate())
        val until = System.nanoTime() + 5_000_000_000
        while (relay.count(StunMsg.REFRESH) < 4 && System.nanoTime() < until) Thread.sleep(10)
        t.drop()
        val at = relay.types.filter { it.first == StunMsg.REFRESH }.map { it.second }
        val gaps = at.zipWithNext { a, b -> b - a }
        assertTrue("$gaps", gaps[0] >= 550 && gaps[1] in 90..500 && gaps[2] >= 550)
    }

    @Test fun aCommunityRelayThatRefusesLeavesSecparsOwn() {
        val full = Relay(1004) { type, _ -> type == StunMsg.ALLOCATE }
        val secpar = Relay(1005)
        val s = PeerSocket().also { open += AutoCloseable(it::close) }
        assertNull(s.openRelay(full.server))
        assertEquals(1005, s.openRelay(full.server.copy(fallback = secpar.server))?.port)
        assertEquals(secpar.sock.localPort, s.turn?.server?.port)
    }

    @Test fun aPickedCommunityRelayKeepsSecparsBehindIt() {
        val secpar = TurnServer("127.0.0.1", 9, "u", "p", "127.0.0.1", 443)
        val near = Relay(1006).server
        val picked = RelayPick.pick(secpar, listOf(near))
        assertEquals(near.copy(fallback = secpar), picked.copy(near = emptyList()))
        assertEquals(listOf(near), picked.near.map { it.first })
    }

    @Test fun aChannelIsUsedOnlyOnceTheRelayConfirmedIt() {
        val peer = InetSocketAddress("192.0.2.1", 5)
        val relay = Relay(1007) { type, n -> type == StunMsg.CHANNEL_BIND && n != 2 }
        val s = PeerSocket().also { open += AutoCloseable(it::close) }
        val t = TurnClient(s, InetSocketAddress(local, relay.sock.localPort), "u", "p")
        fun sent(): Pair<Int, Int> { t.send(packet(), peer); Thread.sleep(200); return relay.count(TurnClient.SEND_INDICATION) to relay.data.get() }
        assertTrue(t.permit(listOf(peer))); assertEquals("refused", 1 to 0, sent())
        t.permit(listOf(peer)); assertEquals("confirmed", 1 to 1, sent())
        t.permit(listOf(peer)); assertEquals("refused later", 2 to 1, sent())
        t.drop()
    }
}
