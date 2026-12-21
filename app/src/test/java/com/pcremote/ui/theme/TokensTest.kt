package com.pcremote.ui.theme

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class TokensTest {
    private fun check(p: Palette) {
        for (s in listOf(p.bg, p.surface, p.surfaceHigh)) {
            assertTrue("text on $s", contrast(p.text, s) >= 4.5)
        }
        assertTrue("textDim on surface", contrast(p.textDim, p.surface) >= 3.0)
        assertTrue("onAccent on accent", contrast(p.onAccent, p.accent) >= 4.5)
    }

    @Test fun `text on every surface meets WCAG AA`() = check(Midnight.dark)

    @Test fun `light palette derived from same tokens also meets AA`() = check(Midnight.light)

    @Test fun `oled palette is true black and meets AA`() {
        check(Midnight.oled)
        assertEquals(0xFF000000, Midnight.oled.bg)
    }

    @Test fun `every accent reads in every theme`() {
        for (a in com.pcremote.settings.AccentChoice.entries) for (dark in listOf(true, false)) for (oled in listOf(true, false)) {
            val p = Midnight.palette(dark, oled, a)
            assertTrue("$a on accent", contrast(p.onAccent, p.accent) >= 4.5)
            // The accent is also text and outlines on the page.
            assertTrue("$a on bg", contrast(p.accent, p.bg) >= 4.5)
        }
    }

    @Test fun `accents match the desktop`() {
        assertEquals(0xFF0AFFB6 to 0xFF04110C, Accents.dark(com.pcremote.settings.AccentChoice.MINT))
        assertEquals(0xFF60A5FA, Accents.dark(com.pcremote.settings.AccentChoice.BLUE).first)
        assertEquals(0xFF1D4ED8, Accents.light(com.pcremote.settings.AccentChoice.BLUE).first)
    }

    @Test fun `dark text and secondary stroke match the desktop`() {
        assertEquals(0xFFEAF0F7, Midnight.dark.text)
        assertEquals(0xFF8D98AD, Midnight.dark.textDim)
        assertEquals(0xFF2A3340, Midnight.dark.controlBorder)
    }

    @Test fun `contrast of black on white is 21`() {
        assertTrue(contrast(0xFF000000, 0xFFFFFFFF) in 20.9..21.1)
    }
}
