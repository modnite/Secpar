package com.pcremote.remote

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class RelayPickTest {
    @Test fun `a close community relay wins and a far one loses`() {
        assertEquals(1, RelayPick.choose(listOf(false to 30L, true to 12L, true to 40L)))
        assertEquals(1, RelayPick.choose(listOf(false to 30L, true to 50L)))
        assertEquals(0, RelayPick.choose(listOf(false to 30L, true to 80L)))
        assertEquals(1, RelayPick.choose(listOf(false to null, true to 120L)))
        assertEquals(1, RelayPick.choose(listOf(true to null, false to null)))
        assertNull(RelayPick.choose(listOf(true to null)))
        assertNull(RelayPick.choose(emptyList()))
    }

    @Test fun `when nothing answers Secpar's relay is kept`() {
        val secpar = TurnServer("turn.invalid", 3478, "u", "p")
        val slow = TurnServer("127.0.0.1", 9, "u", "p")
        assertEquals(secpar, RelayPick.pick(secpar, listOf(slow)))
        assertEquals(secpar, RelayPick.pick(secpar, emptyList()))
    }
}
