package com.pcremote.modes

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.detectVerticalDragGestures
import androidx.compose.foundation.layout.*
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.pointer.PointerEventType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChanged
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import com.pcremote.R
import com.pcremote.stream.KeyboardPacket
import com.pcremote.agent.AgentState
import com.pcremote.agent.Msg
import com.pcremote.settings.SettingsModel
import com.pcremote.stream.KeyEvt
import com.pcremote.stream.KeyboardBarModel
import com.pcremote.ui.theme.LocalMidnight
import com.pcremote.ui.theme.MidnightShapes
import com.pcremote.ui.theme.rememberHaptics
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** Keyboard-bar key events → agent `key` messages. */
fun KeyEvt.toMsg() = Msg.Key(keyMap.toInt() and 0xFF, direction == KeyboardPacket.KEY_DOWN)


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
internal fun ColumnScope.RemoteBody(send: (Msg) -> Unit) {
    val c = LocalMidnight.current
    val ctx = androidx.compose.ui.platform.LocalContext.current
    val settings = remember { SettingsModel.get(ctx) }
    val haptics = rememberHaptics()
    val scope = rememberCoroutineScope()
    val slop = with(androidx.compose.ui.platform.LocalDensity.current) { FingerScroll.SLOP_DP * density }
    val model = remember { TrackpadModel(settings.pointerSpeed, settings.naturalScroll, slop, settings.smoothScroll) }
    val bar = remember { KeyboardBarModel() }
    val desktop = remember { com.pcremote.stream2.DesktopInput(send) }
    var ask by remember { mutableIntStateOf(0) }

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

    @OptIn(ExperimentalLayoutApi::class)
    val shown = WindowInsets.isImeVisible
    Box(Modifier.fillMaxWidth().imePadding().padding(horizontal = 16.dp).padding(bottom = 12.dp), contentAlignment = Alignment.Center) {
        com.pcremote.stream.KeyRow(bar, { it.forEach { k -> send(k.toMsg()) } }, shown, onKeyboard = { ask++ }, onClose = null)
        if (ask > 0) KeyInput(send, bar, ask, desktop)
    }
}

/** Android took the touch back (a palm, a system gesture): Compose reports those fingers as lifted, already consumed. No tap. */
internal fun androidx.compose.ui.input.pointer.PointerEvent.touchesTaken() = changes.any { !it.pressed && it.previousPressed && it.isConsumed }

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
