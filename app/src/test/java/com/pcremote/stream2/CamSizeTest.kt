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

    @Test fun aCameraIsAskedOnlyForARangeItLists() {
        assertEquals(15 to 30, CamCapture.pickRange(listOf(30 to 30, 7 to 30, 15 to 30, 15 to 60)))
        assertEquals(30 to 30, CamCapture.pickRange(listOf(5 to 5, 15 to 15, 30 to 30, 60 to 60)))
        assertEquals(15000 to 30000, CamCapture.pickRange(listOf(30000 to 30000, 15000 to 30000)))
        assertEquals(60 to 60, CamCapture.pickRange(listOf(60 to 60, 120 to 120)))
        assertNull(CamCapture.pickRange(emptyList()))
    }

    @Test fun aPhoneTurnedRoundKeepsThePictureUpright() {
        val front = android.hardware.camera2.CameraCharacteristics.LENS_FACING_FRONT
        val back = android.hardware.camera2.CameraCharacteristics.LENS_FACING_BACK
        val external = android.hardware.camera2.CameraCharacteristics.LENS_FACING_EXTERNAL
        assertEquals(listOf(false, true), listOf(90, 270).map { CamCapture.upsideDown(270, it, front) }.sorted())
        assertEquals(true, CamCapture.upsideDown(90, 270, back))
        assertEquals(false, CamCapture.upsideDown(90, 90, back))
        assertEquals(listOf(false, false), listOf(0, 180).map { CamCapture.upsideDown(0, it, external) })
    }
}
