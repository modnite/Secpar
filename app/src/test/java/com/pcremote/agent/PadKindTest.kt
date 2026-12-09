package com.pcremote.agent

import org.junit.Assert.assertEquals
import org.junit.Test

class PadKindTest {
    @Test fun sentOnlyToHostsThatOfferTheKind() {
        assertEquals(Msg.PadKind("ds4"), padKindFor("ds4", setOf("pad", "pad.ds4")))
        assertEquals(null, padKindFor("ds4", setOf("pad")))
        assertEquals(null, padKindFor("x360", setOf("pad", "pad.ds4")))
        assertEquals("""{"t":"pad.kind","kind":"dualsense"}""", Wire.encode(Msg.PadKind("dualsense")))
    }
}
