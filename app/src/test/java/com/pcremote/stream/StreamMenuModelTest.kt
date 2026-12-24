package com.pcremote.stream

import com.pcremote.stream2.RESIZE_UNSUPPORTED
import com.pcremote.ui.theme.MenuTokens
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class StreamMenuModelTest {
    @Test fun `main page order with every optional row`() {
        assertEquals(
            listOf("Mute audio", "Keyboard", "Trackpad", "Picture in picture", "Resolution", "Switch display",
                "Stats for nerds", "Disconnect"),
            StreamMenuModel.mainRows(canPip = true, displayCount = 2).map { it.label })
    }

    @Test fun `picture in picture and switch display are optional`() {
        val rows = StreamMenuModel.mainRows(canPip = false, displayCount = 1)
        assertFalse(MenuRow.PICTURE_IN_PICTURE in rows)
        assertFalse(MenuRow.SWITCH_DISPLAY in rows)
        assertEquals(MenuRow.DISCONNECT, rows.last())
        assertTrue(MenuRow.SWITCH_DISPLAY in StreamMenuModel.mainRows(false, 2))
        assertFalse(MenuRow.SWITCH_DISPLAY in StreamMenuModel.mainRows(false, 0))
    }

    @Test fun `mute comes first and only with audio on`() {
        assertEquals(MenuRow.MUTE, StreamMenuModel.mainRows(true, 3).first())
        assertFalse(MenuRow.MUTE in StreamMenuModel.mainRows(true, 3, audioOn = false))
    }

    @Test fun `microphone follows mute only when the computer offers it`() {
        assertFalse(MenuRow.MICROPHONE in StreamMenuModel.mainRows(true, 1))
        val rows = StreamMenuModel.mainRows(true, 1, mic = true)
        assertEquals(listOf(MenuRow.MUTE, MenuRow.MICROPHONE), rows.take(2))
        assertEquals(MenuRow.MICROPHONE, StreamMenuModel.mainRows(true, 1, audioOn = false, mic = true).first())
    }

    @Test fun `back row title is the label of the row that opened the page`() {
        assertEquals("Switch display", StreamMenuModel.backTitle(MenuPage.DISPLAYS))
        assertEquals("Resolution", StreamMenuModel.backTitle(MenuPage.RESOLUTION))
        assertEquals("Stats for nerds", StreamMenuModel.backTitle(MenuPage.STATS))
    }

    @Test fun `back goes up one level and a pick returns to the main page`() {
        for (p in listOf(MenuPage.DISPLAYS, MenuPage.RESOLUTION, MenuPage.STATS))
            assertEquals(MenuPage.MAIN, StreamMenuModel.backTarget(p))
        assertEquals(MenuPage.MAIN, StreamMenuModel.pageAfterPick())
    }

    @Test fun `disconnect shows its shortcut`() {
        assertEquals("Ctrl+Alt+Q", StreamMenuModel.DISCONNECT_HINT)
        assertEquals(StreamMenuModel.DISCONNECT_HINT, com.pcremote.stream2.EscapeKeys.CTRL_ALT.chord('Q'))
    }

    @Test fun `low screens pack the stats onto fewer lines`() {
        assertEquals("1280 × 720 · 60 fps · Direct\n18.4 Mbps", StreamMenuModel.pack("1280 × 720   ·   60 fps   ·   Direct   ·   18.4 Mbps", 28))
        assertEquals("", StreamMenuModel.pack(""))
    }

    @Test fun `strip waits for stats and the notice wins`() {
        assertEquals("Waiting for stats", StreamMenuModel.stripText(false, RESIZE_UNSUPPORTED, ""))
        assertEquals("1280 × 720", StreamMenuModel.stripText(false, RESIZE_UNSUPPORTED, "1280 × 720"))
        assertEquals(RESIZE_UNSUPPORTED, StreamMenuModel.stripText(true, RESIZE_UNSUPPORTED, "1280 × 720"))
    }

    @Test fun `audio page text`() {
        assertEquals("Host audio is off in settings", StreamMenuModel.audioBody(false, "Output: x"))
        assertEquals("Output: x", StreamMenuModel.audioBody(true, "Output: x"))
        assertEquals("Copy details", StreamMenuModel.AUDIO_COPY_DETAILS)
        assertEquals("Reopen output", StreamMenuModel.AUDIO_REOPEN)
    }

    @Test fun `panel sits 60 across and 12 down, or 60 down under the open bar`() {
        assertEquals(60, MenuTokens.PANEL_X)
        assertEquals(12, StreamMenuModel.panelTop(false))
        assertEquals(60, StreamMenuModel.panelTop(true))
    }

    @Test fun `geometry matches the desktop menu`() {
        assertEquals(40, MenuTokens.BUTTON); assertEquals(24, MenuTokens.LOGO)
        assertEquals(266, MenuTokens.PANEL_WIDTH); assertEquals(8, MenuTokens.PANEL_PADDING)
        assertEquals(16, MenuTokens.PANEL_RADIUS); assertEquals(6, MenuTokens.ROW_RADIUS)
        assertEquals(34, MenuTokens.ROW_HEIGHT); assertEquals(20, MenuTokens.ICON)
        assertEquals(28, MenuTokens.STRIP_HEIGHT)
        // icon at x+9, label at x+39: 10 between them; panel content is 250 wide
        assertEquals(10, MenuTokens.LABEL_X - MenuTokens.ICON_X - MenuTokens.ICON)
        assertEquals(250, MenuTokens.PANEL_WIDTH - 2 * MenuTokens.PANEL_PADDING)
        // a check or chevron is 18 wide, centred 15 from the right edge: 6 from the edge, 6 clear of the value
        assertEquals(6, MenuTokens.TRAILING_CENTRE - MenuTokens.TRAILING_ICON / 2)
        assertEquals(6, MenuTokens.VALUE_END_WITH_TRAILING - MenuTokens.TRAILING_ICON - (MenuTokens.TRAILING_CENTRE - MenuTokens.TRAILING_ICON / 2))
        // footer text starts 17 from the panel edge, in line with the icons (8 padding + 9)
        assertEquals(MenuTokens.FOOTER_X, MenuTokens.PANEL_PADDING + MenuTokens.ICON_X)
    }

    @Test fun `colours are the desktop menu colours`() {
        assertEquals(0xF80F141B, MenuTokens.FILL)
        assertEquals(248L, MenuTokens.FILL ushr 24)
        assertEquals(0x960B0E13, MenuTokens.BUTTON_FILL)
        assertEquals(0xF2090C10, MenuTokens.STRIP_FILL)
        assertEquals(0xFF232C39, MenuTokens.LINE)
        assertEquals(0x96313B49, MenuTokens.BUTTON_LINE)
        assertEquals(0xFFE9EBEDL, MenuTokens.TEXT)
        assertEquals(0xFF94999EL, MenuTokens.MUTED)
        assertEquals(0xFFF2695EL, MenuTokens.DANGER)
        assertEquals(0xFF0AFFB6L, MenuTokens.CHECK)
        assertEquals(12, MenuTokens.ROW_PRESSED_ALPHA); assertEquals(23, MenuTokens.DIVIDER_ALPHA)
    }
}
