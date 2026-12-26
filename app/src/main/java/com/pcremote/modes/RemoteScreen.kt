package com.pcremote.modes

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectVerticalDragGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.pointer.PointerEventType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChanged
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.unit.dp
import com.pcremote.R
import com.pcremote.stream.KeyboardPacket
import com.pcremote.agent.AgentState
import com.pcremote.agent.Msg
import com.pcremote.settings.SettingsModel
import com.pcremote.stream.KeyEvt
import com.pcremote.stream.KeyboardBarModel
import com.pcremote.stream.Mod
import com.pcremote.stream.ModState
import com.pcremote.stream.Shortcut
import com.pcremote.ui.theme.LocalMidnight
import com.pcremote.ui.theme.MidnightShapes
import com.pcremote.ui.theme.rememberHaptics
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** Keyboard-bar key events → agent `key` messages. */
fun KeyEvt.toMsg() = Msg.Key(keyMap.toInt() and 0xFF, direction == KeyboardPacket.KEY_DOWN)

private const val SENTINEL = "​​" // keeps backspace observable in an empty field

@Composable
fun RemoteScreen(pcId: String, onBack: () -> Unit) {
    val session = rememberAgentSession(pcId)
    ModeScaffold(R.string.pcr_mode_remote, session, onBack) { state ->
        val send: (Msg) -> Unit = remember(session) { { m: Msg -> session?.send(m); Unit } }
        PhysicalPadsEffect(send, session?.conn?.incoming, (state as? AgentState.Online)?.caps?.contains("pad") == true)
        RemoteBody(send)
    }
}

