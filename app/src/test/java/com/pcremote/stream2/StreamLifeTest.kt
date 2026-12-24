package com.pcremote.stream2

import com.pcremote.agent.AgentState
import com.pcremote.agent.FailReason
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class StreamLifeTest {
    @Test fun framesOfAnotherFormatStayOutOfTheDecoder() {
        assertTrue(ofFormat(1, "h264")); assertTrue(ofFormat(2, "hevc")); assertTrue(ofFormat(3, "av1"))
        assertFalse(ofFormat(2, "h264")); assertFalse(ofFormat(1, "hevc"))
        assertTrue("unmarked", ofFormat(0, "hevc"))
    }

    @Test fun aConnectionThatWillNotComeBackSaysSo() {
        fun failed(r: FailReason) = AgentState.Failed(r)
        assertEquals("the first try failed", "unreachable", connectionFailure(failed(FailReason.UNREACHABLE), wasOnline = false, rideOver = false))
        assertNull("a blip", connectionFailure(failed(FailReason.UNREACHABLE), wasOnline = true, rideOver = false))
        assertNull(connectionFailure(AgentState.Connecting, wasOnline = true, rideOver = false))
        assertEquals("unreachable", connectionFailure(failed(FailReason.UNREACHABLE), wasOnline = true, rideOver = true))
        assertEquals("between two tries", "unreachable", connectionFailure(AgentState.Connecting, wasOnline = true, rideOver = true))
        assertEquals("removed", connectionFailure(failed(FailReason.REVOKED), wasOnline = true, rideOver = false))
        assertEquals("cert", connectionFailure(failed(FailReason.CERT_MISMATCH), wasOnline = false, rideOver = false))
        assertNull(connectionFailure(failed(FailReason.DISCONNECTED), wasOnline = true, rideOver = false))
        assertNull(connectionFailure(AgentState.Closed, wasOnline = true, rideOver = true))
    }
}
