package com.pcremote.remote

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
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

    @Test fun onlyAPublicSixthAddressThatSaysNothingAboutTheDeviceIsTold() {
        fun ok(s: String) = PeerSocket.mayTell(java.net.InetAddress.getByName(s) as java.net.Inet6Address)
        assertTrue(ok("2a02:1234:5678:1:89ab:cdef:123:4567"))
        for (no in listOf("2a02:1234:5678:1:211:22ff:fe33:4455", "fe80::1", "fd00::1", "::1", "2002:c000:204::1", "2001:0:53aa:64c:0:7fff:5caa:1")) assertFalse(no, ok(no))
        assertEquals(40000, StunMsg.parseHostPort("[2a02:1234::5]:40000")!!.port)
        assertNull(StunMsg.parseHostPort("[secpar.win]:40000"))
    }
}