@Composable
private fun ColumnScope.RemoteBody(send: (Msg) -> Unit) {
    val c = LocalMidnight.current
    val ctx = androidx.compose.ui.platform.LocalContext.current
    val settings = remember { SettingsModel.get(ctx) }
    val haptics = rememberHaptics()
    val scope = rememberCoroutineScope()
    val slop = with(androidx.compose.ui.platform.LocalDensity.current) { FingerScroll.SLOP_DP * density }
    val model = remember { TrackpadModel(settings.pointerSpeed, settings.naturalScroll, slop, settings.smoothScroll) }
    val bar = remember { KeyboardBarModel() }
    var barTick by remember { mutableIntStateOf(0) }
    var keyboard by remember { mutableStateOf(false) }

    fun emit(msgs: List<Msg>) {
        msgs.forEach(send)
        if (msgs.any { it is Msg.MouseButton && it.down }) haptics.click()
    }

    // Trackpad surface + scroll strip
    Row(Modifier.weight(1f).fillMaxWidth().padding(16.dp, 8.dp)) {
        Box(
            Modifier.weight(1f).fillMaxHeight().clip(MidnightShapes.card).background(c.surface)
                .border(1.dp, c.border, MidnightShapes.card)
                .pointerInput(Unit) {
                    // Hold timer lives inside this gesture handler, so a handler reset can't leave the left button down
                    kotlinx.coroutines.coroutineScope {
                        val gestures = this
                        var holdJob: Job? = null
                        try {
                            awaitPointerEventScope {
                                while (true) {
                                    val e = awaitPointerEvent()
                                    if (e.type == PointerEventType.Exit) { holdJob?.cancel(); emit(model.cancel()); continue }
                                    if (e.touchesTaken()) { holdJob?.cancel(); emit(model.cancel()); continue }
                                    val t = e.changes.firstOrNull()?.uptimeMillis ?: 0L
                                    for (ch in e.changes) {
                                        val id = ch.id.value.toInt()
                                        when {
                                            ch.pressed && !ch.previousPressed -> {
                                                emit(model.down(id, ch.position.x, ch.position.y, t))
                                                holdJob?.cancel()
                                                holdJob = gestures.launch { delay(TrackpadModel.HOLD_MS); emit(model.hold(id, t + TrackpadModel.HOLD_MS)) }
                                            }
                                            ch.pressed && ch.positionChanged() -> {
                                                if ((ch.position - ch.previousPosition).getDistance() > 2f) holdJob?.cancel()
                                                emit(model.move(id, ch.position.x, ch.position.y, t))
                                            }
                                            !ch.pressed && ch.previousPressed -> { holdJob?.cancel(); emit(model.up(id, t)) }
                                        }
                                        ch.consume()
                                    }
                                }
                            }
                        } finally {
                            holdJob?.cancel()
                            emit(model.cancel())
                        }
                    }
                },
        ) {
            DotGrid()
            Text(stringResource(R.string.pcr_remote_hint), color = c.textDim.copy(alpha = 0.6f),
                style = MaterialTheme.typography.bodySmall, modifier = Modifier.align(Alignment.BottomCenter).padding(16.dp))
        }
        Spacer(Modifier.width(10.dp))
        // Scroll strip
        Box(
            Modifier.width(44.dp).fillMaxHeight().clip(MidnightShapes.pill).background(c.surfaceHigh)
                .pointerInput(Unit) {
                    var acc = 0f
                    detectVerticalDragGestures(onDragEnd = { acc = 0f }) { _, dy ->
                        acc += dy
                        while (kotlin.math.abs(acc) >= 24f) {
                            val notch = if (acc > 0) -120 else 120
                            send(Msg.MouseScroll(if (settings.naturalScroll) -notch else notch))
                            haptics.tick()
                            acc -= if (acc > 0) 24f else -24f
                        }
                    }
                },
            contentAlignment = Alignment.Center,
        ) { Icon(painterResource(R.drawable.lucide_chevrons_up_down), null, tint = c.textDim) }
    }

    // Click buttons
    Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp).height(56.dp), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        ClickPad(Modifier.weight(1f), "left", send)
        ClickPad(Modifier.weight(1f), "right", send)
    }
    Spacer(Modifier.height(10.dp))

    // Keys row
    @Suppress("UNUSED_EXPRESSION") barTick
    Row(
        Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(horizontal = 16.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        KeyCap(R.drawable.lucide_keyboard, active = keyboard) { keyboard = !keyboard }
        for (m in Mod.entries) {
            KeyCap(null, m.name.lowercase().replaceFirstChar { it.uppercase() }, state = bar.state(m)) {
                bar.tap(m, System.currentTimeMillis()); barTick++
            }
        }
        KeyCap(null, "Esc") { bar.key(0x1B).forEach { send(it.toMsg()) }; barTick++ }
        KeyCap(null, "Tab") { bar.key(0x09).forEach { send(it.toMsg()) }; barTick++ }
        KeyCap(R.drawable.lucide_arrow_left_right) { Shortcut.ALT_TAB.events().forEach { send(it.toMsg()) } }
        KeyCap(R.drawable.lucide_app_window) { Shortcut.WIN.events().forEach { send(it.toMsg()) } }
        KeyCap(R.drawable.lucide_chevron_left) { bar.key(0x25).forEach { send(it.toMsg()) }; barTick++ }
        KeyCap(R.drawable.lucide_chevron_up) { bar.key(0x26).forEach { send(it.toMsg()) }; barTick++ }
        KeyCap(R.drawable.lucide_chevron_down) { bar.key(0x28).forEach { send(it.toMsg()) }; barTick++ }
        KeyCap(R.drawable.lucide_chevron_right) { bar.key(0x27).forEach { send(it.toMsg()) }; barTick++ }
    }
    Spacer(Modifier.height(12.dp))
    AnimatedVisibility(keyboard) { TypingField(send, bar) { barTick++ } }
}

