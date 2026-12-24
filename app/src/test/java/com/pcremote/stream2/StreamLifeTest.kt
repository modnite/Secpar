package com.pcremote.stream2

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class StreamLifeTest {
    @Test fun framesOfAnotherFormatStayOutOfTheDecoder() {
        assertTrue(ofFormat(1, "h264")); assertTrue(ofFormat(2, "hevc")); assertTrue(ofFormat(3, "av1"))
        assertFalse(ofFormat(2, "h264")); assertFalse(ofFormat(1, "hevc"))
        assertTrue("unmarked", ofFormat(0, "hevc"))
    }
}
