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
        // Presets, then picked colours from the hard cases (the desktop test uses the same list).
        val picks = listOf(0xFF000000, 0xFFFFFFFF, 0xFFFF0000, 0xFF00FF00, 0xFF0000FF, 0xFFFFFF00, 0xFF808080, 0xFF141E3C, 0xFF0AFFB6, 0xFFC800C8)
        val looks = com.pcremote.settings.AccentChoice.entries.map { it to Accents.CUSTOM_DEFAULT } +
            picks.map { com.pcremote.settings.AccentChoice.CUSTOM to it }
        for ((a, custom) in looks) for (dark in listOf(true, false)) for (oled in listOf(true, false)) {
            val p = Midnight.palette(dark, oled, a, custom)
            assertTrue("$a $custom ink", contrast(p.onAccent, p.accent) >= 4.5)
            // The accent is also text and outlines on the page and on cards.
            assertTrue("$a $custom on bg", contrast(p.accent, p.bg) >= 4.5)
            assertTrue("$a $custom on cards", contrast(p.accent, p.surface) >= 4.5)
        }
    }

    @Test fun `a picked colour that reads is kept`() {
        assertEquals(0xFF0AFFB6, Accents.readable(0xFF0AFFB6, dark = true).first)
        // Black on a dark page is lifted to a readable grey; the desktop lands on the same value.
        val lifted = Accents.readable(0xFF000000, dark = true).first
        assertTrue(contrast(lifted, 0xFF0F141B) >= 4.5)
    }

    @Test fun `accents match the desktop`() {
        assertEquals(0xFF0AFFB6 to 0xFF04110C, Accents.dark(com.pcremote.settings.AccentChoice.MINT))
        assertEquals(0xFF60A5FA, Accents.dark(com.pcremote.settings.AccentChoice.BLUE).first)
        assertEquals(0xFF1D4ED8, Accents.light(com.pcremote.settings.AccentChoice.BLUE).first)
        assertEquals(0xFFFACC15, Accents.dark(com.pcremote.settings.AccentChoice.GOLD).first)
        assertEquals(0xFFB91C1C, Accents.light(com.pcremote.settings.AccentChoice.RED).first)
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
