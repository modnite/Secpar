package com.pcremote.stream2

import com.pcremote.agent.AgentState
import com.pcremote.agent.FailReason
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** A connection that is over shows the failure screen instead of connecting for ever. */
class ConnectionLostTest {
    private fun code(s: AgentState, over: Boolean = false, running: Boolean = false) = connectionLost(s, over, running)?.code

    @Test fun `a computer that was never reached fails at once`() = assertEquals("timeout", code(AgentState.Failed(FailReason.UNREACHABLE)))

    @Test fun `a running stream waits out a drop, then fails`() {
        assertNull(code(AgentState.Failed(FailReason.UNREACHABLE), running = true))
        assertNull(code(AgentState.Connecting, running = true))
        assertEquals("timeout", code(AgentState.Connecting, over = true))
        assertEquals("timeout", code(AgentState.Failed(FailReason.UNREACHABLE), over = true))
    }

    @Test fun `a refusal says so, and an ended session leaves by itself`() {
        assertEquals("revoked", code(AgentState.Failed(FailReason.REVOKED), running = true))
        assertEquals("cert_mismatch", code(AgentState.Failed(FailReason.CERT_MISMATCH)))
        assertNull(code(AgentState.Failed(FailReason.DISCONNECTED), over = true))
        assertNull(code(AgentState.Connecting))
    }

    @Test fun `long names keep both ends`() {
        assertEquals("short.txt", com.pcremote.modes.shortName("short.txt"))
        val s = com.pcremote.modes.shortName("a".repeat(196) + ".mp4")
        assertEquals(57, s.length)
        assertEquals(".mp4", s.takeLast(4))
    }
}
