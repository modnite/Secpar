package com.pcremote.ui.theme

import kotlin.math.max
import kotlin.math.min
import kotlin.math.pow

/** Midnight design tokens as ARGB longs, so they're testable without Compose. */
data class Palette(
    val bg: Long,
    val surface: Long,
    val surfaceHigh: Long,
    val border: Long,
    val accent: Long,
    val accent2: Long,
    val onAccent: Long,
    val ok: Long,
    val warn: Long,
    val bad: Long,
    val text: Long,
    val textDim: Long,
    /** Stroke of secondary buttons and other raised controls (the card border is quieter). */
    val controlBorder: Long = 0xFF414D5E,
)

/** Flat tonal surfaces with the Secpar mint/orange accent palette. */
object Midnight {
    val dark = Palette(
        bg = 0xFF06080B, surface = 0xFF0F141B, surfaceHigh = 0xFF161D27, border = 0xFF232C39,
        accent = 0xFF0AFFB6, accent2 = 0xFFD95400, onAccent = 0xFF04110C,
        ok = 0xFF34D399, warn = 0xFFFBBF24, bad = 0xFFF87171,
        text = 0xFFEAF0F7, textDim = 0xFF8D98AD, controlBorder = 0xFF2A3340,
    )
    val light = Palette(
        bg = 0xFFF3F5FA, surface = 0xFFFFFFFF, surfaceHigh = 0xFFE9EDF5, border = 0x1A05070C,
        accent = 0xFF006B4F, accent2 = 0xFFA94000, onAccent = 0xFFFFFFFF,
        ok = 0xFF0F8A5F, warn = 0xFFA16207, bad = 0xFFC2334A,
        text = 0xFF0B0F1A, textDim = 0xFF566077, controlBorder = 0x3305070C,
    )
    /** True black for OLED screens, the desktop's OLED look. */
    val oled = Palette(
        bg = 0xFF000000, surface = 0xFF0A0C0F, surfaceHigh = 0xFF13171D, border = 0xFF1C2129,
        accent = 0xFF0AFFB6, accent2 = 0xFFD95400, onAccent = 0xFF04110C,
        ok = 0xFF34D399, warn = 0xFFFBBF24, bad = 0xFFF87171,
        text = 0xFFEAF0F7, textDim = 0xFF8D98AD, controlBorder = 0xFF262C36,
    )

    /** The look for a theme and accent. `dark` false is Light; `oled` picks true black. */
    fun palette(dark: Boolean, oled: Boolean, accent: com.pcremote.settings.AccentChoice, custom: Long = Accents.CUSTOM_DEFAULT): Palette {
        val base = if (!dark) Midnight.light else if (oled) Midnight.oled else Midnight.dark
        val (a, on) = if (dark) Accents.dark(accent, custom) else Accents.light(accent, custom)
        return base.copy(accent = a, onAccent = on)
    }
}

/** The accents, the same numbers as the desktop (design::Accent). ARGB accent and the ink on it. */
object Accents {
    const val CUSTOM_DEFAULT = 0xFF0AFFB6
    fun dark(a: com.pcremote.settings.AccentChoice, custom: Long = CUSTOM_DEFAULT): Pair<Long, Long> = when (a) {
        com.pcremote.settings.AccentChoice.MINT -> 0xFF0AFFB6 to 0xFF04110C
        com.pcremote.settings.AccentChoice.BLUE -> 0xFF60A5FA to 0xFF030E20
        com.pcremote.settings.AccentChoice.VIOLET -> 0xFFA78BFA to 0xFF120828
        com.pcremote.settings.AccentChoice.PINK -> 0xFFF472B6 to 0xFF280618
        com.pcremote.settings.AccentChoice.ORANGE -> 0xFFFB923C to 0xFF240E02
        com.pcremote.settings.AccentChoice.CYAN -> 0xFF22D3EE to 0xFF031A20
        com.pcremote.settings.AccentChoice.LIME -> 0xFFA3E635 to 0xFF142004
        com.pcremote.settings.AccentChoice.GOLD -> 0xFFFACC15 to 0xFF211A02
        com.pcremote.settings.AccentChoice.RED -> 0xFFF87171 to 0xFF2A0707
        com.pcremote.settings.AccentChoice.CUSTOM -> readable(custom, dark = true)
    }
    fun light(a: com.pcremote.settings.AccentChoice, custom: Long = CUSTOM_DEFAULT): Pair<Long, Long> {
        if (a == com.pcremote.settings.AccentChoice.CUSTOM) return readable(custom, dark = false)
        return lightPreset(a) to 0xFFFFFFFF
    }
    private fun lightPreset(a: com.pcremote.settings.AccentChoice): Long = when (a) {
        com.pcremote.settings.AccentChoice.MINT -> 0xFF006B4F
        com.pcremote.settings.AccentChoice.BLUE -> 0xFF1D4ED8
        com.pcremote.settings.AccentChoice.VIOLET -> 0xFF6D28D9
        com.pcremote.settings.AccentChoice.PINK -> 0xFFBE185D
        com.pcremote.settings.AccentChoice.ORANGE -> 0xFFC2410C
        com.pcremote.settings.AccentChoice.CYAN -> 0xFF0E7490
        com.pcremote.settings.AccentChoice.LIME -> 0xFF4D7C0F
        com.pcremote.settings.AccentChoice.GOLD -> 0xFF92400E
        com.pcremote.settings.AccentChoice.RED -> 0xFFB91C1C
        com.pcremote.settings.AccentChoice.CUSTOM -> CUSTOM_DEFAULT
    }

