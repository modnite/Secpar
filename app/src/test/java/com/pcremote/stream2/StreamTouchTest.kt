package com.pcremote.stream2

import android.view.InputDevice
import android.view.MotionEvent
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.input.pointer.motionEventSpy
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performTouchInput
import com.pcremote.agent.Msg
import com.pcremote.modes.touchesTaken
import com.pcremote.stream.ZoomPan
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@OptIn(ExperimentalComposeUiApi::class)
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], application = android.app.Application::class, qualifiers = "w800dp-h400dp-land-mdpi")
class StreamTouchTest {
    @get:Rule val rule = createComposeRule()

    @Test fun aTouchTheSystemTookBackIsNotATap() {
        val lifted = mutableListOf<Boolean>()
        rule.setContent {
            Box(Modifier.fillMaxSize().pointerInput(Unit) {
                awaitPointerEventScope { while (true) { val e = awaitPointerEvent(); if (e.changes.none { it.pressed }) lifted += e.touchesTaken() } }
            })
        }
        rule.onRoot().performTouchInput { down(center); up() }
        rule.onRoot().performTouchInput { down(center); cancel() }
        rule.runOnIdle { assertEquals(listOf(false, true), lifted) }
    }

    @Test fun aTouchpadMovesThePointerAndScrolls() {
        val sent = mutableListOf<Msg>()
        lateinit var view: android.view.View
        rule.setContent {
            view = LocalView.current
            val pad = TouchpadWatch()
            Box(Modifier.fillMaxSize().motionEventSpy(pad::see).freeMouse(Rect(0f, 0f, 800f, 400f), ZoomPan(), DesktopInput { sent += it }, { true }, {}, {}, pad))
        }
        fun event(action: Int, x: Float, kind: Int = 0, dy: Float = 0f, source: Int = InputDevice.SOURCE_MOUSE): MotionEvent {
            val p = arrayOf(MotionEvent.PointerProperties().apply { id = 0; toolType = MotionEvent.TOOL_TYPE_FINGER })
            val c = arrayOf(MotionEvent.PointerCoords().apply { this.x = x; y = 200f; setAxisValue(MotionEvent.AXIS_GESTURE_SCROLL_Y_DISTANCE, dy) })
            val t = android.os.SystemClock.uptimeMillis()
            return MotionEvent.obtain(t, t, action, 1, p, c, 0, 0, 1f, 1f, 0, 0, source, 0, 0, kind)!!
        }
        rule.runOnIdle {
            view.dispatchGenericMotionEvent(event(MotionEvent.ACTION_HOVER_ENTER, 100f))
            view.dispatchGenericMotionEvent(event(MotionEvent.ACTION_HOVER_MOVE, 400f))
        }
        rule.runOnIdle { assertEquals(Msg.MousePos(0.5f, 0.5f), sent.last()); sent.clear() }
        val pad = TouchpadWatch()
        pad.see(event(MotionEvent.ACTION_MOVE, 400f, source = InputDevice.SOURCE_TOUCHSCREEN))
        assertFalse(pad.active)
        pad.see(event(MotionEvent.ACTION_HOVER_MOVE, 400f))
        assertTrue(pad.active)
        assertFalse(pad.gesture)
        pad.see(event(MotionEvent.ACTION_MOVE, 400f, MotionEvent.CLASSIFICATION_TWO_FINGER_SWIPE, 32f))
        assertTrue(pad.gesture)
        assertEquals(32f, pad.scrollY, 0f)
    }

    @Test fun smallScrollsAddUp() {
        val sent = mutableListOf<Msg>()
        val input = DesktopInput { sent += it }
        repeat(1000) { input.scroll(0f, 0.001f) }
        assertEquals(-120, sent.sumOf { (it as Msg.MouseScroll).run { dy } })
    }
}
