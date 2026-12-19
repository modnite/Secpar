package com.pcremote.stream2

import org.junit.Assert.*
import org.junit.Test

class DesktopCaptureTest {
    @Test fun freePointerForwardsWithoutGrabbingAndReturnsAfterFocusOrControls() {
        val grabs=mutableListOf<Boolean>()
        var released=0
        val capture=DesktopCapture({released++},{grabs+=it},freePointer=true)
        capture.setRequested(true)
        assertTrue(capture.forwarding)
        assertTrue(grabs.none {it})
        capture.setUiOpen(true)
        assertFalse(capture.forwarding)
        capture.setUiOpen(false)
        assertTrue(capture.forwarding)
        capture.lostFocus()
        assertFalse(capture.forwarding)
        capture.gainedFocus()
        assertTrue(capture.forwarding)
        assertTrue(released>0)
        assertTrue(grabs.none {it})
    }
    @Test fun hostHidingItsPointerCapturesTheMouseUntilItShowsItAgain() {
        val grabs = mutableListOf<Boolean>()
        val capture = DesktopCapture({}, { grabs += it }, freePointer = true)
        capture.setRequested(true)
        assertFalse(capture.relative)
        capture.setHostRelative(true)
        assertTrue(capture.relative)
        assertTrue(grabs.last())
        // focus comes and goes: the capture comes back with it
        capture.lostFocus()
        assertFalse(grabs.last())
        capture.gainedFocus()
        assertTrue(grabs.last())
        // the shortcut lets the mouse go until the host shows its pointer
        capture.releaseHost()
        assertFalse(capture.relative)
        assertFalse(grabs.last())
        assertTrue(capture.forwarding)
        // a click on the picture gives the host the mouse back
        capture.pictureClicked()
        assertTrue(capture.relative)
        assertTrue(grabs.last())
        capture.releaseHost()
        assertFalse(capture.relative)
        capture.setHostRelative(false)
        capture.setHostRelative(true)
        assertTrue(grabs.last())
        capture.setHostRelative(false)
        assertFalse(grabs.last())
        assertFalse(capture.relative)
    }
    @Test fun releaseStaysLocalAcrossRefreshAndUiChanges() {
        val native = mutableListOf<Boolean>()
        var releases = 0
        val capture = DesktopCapture({ releases++ }, { native += it })
        capture.setRequested(true)
        assertTrue(capture.forwarding)
        capture.toggle()
        capture.refresh()
        capture.setUiOpen(true)
        capture.setUiOpen(false)
        assertFalse(capture.forwarding)
        assertFalse(capture.requested)
        assertTrue(releases > 0)
        assertFalse(native.last())
        capture.toggle()
        assertTrue(capture.forwarding)
    }

    @Test fun openingControlsOrLosingFocusRequiresExplicitRecapture() {
        val capture = DesktopCapture({}, {})
        capture.setRequested(true)
        capture.setUiOpen(true)
        capture.setUiOpen(false)
        assertFalse(capture.forwarding)
        capture.setRequested(true)
        capture.lostFocus()
        capture.refresh()
        assertFalse(capture.forwarding)
    }

    @Test fun shortcutDoesNotStealOtherFunctionOrSystemChords() {
        assertTrue(CaptureShortcut.CTRL_F12.matches(142, true, false, false, false))
        assertFalse(CaptureShortcut.CTRL_F12.matches(142, true, false, true, false))
        assertFalse(CaptureShortcut.CTRL_F12.matches(142, true, true, false, false))
        assertFalse(CaptureShortcut.CTRL_F12.matches(142, true, false, false, true))
        assertFalse(CaptureShortcut.CTRL_F12.matches(141, true, false, false, false))
        assertTrue(CaptureShortcut.CTRL_ALT_SHIFT_Z.matches(54, true, true, true, false))
    }
    @Test fun oneHandShortcutsRequireTheirExactModifiers() {
        assertTrue(CaptureShortcut.CTRL_ALT_E.matches(33,true,true,false,false))
        assertFalse(CaptureShortcut.CTRL_ALT_E.matches(33,true,true,true,false))
        assertTrue(CaptureShortcut.CTRL_ALT_G.matches(35,true,true,false,false))
        assertFalse(CaptureShortcut.CTRL_ALT_G.matches(35,true,false,false,false))
        assertFalse(CaptureShortcut.CTRL_ALT_G.matches(35,true,true,true,false))
        assertFalse(CaptureShortcut.CTRL_ALT_G.matches(35,true,true,false,true))
        assertTrue(CaptureShortcut.CTRL_SHIFT_G.matches(35,true,false,true,false))
        assertTrue(CaptureShortcut.CTRL_ALT_Z.matches(54,true,true,false,false))
        assertFalse(CaptureShortcut.CTRL_ALT_Z.matches(54,true,true,true,false))
    }
}
