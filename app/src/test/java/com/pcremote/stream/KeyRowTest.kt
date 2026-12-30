package com.pcremote.stream

import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.performTouchInput
import com.pcremote.ui.theme.MidnightTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], application = android.app.Application::class, qualifiers = "w852dp-h393dp-land-xxhdpi")
class KeyRowTest {
    @get:Rule val rule = createComposeRule()
    private val sent = mutableListOf<KeyEvt>()
    private val bar = KeyboardBarModel()
    private var asked = 0

    private fun row(shown: Boolean = true) = rule.setContent {
        MidnightTheme(dark = true) { KeyRow(bar, { sent += it }, shown, { asked++ }, {}) }
    }

    @Test fun `a tap is one press`() {
        row()
        rule.onNodeWithContentDescription("Left").performTouchInput { down(center); advanceEventTime(60); up() }
        assertEquals(chord(listOf(0x25)), sent)
    }

    @Test fun `a held key repeats whole presses and stops with the finger`() {
        row()
        val left = rule.onNodeWithContentDescription("Left")
        left.performTouchInput { down(center) }
        rule.mainClock.advanceTimeBy(KEY_HOLD_MS + 10 * KEY_REPEAT_MS + 20)
        rule.waitForIdle()
        left.performTouchInput { up() }
        val presses = sent.size / 2
        assertTrue("$presses presses", presses in 8..12)
        assertEquals(List(presses) { chord(listOf(0x25)) }.flatten(), sent)
        rule.mainClock.advanceTimeBy(1000)
        assertEquals(presses * 2, sent.size)
    }

    @Test fun `a shift tapped first stays with the held arrow`() {
        row()
        bar.tap(Mod.SHIFT, 0)
        val right = rule.onNodeWithContentDescription("Right")
        right.performTouchInput { down(center) }
        rule.mainClock.advanceTimeBy(KEY_HOLD_MS + 4 * KEY_REPEAT_MS + 20)
        right.performTouchInput { up() }
        assertTrue(sent.size >= 12)
        sent.chunked(4).forEach { assertEquals(chord(listOf(0x10, 0x27)), it) }
        assertEquals(ModState.OFF, bar.state(Mod.SHIFT))
    }

    @Test fun `swiping the row presses nothing`() {
        row()
        rule.onNodeWithContentDescription("Left").performTouchInput { down(center); repeat(8) { moveBy(androidx.compose.ui.geometry.Offset(-20f, 0f)) }; up() }
        assertTrue(sent.isEmpty())
    }

    @Test fun `put away, its first key asks for the keyboard`() {
        row(shown = false)
        rule.onNodeWithContentDescription("Show keyboard").performTouchInput { down(center); up() }
        assertEquals(1, asked)
        assertTrue(sent.isEmpty())
    }
}
