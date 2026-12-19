package com.pcremote.stream2

import org.junit.Assert.*
import org.junit.Test

class LetterboxEscapeTest {
    // A 3440×1440 host on a 2400×1080 phone held sideways: the picture fills the width, bars above and below.
    private val boxW = 2400; private val boxH = 1080
    private val picH = 2400 * 1440 / 3440; private val top = (boxH - picH) / 2

    private fun push(e: LetterboxEscape, dx: Float, dy: Float, x: Int, y: Int, times: Int) =
        (1..times).any { e.moved(dx, dy, x, y, 3440, 1440, 0, top, boxW, picH, boxW, boxH) }

    @Test fun pushingPastTheTopEdgeLetsGo() {
        assertTrue(push(LetterboxEscape(), 0f, -20f, 1720, 0, 9))
    }
    @Test fun aCentredPointerNeverLetsGo() {
        assertFalse(push(LetterboxEscape(), -30f, -30f, 1720, 720, 500))
    }
    @Test fun noBarOnThatSideKeepsTheMouse() {
        assertFalse(push(LetterboxEscape(), -50f, 0f, 0, 700, 100))
    }
    @Test fun movingBackStartsOver() {
        val e = LetterboxEscape()
        assertFalse(push(e, 0f, -150f, 100, 0, 1))
        assertFalse(push(e, 0f, 5f, 100, 0, 1))
        assertFalse(push(e, 0f, -150f, 100, 0, 1))
        assertTrue(push(e, 0f, -20f, 100, 0, 1))
    }
    @Test fun pointerOnAnotherScreen() {
        assertTrue(LetterboxEscape.offScreen(-4, 10, 1920, 1080))
        assertTrue(LetterboxEscape.offScreen(10, 1080, 1920, 1080))
        assertFalse(LetterboxEscape.offScreen(1919, 1079, 1920, 1080))
    }
    @Test fun escapeFreesTheMouseUntilItComesBackOverThePicture() {
        val grabs = mutableListOf<Boolean>()
        val capture = DesktopCapture({}, { grabs += it }, freePointer = true)
        capture.setRequested(true)
        capture.setHostRelative(true)
        assertTrue(grabs.last())
        capture.escape()
        assertFalse(capture.relative)
        assertFalse(grabs.last())
        // the pointer comes back where it was, over the picture: still free
        capture.pointerInPicture(true)
        assertFalse(capture.relative)
        capture.pointerInPicture(false)
        assertFalse(capture.relative)
        capture.pointerInPicture(true)
        assertTrue(capture.relative)
        assertTrue(grabs.last())
        // the host showing its pointer clears it too
        capture.escape()
        capture.setHostRelative(false)
        assertFalse(capture.escaped)
    }
}
