package com.pcremote.stream

import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTouchInput
import com.pcremote.ui.theme.MidnightTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** Stats for nerds closes with a tap beside it unless it is pinned; pinned, taps go through it. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], application = android.app.Application::class, qualifiers = "w800dp-h360dp-land-xhdpi")
class PinnedStatsTest {
    @get:Rule val rule = createComposeRule()
    private var saved: Boolean? = null
    private var streamTaps = 0
    private val state = ToolbarState().apply {
        connected = true; showPerf = true; perfDetails = "1280 × 720   ·   60 fps"; delay = listOf("Network" to 3f)
    }

    private fun show(page: MenuPage?) = rule.setContent {
        MidnightTheme(dark = true) {
            Box(Modifier.fillMaxSize().pointerInput(Unit) { detectTapGestures { streamTaps++ } })
            StreamOverlay(state, object : ToolbarActions {
                override fun shortcut(s: Shortcut) {}
                override fun keyboard() {}
                override fun setTrackpad(on: Boolean) {}
                override fun disconnect() {}
                override fun keys(events: List<KeyEvt>) {}
                override fun selectDisplay(id: String) {}
                override fun setStatsPinned(on: Boolean) { saved = on }
            }, initialPage = page)
        }
    }

    private fun tapStream(x: Int, y: Int) {
        rule.onRoot().performTouchInput { down(androidx.compose.ui.geometry.Offset(x * density, y * density)); up() }
        rule.mainClock.advanceTimeBy(600)
        rule.waitForIdle()
    }

    @Test fun `unpinned stats close with a tap beside them`() {
        show(MenuPage.STATS)
        rule.onNodeWithText("Stats for nerds").assertIsDisplayed()
        tapStream(700, 300)
        rule.onNodeWithText("Stats for nerds").assertDoesNotExist()
    }

    @Test fun `pinned stats stay and let taps through`() {
        show(MenuPage.STATS)
        rule.onNodeWithContentDescription("Pin").performClick()
        assertTrue(state.statsPinned); assertEquals(true, saved)
        tapStream(700, 300)
        tapStream(100, 130) // on the panel itself
        assertEquals(2, streamTaps)
        rule.onNodeWithText("Stats for nerds").assertIsDisplayed()
        rule.runOnIdle { state.showPerf = false }
        rule.onNodeWithText("Stats for nerds").assertIsDisplayed()
        rule.onNodeWithContentDescription("Unpin").performClick()
        assertFalse(state.statsPinned); assertEquals(false, saved)
        rule.onNodeWithText("Stats for nerds").assertDoesNotExist()
    }
}
