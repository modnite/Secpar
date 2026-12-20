package com.pcremote.stream2

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class ColourNoticeTest {
    @Test fun linesOnlyWhenFullColourChanges() {
        assertNull(colourNotice(null, true, null))
        assertNull(colourNotice(true, true, null))
        assertNull(colourNotice(false, false, "bitrate"))
        assertEquals("Full colour off · bitrate too low", colourNotice(null, false, "bitrate"))
        assertEquals("Full colour off · host encoder too slow", colourNotice(true, false, "encoder"))
        assertEquals("Full colour off · resolution too high", colourNotice(true, false, "size"))
        assertEquals("Full colour off", colourNotice(true, false, null))
        assertEquals("Full colour on", colourNotice(false, true, null))
    }
}
