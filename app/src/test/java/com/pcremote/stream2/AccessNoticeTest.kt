package com.pcremote.stream2

import com.pcremote.agent.Msg
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class AccessNoticeTest {
    @Test fun aFriendHearsWhatTheOwnerChanged() {
        assertEquals("@che turned off your keyboard", AccessNotice.of(Msg.Access(off = listOf("keyboard"), by = "che")))
        assertEquals("@che turned off your keyboard and mouse", AccessNotice.of(Msg.Access(off = listOf("keyboard", "mouse"), by = "che")))
        assertEquals("The owner turned your microphone back on", AccessNotice.of(Msg.Access(on = listOf("mic"))))
        assertNull(AccessNotice.of(Msg.Access(by = "che")))
        assertNull(AccessNotice.of(Msg.Access(off = listOf("printer"), by = "che")))
    }
}