/** Invisible field that forwards soft-keyboard typing to the PC. */
@Composable
internal fun TypingField(send: (Msg) -> Unit, bar: KeyboardBarModel, overStream: Boolean = false, onBarChanged: () -> Unit) {
    val c = LocalMidnight.current
    val focus = remember { FocusRequester() }
    val kb = LocalSoftwareKeyboardController.current
    val empty = remember { TextFieldValue(SENTINEL, TextRange(SENTINEL.length)) }
    var value by remember { mutableStateOf(empty) }
    LaunchedEffect(Unit) { focus.requestFocus(); kb?.show() }
    fun key(vk: Int) { bar.key(vk).forEach { send(it.toMsg()) }; onBarChanged() }
    // Over a stream the phone's own keyboard has these keys already; the strip is for a hardware one.
    @OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)
    val bare = overStream && androidx.compose.foundation.layout.WindowInsets.isImeVisible
    Row(Modifier.fillMaxWidth().then(if (bare) Modifier else Modifier.background(c.surface.copy(alpha = if (overStream) 0.9f else 0f)).padding(horizontal = 16.dp, vertical = 8.dp)), verticalAlignment = Alignment.CenterVertically) {
        BasicTextField(
            value = value,
            onValueChange = { nv ->
                val (gone, typed) = typedChange(value.text, nv.text)
                val added = typed.replace("​", "")
                val chord = added.isNotEmpty() && bar.anyActive()
                repeat(gone) { key(0x08) }
                if (chord) added.forEach { ch -> charVk(ch)?.let(::key) ?: send(Msg.Text(ch.toString())) }
                else if (added.isNotEmpty()) send(Msg.Text(added))
                // A word the keyboard is still composing stays with it: clearing the field under it
                // restarts the keyboard on every letter and it could never build a Chinese or Korean one.
                value = if (nv.composition != null && !chord && nv.text.startsWith(SENTINEL)) nv else empty
            },
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Text, imeAction = ImeAction.Send, autoCorrectEnabled = false),
            keyboardActions = androidx.compose.foundation.text.KeyboardActions(onSend = { key(0x0D); value = empty }),
            modifier = Modifier.weight(1f).focusRequester(focus).height(1.dp),
        )
        if (bare) return@Row
        KeyCap(R.drawable.lucide_delete) { key(0x08); value = empty }
        Spacer(Modifier.width(8.dp))
        KeyCap(R.drawable.lucide_corner_down_left) { key(0x0D); value = empty }
    }
    if (!overStream) Text(stringResource(R.string.pcr_remote_typing), color = c.textDim, style = MaterialTheme.typography.bodySmall,
        modifier = Modifier.padding(horizontal = 16.dp))
}

/** Android took the touch back (a palm, a system gesture): Compose reports those fingers as lifted, already consumed. No tap. */
internal fun androidx.compose.ui.input.pointer.PointerEvent.touchesTaken() = changes.any { !it.pressed && it.previousPressed && it.isConsumed }

/** Letters/digits as virtual keys so sticky Ctrl/Alt combine with them (Ctrl+C, Alt+F4…). */
private fun charVk(ch: Char): Int? = when (ch) {
    in 'a'..'z' -> ch.uppercaseChar().code
    in 'A'..'Z', in '0'..'9' -> ch.code
    ' ' -> 0x20
    else -> null
}

@Composable
private fun ClickPad(modifier: Modifier, button: String, send: (Msg) -> Unit) {
    val c = LocalMidnight.current
    val haptics = rememberHaptics()
    Box(
        modifier.fillMaxHeight().clip(MidnightShapes.control).background(c.surfaceHigh)
            .pointerInput(Unit) {
                awaitPointerEventScope {
                    while (true) {
                        val e = awaitPointerEvent()
                        val ch = e.changes.first()
                        if (ch.pressed && !ch.previousPressed) { haptics.click(); send(Msg.MouseButton(button, true)) }
                        if (!ch.pressed && ch.previousPressed) send(Msg.MouseButton(button, false))
                        ch.consume()
                    }
                }
            },
        contentAlignment = Alignment.Center,
    ) { Text(stringResource(if (button == "left") R.string.pcr_click_left else R.string.pcr_click_right), color = c.textDim, style = MaterialTheme.typography.labelLarge) }
}

@Composable
private fun KeyCap(@androidx.annotation.DrawableRes icon: Int?, text: String? = null, active: Boolean = false, state: ModState = ModState.OFF, onClick: () -> Unit) {
    val c = LocalMidnight.current
    val haptics = rememberHaptics()
    val bg = when {
        state == ModState.LOCKED || active -> c.accent
        state == ModState.ONE_SHOT -> c.accent.copy(alpha = 0.3f)
        else -> c.surfaceHigh
    }
    val fg = if (state == ModState.LOCKED || active) c.onAccent else c.text
    Box(
        Modifier.height(44.dp).widthIn(min = 48.dp).clip(MidnightShapes.control).background(bg)
            .clickable { haptics.tick(); onClick() }.padding(horizontal = 12.dp),
        contentAlignment = Alignment.Center,
    ) {
        if (icon != null) Icon(painterResource(icon), text, tint = fg, modifier = Modifier.size(20.dp))
        else Text(text ?: "", color = fg, style = MaterialTheme.typography.labelLarge)
    }
}

@Composable
private fun DotGrid() {
    val c = LocalMidnight.current
    Canvas(Modifier.fillMaxSize()) {
        val step = 28.dp.toPx()
        var y = step
        while (y < size.height) {
            var x = step
            while (x < size.width) { drawCircle(c.border, 1.5.dp.toPx(), Offset(x, y)); x += step }
            y += step
        }
    }
}