    private fun mix(a: Long, b: Long, t: Double): Long {
        fun ch(shift: Int): Long {
            val x = (a shr shift) and 0xFF; val y = (b shr shift) and 0xFF
            return Math.round(x + (y - x) * t) and 0xFF
        }
        return 0xFF000000 or (ch(16) shl 16) or (ch(8) shl 8) or ch(0)
    }

    /**
     * A picked colour made readable, the desktop's design::readable step for step: on a dark page
     * lifted toward white until it reads on the cards (4.5:1), on a light page taken toward black
     * until it reads on the page and holds white text.
     */
    fun readable(colour: Long, dark: Boolean): Pair<Long, Long> {
        val page = if (dark) 0xFF0F141B else 0xFFF3F5FA
        val toward = if (dark) 0xFFFFFFFF else 0xFF000000
        var c = mix(colour, toward, 0.0)
        for (step in 1..20) {
            if (contrast(c, page) >= 4.5) break
            c = mix(colour, toward, step * 0.05)
        }
        return if (dark) c to mix(c, 0xFF000000, 0.9) else c to 0xFFFFFFFF
    }
}

/**
 * The stream menu floats over the video, so it keeps one look in every theme. Same numbers as the
 * desktop menu (desktop/src/stream_menu.rs). Colours are ARGB longs; sizes are dp.
 */
object MenuTokens {
    const val TEXT = 0xFFE9EBED
    const val MUTED = 0xFF94999E
    const val DANGER = 0xFFF2695E
    const val CHECK = 0xFF0AFFB6
    /** rgba(15,20,27,248): the panel, as the desktop stream menu. */
    const val FILL = 0xF80F141B
    /** rgba(11,14,19,150): the Secpar button, as the desktop. */
    const val BUTTON_FILL = 0x960B0E13
    /** rgba(9,12,16,242): the stats strip, as the desktop bar. */
    const val STRIP_FILL = 0xF2090C10
    /** rgb(35,44,57): the thin outline of the bar and the panel (desktop LINE). */
    const val LINE = 0xFF232C39
    /** rgba(49,59,73,150): the button's outline. */
    const val BUTTON_LINE = 0x96313B49
    /** White at alpha 12 / 255: pressed or hovered row. */
    const val ROW_PRESSED_ALPHA = 12
    /** White at alpha 23 / 255: dividers. */
    const val DIVIDER_ALPHA = 23

    const val BUTTON = 40
    const val LOGO = 24
    const val BUTTON_MARGIN = 12
    const val PANEL_X = 60
    const val PANEL_Y = 12
    const val PANEL_Y_WITH_STRIP = 60
    // The desktop stream menu: 250 wide inside an 8 margin, corners of 16, hovered rows rounded 6.
    const val PANEL_WIDTH = 266
    const val PANEL_PADDING = 8
    const val PANEL_RADIUS = 16
    const val BUTTON_RADIUS = 6
    const val ROW_HEIGHT = 34
    const val ROW_RADIUS = 6
    const val ICON = 20
    const val ICON_X = 9
    const val LABEL_X = 39
    const val TRAILING_ICON = 18
    /** Distance from the row's right edge to the centre of a check or chevron. */
    const val TRAILING_CENTRE = 15
    /** Distance from the row's right edge to the end of a value that sits before a check or chevron. */
    const val VALUE_END_WITH_TRAILING = 30
    /** Distance from the row's right edge to the end of a value with nothing after it. */
    const val VALUE_END = 12
    const val DIVIDER_GAP = 5
    const val FOOTER_SIZE = 10
    const val FOOTER_X = 17
    const val FOOTER_TOP = 5
    const val STRIP_HEIGHT = 28
}

private fun channel(c: Long, shift: Int): Double {
    val v = ((c shr shift) and 0xFF) / 255.0
    return if (v <= 0.03928) v / 12.92 else ((v + 0.055) / 1.055).pow(2.4)
}

private fun luminance(c: Long) = 0.2126 * channel(c, 16) + 0.7152 * channel(c, 8) + 0.0722 * channel(c, 0)

/** WCAG 2 contrast ratio between two opaque ARGB colours. */
fun contrast(a: Long, b: Long): Double {
    val la = luminance(a); val lb = luminance(b)
    return (max(la, lb) + 0.05) / (min(la, lb) + 0.05)
}
