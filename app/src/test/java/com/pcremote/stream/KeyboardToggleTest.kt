package com.pcremote.stream

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class KeyboardToggleTest {
    private val s = ToolbarState()

    @Test fun `one tap brings back a keyboard that was put away`() {
        s.tapKeyboard(); s.imeChanged(true)
        assertEquals(1, s.imeAsk)
        s.imeChanged(false) // Back, or the keyboard's own hide key
        assertTrue(s.keyboardOpen); assertTrue(s.imeDismissed)
        s.tapKeyboard()
        assertTrue(s.keyboardOpen); assertEquals(2, s.imeAsk)
        s.imeChanged(true)
        assertFalse(s.imeDismissed)
        s.tapKeyboard()
        assertFalse(s.keyboardOpen)
    }

    @Test fun `with a real keyboard Android never shows its own, and the button still closes the row`() {
        s.tapKeyboard()
        assertTrue(s.keyboardOpen); assertFalse(s.imeDismissed)
        s.tapKeyboard()
        assertFalse(s.keyboardOpen)
    }

    @Test fun `opened again it does not count as put away before it is up`() {
        s.tapKeyboard(); s.imeChanged(true); s.closeKeyboard(); s.imeChanged(false)
        s.tapKeyboard()
        assertFalse(s.imeDismissed)
    }
}
