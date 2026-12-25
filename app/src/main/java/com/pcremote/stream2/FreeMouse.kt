package com.pcremote.stream2

import android.os.Build
import android.view.InputDevice
import android.view.MotionEvent
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.input.pointer.*
import androidx.compose.ui.unit.dp
import com.pcremote.stream.ZoomPan

/**
 * A laptop-style touchpad. Android 14 and later report it as a mouse whose tool is a finger, which
 * Compose takes for a touch: this reads each event first and says what it really is. Two fingers
 * arrive as one made-up finger with the scroll distance beside it.
 */
internal class TouchpadWatch {
    /** The event going out now is a touchpad's. */
    var active = false; private set
    /** It is a gesture of several fingers, not the pointer. */
    var gesture = false; private set
    var scrollX = 0f; private set
    var scrollY = 0f; private set

    fun see(e: MotionEvent) {
        active = e.isFromSource(InputDevice.SOURCE_MOUSE) && e.getToolType(0) == MotionEvent.TOOL_TYPE_FINGER
        gesture = false; scrollX = 0f; scrollY = 0f
        if (!active || Build.VERSION.SDK_INT < 34) return
        gesture = e.classification == MotionEvent.CLASSIFICATION_TWO_FINGER_SWIPE || e.classification == MotionEvent.CLASSIFICATION_PINCH ||
            e.classification == MULTI_FINGER_SWIPE
        if (e.classification != MotionEvent.CLASSIFICATION_TWO_FINGER_SWIPE || e.actionMasked != MotionEvent.ACTION_MOVE) return
        scrollX = e.getAxisValue(MotionEvent.AXIS_GESTURE_SCROLL_X_DISTANCE); scrollY = e.getAxisValue(MotionEvent.AXIS_GESTURE_SCROLL_Y_DISTANCE)
        for (i in 0 until e.historySize) {
            scrollX += e.getHistoricalAxisValue(MotionEvent.AXIS_GESTURE_SCROLL_X_DISTANCE, i)
            scrollY += e.getHistoricalAxisValue(MotionEvent.AXIS_GESTURE_SCROLL_Y_DISTANCE, i)
        }
    }

    private companion object { const val MULTI_FINGER_SWIPE = 4 } // hidden in MotionEvent
}

/** Part of the video hit target, never an Activity-wide interceptor. Android
 * widgets above it and windows outside it retain normal mouse behaviour. */
internal fun Modifier.freeMouse(
    bounds: Rect,
    zoom: ZoomPan,
    input: DesktopInput,
    enabled: () -> Boolean,
    inside: (Boolean) -> Unit,
    pressed: () -> Unit = {},
    pad: TouchpadWatch = TouchpadWatch(),
) = pointerInput(bounds, zoom, input) {
    val notch = 64.dp.toPx() // as far as one turn of a wheel scrolls a list
    try {
        awaitPointerEventScope {
            while (true) {
                val event=awaitPointerEvent()
                val mouse=event.changes.firstOrNull {it.type==PointerType.Mouse || pad.active} ?: continue
                val point=Offset(zoom.toStreamX(mouse.position.x),zoom.toStreamY(mouse.position.y))
                val b=event.buttons
                val pressed=b.isPrimaryPressed||b.isSecondaryPressed||b.isTertiaryPressed||b.isBackPressed||b.isForwardPressed
                // A drag that leaves the picture keeps hold (pinned to its edge) until the button is let go.
                val dragging=input.buttonsHeld && pressed
                if (!enabled() || bounds.isEmpty || (!dragging && (event.type==PointerEventType.Exit || !bounds.contains(point)))) {
                    inside(false);input.releaseMouse()
                    continue
                }
                inside(true)
                if (pad.gesture) {
                    if (pad.scrollX!=0f || pad.scrollY!=0f) input.scroll(pad.scrollX/notch,pad.scrollY/notch)
                    event.changes.forEach {it.consume()}
                    continue
                }
                if (event.type==PointerEventType.Press) pressed()
                val buttons=(if(b.isPrimaryPressed)MotionEvent.BUTTON_PRIMARY else 0) or
                    (if(b.isSecondaryPressed)MotionEvent.BUTTON_SECONDARY else 0) or
                    (if(b.isTertiaryPressed)MotionEvent.BUTTON_TERTIARY else 0) or
                    (if(b.isBackPressed)MotionEvent.BUTTON_BACK else 0) or
                    (if(b.isForwardPressed)MotionEvent.BUTTON_FORWARD else 0)
                input.absoluteMouse((point.x-bounds.left)/bounds.width,(point.y-bounds.top)/bounds.height,
                    buttons,mouse.scrollDelta.x,mouse.scrollDelta.y)
                event.changes.forEach {it.consume()}
            }
        }
    } finally { inside(false);input.releaseMouse() }
}
