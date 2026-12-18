package com.pcremote.agent

import org.junit.Assert.assertEquals
import org.junit.Test

class HostOrderTest {
    @Test fun `LAN hosts first, then the public address, no duplicates`() {
        assertEquals(listOf("192.168.0.2", "10.0.0.3", "203.0.113.7"), HostOrder.order(listOf("192.168.0.2", "10.0.0.3"), "203.0.113.7"))
        assertEquals(listOf("192.168.0.2"), HostOrder.order(listOf("192.168.0.2"), null))
        assertEquals(listOf("192.168.0.2"), HostOrder.order(listOf("192.168.0.2"), "192.168.0.2"))
    }
}
