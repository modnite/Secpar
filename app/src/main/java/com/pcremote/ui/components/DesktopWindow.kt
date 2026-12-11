package com.pcremote.ui.components

import android.content.res.Configuration
import androidx.compose.foundation.background
import androidx.compose.foundation.hoverable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsHoveredAsState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.composed
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.input.pointer.PointerEventType
import androidx.compose.ui.input.pointer.PointerIcon
import androidx.compose.ui.input.pointer.isSecondaryPressed
import androidx.compose.ui.input.pointer.isCtrlPressed
import androidx.compose.ui.input.pointer.isShiftPressed
import androidx.compose.ui.input.pointer.pointerHoverIcon
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalConfiguration
import com.pcremote.ui.theme.LocalMidnight
import com.pcremote.ui.theme.MidnightShapes

/**
 * Samsung DeX, Android desktop windowing, Chromebooks and tablets on a monitor: a window wide enough
 * for the desktop app's layout (tabs in the header, list beside the chosen computer, Settings with a
 * side list). A phone, even in landscape, keeps the phone layout.
 */
object DesktopWindow {
    /** The desktop layout from this width up. A phone in landscape is under it (about 700 to 830 dp). */
    const val WIDE_DP = 840
    /** In DeX or a desk dock the layout switches earlier, since the window is moved and sized with a mouse. */
    const val DESK_WIDE_DP = 720
    const val MIN_HEIGHT_DP = 420

    fun isWide(conf: Configuration): Boolean {
        if (conf.screenHeightDp < MIN_HEIGHT_DP) return false
        return conf.screenWidthDp >= WIDE_DP || (isDesk(conf) && conf.screenWidthDp >= DESK_WIDE_DP)
    }

    /** A window the user moves and sizes (DeX, desktop windowing, freeform), not a full-screen phone or tablet. */
    fun isFreeWindow(activity: android.app.Activity): Boolean =
        isDesk(activity.resources.configuration) || (activity.isInMultiWindowMode && !activity.isInPictureInPictureMode)

    /** DeX (Samsung's own flag) or Android's desk UI mode. */
    fun isDesk(conf: Configuration): Boolean =
        (conf.uiMode and Configuration.UI_MODE_TYPE_MASK) == Configuration.UI_MODE_TYPE_DESK || samsungDex(conf)

    private fun samsungDex(conf: Configuration): Boolean = runCatching {
        val cls = conf.javaClass
        cls.getField("semDesktopModeEnabled").getInt(conf) == cls.getField("SEM_DESKTOP_MODE_ENABLED").getInt(null)
    }.getOrDefault(false)
}

/** Whether this window gets the desktop layout. Follows resizes, since the activity handles them itself. */
@Composable
fun rememberWideWindow(): Boolean = DesktopWindow.isWide(LocalConfiguration.current)

/**
 * For a mouse: a hand over something clickable and a soft surface under the pointer, as the desktop
 * app's rows and tiles do. Touch never hovers, so phones look the same as before.
 */
fun Modifier.hoverSurface(shape: Shape = MidnightShapes.control, enabled: Boolean = true): Modifier = composed {
    if (!enabled) return@composed this
    val c = LocalMidnight.current
    val source = remember { MutableInteractionSource() }
    val hovered = source.collectIsHoveredAsState().value
    pointerHoverIcon(PointerIcon.Hand).hoverable(source)
        .then(if (hovered) Modifier.clip(shape).background(c.text.copy(alpha = 0.06f)) else Modifier)
}

/** A right click (or a two-finger click on a trackpad) opens [onSecondary], as a context menu would on the desktop. */
fun Modifier.onSecondaryClick(onSecondary: () -> Unit): Modifier = pointerInput(onSecondary) {
    awaitPointerEventScope {
        while (true) {
            val e = awaitPointerEvent(androidx.compose.ui.input.pointer.PointerEventPass.Initial)
            if (e.type == PointerEventType.Press && e.buttons.isSecondaryPressed) {
                e.changes.forEach { it.consume() }
                onSecondary()
            }
        }
    }
}

/**
 * Reports, on each mouse press, whether Ctrl or Shift was held: the click that follows picks a row
 * instead of opening it. Seen before the click handler, without consuming anything.
 */
fun Modifier.onPointerEvent(onPress: (picking: Boolean) -> Unit): Modifier = pointerInput(onPress) {
    awaitPointerEventScope {
        while (true) {
            val e = awaitPointerEvent(androidx.compose.ui.input.pointer.PointerEventPass.Initial)
            if (e.type == PointerEventType.Press) {
                val k = e.keyboardModifiers
                onPress(k.isCtrlPressed || k.isShiftPressed)
            }
        }
    }
}
