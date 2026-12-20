package com.pcremote.agent

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class HostEndedNoticeTest {
    @Test fun namesTheComputer() {
        assertEquals("Disconnected by Studio", HostEndedNotice.message("Studio"))
        assertEquals("Disconnected by the host", HostEndedNotice.message(" "))
        assertEquals("Disconnected by the host", HostEndedNotice.message(null))
    }

    @Test fun onlyTheOwnersKickCounts() {
        assertTrue(HostEndedNotice.ownerEnded("guest_ended", "The owner ended this session."))
        assertTrue(HostEndedNotice.ownerEnded("guest_ended", "The owner ended the session."))
        assertFalse(HostEndedNotice.ownerEnded("guest_ended", "This PC was locked."))
        assertFalse(HostEndedNotice.ownerEnded("guest_ended", "Lost contact with Secpar accounts."))
        assertFalse(HostEndedNotice.ownerEnded("busy", "The owner ended this session."))
        assertFalse(HostEndedNotice.ownerEnded("guest_ended", null))
    }
}
