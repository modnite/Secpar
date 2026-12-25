package com.pcremote.remote

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class RelayPickTest {
    @Test fun `a close community relay wins and a far one loses`() {
        assertEquals(1, RelayPick.choose(listOf(false to 30L, true to 12L, true to 40L)))
        assertEquals(1, RelayPick.choose(listOf(false to 30L, true to 35L)))
        assertEquals(0, RelayPick.choose(listOf(false to 30L, true to 36L)))
        assertEquals(0, RelayPick.choose(listOf(false to 30L, true to 80L)))
        assertEquals(1, RelayPick.choose(listOf(false to null, true to 120L)))
        assertEquals(1, RelayPick.choose(listOf(true to null, false to null)))
        assertNull(RelayPick.choose(listOf(true to null)))
        assertNull(RelayPick.choose(emptyList()))
    }

    @Test fun `the whole way counts, not the half of either end`() {
        fun t(host: String) = TurnServer(host, 3478, "u", "p")
        val near = listOf(t("192.0.2.1") to 5, t("192.0.2.2") to 30, t("192.0.2.3") to 1)
        val host = mapOf("192.0.2.1:3478" to 90, "192.0.2.2:3478" to 30)
        assertEquals("192.0.2.2", RelayPick.nearer(near, host, 95)?.host)
        assertNull(RelayPick.nearer(near, host, 74))
        assertNull("the computer's times are missing", RelayPick.nearer(near, emptyMap(), 300))
    }

    @Test fun `when nothing answers Secpar's relay is kept`() {
        val secpar = TurnServer("turn.invalid", 3478, "u", "p")
        val slow = TurnServer("127.0.0.1", 9, "u", "p")
        assertEquals(secpar, RelayPick.pick(secpar, listOf(slow)))
        assertEquals(secpar, RelayPick.pick(secpar, emptyList()))
    }
}
