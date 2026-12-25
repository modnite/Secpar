package com.pcremote.stream2

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import android.view.InputDevice
import android.view.KeyEvent

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], application = android.app.Application::class)
class DesktopInputTest {
    private fun back(source: Int) = KeyEvent(0, 0, KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_BACK, 0, 0, 1, 0, 0, source)

    @Test fun aMouseSideButtonIsNotTheBackKey() {
        assertTrue(DesktopInput.isMouseKey(back(InputDevice.SOURCE_MOUSE)))
        assertTrue(DesktopInput.isMouseKey(back(InputDevice.SOURCE_MOUSE_RELATIVE)))
        assertFalse(DesktopInput.isMouseKey(back(InputDevice.SOURCE_KEYBOARD)))
        assertFalse("a TV remote", DesktopInput.isMouseKey(back(InputDevice.SOURCE_KEYBOARD or InputDevice.SOURCE_GAMEPAD)))
    }

    @Test fun europeanAndMenuKeys() {
        assertEquals(0xE2, DesktopInput.virtualKey(KeyEvent.KEYCODE_PLUS, 86))
        assertEquals(0x5D, DesktopInput.virtualKey(KeyEvent.KEYCODE_MENU, 127))
        assertEquals(0x41, DesktopInput.virtualKey(KeyEvent.KEYCODE_A, 30))
    }

    @Test fun mapsPhysicalKeysToWindowsVirtualKeys() {
        assertEquals(0x41, DesktopInput.virtualKey(29))
        assertEquals(0x5A, DesktopInput.virtualKey(54))
        assertEquals(0x70, DesktopInput.virtualKey(131))
        assertEquals(0x7B, DesktopInput.virtualKey(142))
        assertEquals(0xA3, DesktopInput.virtualKey(114))
        assertEquals(0x1B, DesktopInput.virtualKey(111))
        assertEquals(0x60, DesktopInput.virtualKey(144))
        assertNull(DesktopInput.virtualKey(24)) // Volume stays local.
    }
}
