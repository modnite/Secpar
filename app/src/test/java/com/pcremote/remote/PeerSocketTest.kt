package com.pcremote.remote

import org.junit.Assert.assertEquals
import org.junit.Test
import java.net.InetAddress

class PeerSocketTest {
    @Test fun thePublicAddressIsAskedForOverIpv4() {
        val v6 = InetAddress.getByName("2001:db8::1"); val v4 = InetAddress.getByName("192.0.2.1")
        assertEquals(v4, PeerSocket.ipv4(listOf(v6, v4)))
        assertEquals(v6, PeerSocket.ipv4(listOf(v6)))
    }
}
