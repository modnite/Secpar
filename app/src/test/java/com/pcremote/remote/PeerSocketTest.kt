package com.pcremote.remote

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.InetSocketAddress

class PeerSocketTest {
    private val here = InetAddress.getByName("127.0.0.1")
    private fun DatagramSocket.got(): Boolean = runCatching { receive(DatagramPacket(ByteArray(100), 100)) }.isSuccess

    @Test fun aDeadPathGoesBackToEveryAddress() {
        val one = DatagramSocket(0, here).apply { soTimeout = 300 }
        val two = DatagramSocket(0, here).apply { soTimeout = 300 }
        val learned = DatagramSocket(0, here).apply { soTimeout = 300 }
        val s = PeerSocket()
        try {
            s.setTargets(listOf(one, two).map { InetSocketAddress(here, it.localPort) })
            val packet = ByteArray(20) { 0x10 }
            learned.send(DatagramPacket(packet, packet.size, here, s.localPort))
            assertEquals(20, s.receive(ByteArray(2048), 1_000))
            s.confirm()
            s.send(packet)
            assertTrue(learned.got()); assertFalse(one.got())
            s.lost()
            assertFalse(s.confirmed())
            s.send(packet)
            assertTrue(one.got()); assertTrue(two.got()); assertTrue(learned.got())
            // The address that answered keeps the stream for a moment, whatever else still arrives.
            fun from(d: DatagramSocket) { d.send(DatagramPacket(packet, packet.size, here, s.localPort)); s.receive(ByteArray(2048), 1_000); s.confirm() }
            from(one); from(two)
            s.send(packet)
            assertTrue(one.got()); assertFalse(two.got())
        } finally { s.close(); one.close(); two.close(); learned.close() }
    }

    @Test fun thePublicAddressIsAskedForOverIpv4() {
        val v6 = InetAddress.getByName("2001:db8::1"); val v4 = InetAddress.getByName("192.0.2.1")
        assertEquals(v4, PeerSocket.ipv4(listOf(v6, v4)))
        assertEquals(v6, PeerSocket.ipv4(listOf(v6)))
    }
}
