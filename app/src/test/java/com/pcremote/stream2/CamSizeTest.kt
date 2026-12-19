package com.pcremote.stream2

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** Cameras without 1280x720 (many USB webcams) are still offered, read at their nearest size. */
class CamSizeTest {
    @Test fun takesExactly720pWhenOffered() {
        assertEquals(1280 to 720, CamCapture.pickSize(listOf(1920 to 1080, 1280 to 720, 640 to 480)))
    }

    @Test fun takesTheSmallestSizeAbove720p() {
        assertEquals(1600 to 900, CamCapture.pickSize(listOf(640 to 480, 1920 to 1080, 1600 to 900)))
    }

    @Test fun takesTheBiggestWhenAllAreSmaller() {
        assertEquals(960 to 540, CamCapture.pickSize(listOf(320 to 240, 960 to 540, 640 to 480)))
    }

    @Test fun noSizesMeansNotUsable() {
        assertNull(CamCapture.pickSize(emptyList()))
    }
}
