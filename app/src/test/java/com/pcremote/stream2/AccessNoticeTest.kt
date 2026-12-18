package com.pcremote.stream2

import com.pcremote.agent.Msg
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class AccessNoticeTest {
    @Test fun aFriendHearsWhatTheOwnerChanged() {
        assertEquals("Keyboard access off", AccessNotice.of(Msg.Access(off = listOf("keyboard"), by = "che")))
        assertEquals("Keyboard and mouse access off", AccessNotice.of(Msg.Access(off = listOf("keyboard", "mouse"), by = "che")))
        assertEquals("Microphone access on", AccessNotice.of(Msg.Access(on = listOf("mic"))))
        assertEquals("Camera access off", AccessNotice.of(Msg.Access(off = listOf("cam"))))
        assertNull(AccessNotice.of(Msg.Access(by = "che")))
        assertNull(AccessNotice.of(Msg.Access(off = listOf("printer"), by = "che")))
    }
}
