package com.pcremote.stream

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.waitForUpOrCancellation
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.PointerEventTimeoutCancellationException
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.pcremote.R
import com.pcremote.ui.theme.LocalMidnight
import com.pcremote.ui.theme.rememberHaptics

/** How long a key in the row is held before it repeats, and how often after that. */
internal const val KEY_HOLD_MS = 400L
internal const val KEY_REPEAT_MS = 45L

/**
 * The keys a phone's keyboard lacks, in one row above it. With the keyboard put away the row stays at
 * the bottom with Backspace and Enter, and its first key brings the keyboard back.
 */
@Composable
internal fun KeyRow(bar: KeyboardBarModel, keys: (List<KeyEvt>) -> Unit, keyboardShown: Boolean,
                    onKeyboard: () -> Unit, onClose: (() -> Unit)?, modifier: Modifier = Modifier) {
    val c = LocalMidnight.current
    var fn by remember { mutableStateOf(false) }
    val shape = RoundedCornerShape(50)

    @Composable
    fun Key(vk: Int, name: String, icon: Int? = null) = Cap(name, icon, repeats = true, press = { bar.key(vk).also(keys) }, again = keys)
    @Composable
    fun Sticky(m: Mod, name: String, icon: Int? = null) = Cap(name, icon, state = bar.state(m)) { bar.tap(m, System.currentTimeMillis()); emptyList() }
    @Composable
    fun Line() = Box(Modifier.padding(horizontal = 4.dp).width(1.dp).height(20.dp).background(c.border))

    Row(modifier.height(44.dp).clip(shape).background(c.surface.copy(alpha = 0.9f)).border(1.dp, c.border, shape).padding(horizontal = 4.dp),
        verticalAlignment = Alignment.CenterVertically) {
        if (!keyboardShown) { Cap("Show keyboard", R.drawable.lucide_keyboard) { onKeyboard(); emptyList() }; Line() }
        Row(Modifier.weight(1f, fill = false).horizontalScroll(rememberScrollState()), verticalAlignment = Alignment.CenterVertically) {
            Key(0x1B, "Esc")
            Key(0x09, "Tab")
            Sticky(Mod.CTRL, "Ctrl")
            Sticky(Mod.SHIFT, "Shift")
            Sticky(Mod.ALT, "Alt")
            Sticky(Mod.WIN, "Windows key", R.drawable.lucide_app_window)
            Cap("Fn", state = if (fn) ModState.ONE_SHOT else ModState.OFF) { fn = !fn; emptyList() }
            Line()
            if (fn) for (i in 1..12) Key(0x6F + i, "F$i")
            else {
                Key(0x25, "Left", R.drawable.lucide_arrow_left)
                Key(0x26, "Up", R.drawable.lucide_arrow_up)
                Key(0x28, "Down", R.drawable.lucide_arrow_down)
                Key(0x27, "Right", R.drawable.lucide_arrow_right)
                Line()
                if (!keyboardShown) {
                    Key(0x08, "Backspace", R.drawable.lucide_delete)
                    Key(0x0D, "Enter", R.drawable.lucide_corner_down_left)
                }
                Key(0x2E, "Del")
                Key(0x24, "Home")
                Key(0x23, "End")
                Key(0x21, "PgUp")
                Key(0x22, "PgDn")
            }
        }
        if (onClose != null) { Line(); Cap("Close keyboard", R.drawable.lucide_x) { onClose(); emptyList() } }
    }
}

/**
 * One key. A tap presses it when the finger lifts, so swiping the row presses nothing. Held, a key that
 * [repeats] is pressed over and over: whole presses, never one left down on the computer.
 */
@Composable
private fun Cap(name: String, icon: Int? = null, state: ModState = ModState.OFF, repeats: Boolean = false,
                again: (List<KeyEvt>) -> Unit = {}, press: () -> List<KeyEvt>) {
    val c = LocalMidnight.current
    val haptics = rememberHaptics()
    var down by remember { mutableStateOf(false) }
    val pressNow by rememberUpdatedState(press)
    val againNow by rememberUpdatedState(again)
    val fill = when {
        state == ModState.LOCKED -> c.accent
        state == ModState.ONE_SHOT -> c.accent.copy(alpha = 0.22f)
        down -> c.surfaceHigh
        else -> Color.Transparent
    }
    val ink = when (state) { ModState.LOCKED -> c.onAccent; ModState.ONE_SHOT -> c.accent; ModState.OFF -> c.text }
    Box(Modifier.fillMaxHeight().widthIn(min = 40.dp)
        .semantics(mergeDescendants = true) { role = Role.Button; contentDescription = name; onClick { pressNow(); true } }
        .pointerInput(repeats) {
            awaitEachGesture {
                awaitFirstDown()
                down = true
                try {
                    val up = try { withTimeout(if (repeats) KEY_HOLD_MS else Long.MAX_VALUE / 2) { waitForUpOrCancellation() } }
                    catch (_: PointerEventTimeoutCancellationException) {
                        haptics.tick()
                        // The same keys each time: a Shift tapped before it stays with the held arrow.
                        val held = pressNow()
                        while (true) {
                            try { withTimeout(KEY_REPEAT_MS) { waitForUpOrCancellation() }; break }
                            catch (_: PointerEventTimeoutCancellationException) { againNow(held) }
                        }
                        null
                    }
                    if (up != null) { up.consume(); haptics.tick(); pressNow() }
                } finally { down = false }
            }
        }, contentAlignment = Alignment.Center) {
        Box(Modifier.padding(horizontal = 1.dp).height(34.dp).widthIn(min = 38.dp).clip(RoundedCornerShape(50)).background(fill).padding(horizontal = 9.dp), contentAlignment = Alignment.Center) {
            if (icon != null) Icon(painterResource(icon), null, Modifier.size(17.dp), tint = ink)
            else Text(name, color = ink, fontSize = 13.sp, fontWeight = FontWeight.Medium, maxLines = 1, softWrap = false)
        }
    }
}
