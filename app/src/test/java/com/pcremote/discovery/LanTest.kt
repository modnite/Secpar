package com.pcremote.discovery

import com.pcremote.agent.HostOrder
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class LanTest {
    @Test fun parsesTxt() {
        assertEquals(LanPc("abc", "DESKTOP-1", "192.168.0.5", 2), Lan.parse(mapOf("id" to "abc", "v" to "2", "name" to "DESKTOP-1"), "192.168.0.5"))
        assertEquals(1, Lan.parse(mapOf("id" to "abc"), "10.0.0.2")!!.v)
        assertNull(Lan.parse(mapOf("v" to "2"), "10.0.0.2"))
        assertNull(Lan.parse(mapOf("id" to "abc"), null))
        assertNull(Lan.parse(mapOf("id" to "abc"), "fe80::1%wlan0"))
    }

    @Test fun keepsThePortAndPinnedCertificate() {
        val pc = Lan.parse(mapOf("id" to "abc", "v" to "2", "name" to "Den\u0007", "fp" to "AB".repeat(32)), "192.168.0.5", 47990)!!
        assertEquals(47990, pc.port)
        assertEquals("ab".repeat(32), pc.fp)
        assertEquals("Den", pc.name)
        assertNull("a short fingerprint pins nothing", Lan.parse(mapOf("id" to "abc", "fp" to "ab"), "10.0.0.2", 1)!!.fp)
        assertEquals(0, Lan.parse(mapOf("id" to "abc"), "10.0.0.2", 70000)!!.port)
    }

    @Test fun discoveredAddressFirstThenStoredThenPublic() {
        val hosts = Lan.prefer("192.168.0.9", listOf("192.168.0.5", "192.168.0.9"))!!
        assertEquals(listOf("192.168.0.9", "192.168.0.5"), hosts)
        assertEquals(listOf("192.168.0.9", "192.168.0.5", "203.0.113.7"), HostOrder.order(hosts, "203.0.113.7"))
        assertNull("already first", Lan.prefer("192.168.0.9", hosts))
    }
}
