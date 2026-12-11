package com.pcremote.stream

import androidx.compose.animation.*
import androidx.activity.compose.BackHandler
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.foundation.background
import androidx.compose.foundation.Image
import androidx.compose.foundation.clickable
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.hoverable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsHoveredAsState
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.zIndex
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.pcremote.R
import com.pcremote.stream2.RESIZE_UNSUPPORTED
import com.pcremote.stream2.STREAM_SIZES
import com.pcremote.stream2.sizeLabel
import com.pcremote.ui.components.GhostButton
import com.pcremote.ui.components.PrimaryButton
import com.pcremote.ui.components.StatusDot
import com.pcremote.ui.theme.LocalMidnight
import com.pcremote.ui.theme.MenuColors
import com.pcremote.ui.theme.MenuTokens
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import com.pcremote.ui.theme.MidnightShapes
import com.pcremote.ui.theme.rememberHaptics

private const val VK_TAB = 0x09
private const val VK_ESC = 0x1B
private const val VK_LEFT = 0x25
private const val VK_UP = 0x26
private const val VK_RIGHT = 0x27
private const val VK_DOWN = 0x28
private const val VK_DELETE = 0x2E
private const val VK_HOME = 0x24
private const val VK_END = 0x23
private const val VK_PGUP = 0x21
private const val VK_PGDN = 0x22
private const val VK_F1 = 0x70

@Composable
private fun glass() = LocalMidnight.current.surface.copy(alpha = 0.86f)

@Composable
internal fun StreamOverlay(state: ToolbarState, a: ToolbarActions, onLocalUi: (Boolean) -> Unit = {}) {
    var panel by remember { mutableStateOf(false) }
    BackHandler(enabled = panel) { panel = false }
    DisposableEffect(panel, state.keyboardOpen) {
        onLocalUi(panel || state.keyboardOpen)
        onDispose { }
    }
    BoxWithConstraints(Modifier.fillMaxSize().safeDrawingPadding()) {
        AnimatedVisibility(state.connecting != null, enter = fadeIn(), exit = fadeOut()) {
            Connecting(state.pcName, state.connecting.orEmpty(), a::disconnect)
        }
        if (!state.connected) return@BoxWithConstraints
        LaunchedEffect(state.buttonHidden) { if (state.buttonHidden) panel = false }
        // With a TV remote or keyboard the floating button holds focus whenever the menu is closed:
        // the arrows go to the computer then (a remote's arrows count as a controller's D-pad), so
        // focus could never reach it, and select opens the menu from anywhere in the stream.
        val button = remember { FocusRequester() }
        val keys = LocalInputModeManager.current.inputMode == InputMode.Keyboard
        // Not while the typing field is open: the phone keyboard sends Enter and Backspace as key
        // events, which switch Compose to keyboard mode, and the button would take focus from the field.
        LaunchedEffect(panel, keys, state.buttonHidden, state.keyboardOpen) {
            if (keys && !panel && !state.buttonHidden && !state.keyboardOpen) { withFrameNanos { }; runCatching { button.requestFocus() } }
        }
        val strip = state.showPerf || state.resizeNotice
        // The floating logo button opens into the stream bar and the bar folds back into it, as on
        // the desktop (owner, 2026-12-11). The bar's computer chip opens the menu.
        StreamBar(state, a, open = strip, showLogo = !state.buttonHidden, maxWidth = maxWidth - 24.dp,
            modifier = Modifier.align(Alignment.TopStart).zIndex(2f).padding(MenuTokens.BUTTON_MARGIN.dp),
            logoFocus = button, menuOpen = panel, toggleMenu = { panel = !panel })
        AnimatedVisibility(state.keyboardOpen, Modifier.align(Alignment.TopCenter).padding(top = 56.dp),
            enter = slideInVertically { -it } + fadeIn(), exit = slideOutVertically { -it } + fadeOut()) {
            KeyboardBar(state, a)
        }
        // Scrim + side panel
        AnimatedVisibility(panel, enter = fadeIn(), exit = fadeOut()) {
            Box(Modifier.fillMaxSize().background(Color.Transparent)
                .pointerInput(Unit) { detectTapGestures { panel = false } })
        }
        val wide = maxWidth >= 320.dp
        val top = if (wide) StreamMenuModel.panelTop(strip).dp else 64.dp
        AnimatedVisibility(panel, Modifier.align(Alignment.TopStart).padding(start = if (wide) MenuTokens.PANEL_X.dp else 12.dp, top = top, end = 12.dp, bottom = 12.dp),
            enter = fadeIn(), exit = fadeOut()) {
            EdgePanel(state, a, Modifier.heightIn(max = (maxHeight - top - 12.dp).coerceAtLeast(120.dp))) { panel = false }
        }

    }
}

@Composable
private fun StreamBar(state: ToolbarState, a: ToolbarActions, open: Boolean, showLogo: Boolean, maxWidth: androidx.compose.ui.unit.Dp,
                      modifier: Modifier, logoFocus: FocusRequester, menuOpen: Boolean, toggleMenu: () -> Unit) {
    // Send logs without leaving the stream. The stats stay up; the answer shows on a small line
    // under the bar that fades out within three seconds (owner, 2026-12-10).
    val ctx = LocalContext.current
    val scope = rememberCoroutineScope()
    var sending by remember { mutableStateOf(false) }
    var answer by remember { mutableStateOf<String?>(null) }
    val fade = remember { androidx.compose.animation.core.Animatable(0f) }
    // Other short news from the stream (the microphone stopped) uses the same fading line.
    var answerIcon by remember { mutableStateOf(R.drawable.lucide_check) }
    LaunchedEffect(state.notice) { state.notice?.let { answerIcon = R.drawable.lucide_circle_alert; answer = it; state.notice = null } }
    LaunchedEffect(answer) {
        if (answer != null) {
            fade.snapTo(1f); delay(1000)
            fade.animateTo(0f, androidx.compose.animation.core.tween(2000))
            answer = null
        }
    }
    if (!showLogo && !open) return
    val mint = Color(0xFF0AFFB6)
    val pings = if (state.resizeNotice || state.perfText.isEmpty()) emptyList() else state.rttHistory
    val text = StreamMenuModel.stripText(state.resizeNotice, RESIZE_UNSUPPORTED, state.perfText)
    val numbers = pings.isEmpty() || maxWidth >= 480.dp
    Column(modifier, horizontalAlignment = Alignment.CenterHorizontally) {
        Row(Modifier.widthIn(max = maxWidth).height(MenuTokens.BUTTON.dp).clip(RoundedCornerShape(50))
            .background(if (open) MenuColors.stripFill else MenuColors.buttonFill)
            // The same thin outline as the desktop bar and button (35,44,57; the button's at 60 %).
            .border(1.dp, Color(if (open) MenuTokens.LINE else MenuTokens.BUTTON_LINE), RoundedCornerShape(50))
            .animateContentSize(androidx.compose.animation.core.tween(200)),
            verticalAlignment = Alignment.CenterVertically) {
            // The button holds focus whenever keys are in use (see above), so a focus highlight would sit on it
            // all the time: it showed as a green ring once typing started (owner, 2026-12-11). It only darkens
            // while pressed, as the desktop button does.
            val logoTouch = remember { MutableInteractionSource() }
            val logoPressed by logoTouch.collectIsPressedAsState()
            if (showLogo) Box(Modifier.size(MenuTokens.BUTTON.dp).focusRequester(logoFocus).clip(RoundedCornerShape(50))
                .background(if (logoPressed) MenuColors.rowPressed else Color.Transparent)
                .semantics { contentDescription = if (open) "Close the stream bar" else "Open the stream bar" }
                .clickable(logoTouch, indication = null) { state.showPerf = !open; if (open && menuOpen) toggleMenu() }, contentAlignment = Alignment.Center) {
                Image(painterResource(R.drawable.secpar_mark), null, Modifier.size(MenuTokens.LOGO.dp))
            }
            if (open) {
                Spacer(Modifier.width(if (showLogo) 2.dp else 6.dp))
                // The computer's name on a raised chip: the stream menu. It gives way first on a narrow phone
                // so Send logs and Disconnect always fit.
                Row(Modifier.weight(1f, fill = false).height(30.dp).clip(RoundedCornerShape(50)).background(Color(0xFF161D27))
                    .semantics { contentDescription = "Stream menu" }.clickable { toggleMenu() }.padding(start = 12.dp, end = 8.dp),
                    verticalAlignment = Alignment.CenterVertically) {
                    Text(state.pcName ?: "Secpar", style = com.pcremote.ui.theme.displayStyle(13), color = MenuColors.text, maxLines = 1,
                        overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false).widthIn(max = 110.dp))
                    Icon(painterResource(R.drawable.lucide_chevron_down), null, Modifier.padding(start = 4.dp).size(14.dp), tint = MenuColors.muted)
                }
                Spacer(Modifier.width(10.dp))
                // The ping bars lead the numbers, as on the desktop: the last sixteen round trips, the latest large in mint.
                if (pings.isNotEmpty()) {
                    // Below 360 dp (a narrow DeX or split-screen window) the bars give way so the ms,
                    // Send logs and Disconnect still fit, the same steps as the desktop bar.
                    if (maxWidth >= 360.dp) {
                        com.pcremote.ui.components.PingBars(pings, Modifier.width(62.dp).height(16.dp))
                        Spacer(Modifier.width(6.dp))
                    }
                    // Fixed slots with tabular digits (owner, 2026-12-11): a changing ping or bitrate
                    // never resizes the bar, as on the desktop.
                    Text("${pings.last()} ms", style = com.pcremote.ui.theme.displayStyle(14).copy(fontFeatureSettings = "tnum"),
                        color = mint, maxLines = 1, modifier = Modifier.width(52.dp))
                    if (numbers) Spacer(Modifier.width(8.dp))
                }
                // On a phone (411 dp) the numbers do not fit beside the name, bars and ms (the desktop bar is never
                // that narrow); they show from 480 dp, and the full line is always on the Stream stats page.
                if (numbers) Text(text, color = if (pings.isNotEmpty()) MenuColors.muted else MenuColors.text, fontSize = 12.sp, maxLines = 1,
                    overflow = TextOverflow.Ellipsis, style = androidx.compose.material3.LocalTextStyle.current.copy(fontFeatureSettings = "tnum"),
                    modifier = Modifier.weight(1f, fill = false).then(if (state.resizeNotice) Modifier else Modifier.width(170.dp)))
                if (!state.resizeNotice) Box(Modifier.size(34.dp).clip(RoundedCornerShape(50))
                    .semantics { contentDescription = "Send logs" }
                    .clickable(enabled = !sending) {
                        sending = true
                        scope.launch { val sent = com.pcremote.account.Diagnostics.send(ctx); answerIcon = R.drawable.lucide_check; answer = sent; sending = false }
                    }, contentAlignment = Alignment.Center) {
                    Icon(painterResource(R.drawable.lucide_send), null, Modifier.size(15.dp), tint = if (sending) MenuColors.muted else MenuColors.text)
                }
                // Disconnect: a quiet red pill, as in the mock.
                Box(Modifier.padding(end = 5.dp).height(30.dp).clip(RoundedCornerShape(50)).background(Color(0xFF40181C))
                    .clickable { a.disconnect() }.padding(horizontal = 12.dp), contentAlignment = Alignment.Center) {
                    Text("Disconnect", style = com.pcremote.ui.theme.displayStyle(12), color = Color(0xFFF2695E), maxLines = 1)
                }
            }
        }
        answer?.let {
            Row(Modifier.padding(top = 8.dp).graphicsLayer { alpha = fade.value }.clip(RoundedCornerShape(13.dp))
                .background(MenuColors.stripFill).padding(horizontal = 12.dp, vertical = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                Icon(painterResource(answerIcon), null, Modifier.size(13.dp), tint = if (answerIcon == R.drawable.lucide_check) mint else MenuColors.muted)
                Spacer(Modifier.width(6.dp))
                Text(it, color = MenuColors.text, fontSize = 12.sp, maxLines = 1)
            }
        }
    }
}

@Composable
internal fun MenuDivider() {
    Box(Modifier.fillMaxWidth().padding(vertical = MenuTokens.DIVIDER_GAP.dp).height(1.dp).background(MenuColors.divider))
}

@Composable
private fun EdgePanel(state: ToolbarState, a: ToolbarActions, modifier: Modifier, close: () -> Unit) {
    var page by remember { mutableStateOf(MenuPage.MAIN) }
    var audioDetails by remember { mutableStateOf("") }
    val context = LocalContext.current
    // With a remote or keyboard, focus starts on the page's first row, so the D-pad moves through it.
    val first = remember(page) { FirstRow(FocusRequester()) }
    val keys = LocalInputModeManager.current.inputMode == InputMode.Keyboard
    LaunchedEffect(page, keys) { if (keys) { withFrameNanos { }; runCatching { first.requester.requestFocus() } } }
    if (page == MenuPage.STATS) LaunchedEffect(Unit) {
        while (true) { audioDetails = a.audioDetails(); delay(1000) }
    }
    CompositionLocalProvider(LocalFirstRow provides first) {
    Column(modifier.widthIn(max = MenuTokens.PANEL_WIDTH.dp).fillMaxWidth()
        .clip(RoundedCornerShape(MenuTokens.PANEL_RADIUS.dp))
        .background(MenuColors.fill)
        .border(1.dp, Color(MenuTokens.LINE), RoundedCornerShape(MenuTokens.PANEL_RADIUS.dp))
        .verticalScroll(rememberScrollState()).padding(MenuTokens.PANEL_PADDING.dp)) {
        if (page == MenuPage.MAIN) {
            for (row in StreamMenuModel.mainRows(state.canPip, state.displays.size, state.audioOn, state.micOffered)) when (row) {
                MenuRow.MUTE -> StreamMenuRow(R.drawable.lucide_volume_x, row.label, checked = state.muted) {
                    state.muted = !state.muted; a.setMuted(state.muted)
                }
                MenuRow.MICROPHONE -> StreamMenuRow(R.drawable.lucide_mic, row.label,
                    value = if (state.micOn && !state.micLive) StreamMenuModel.MIC_STARTING else null, checked = state.micOn) {
                    state.micOn = !state.micOn; a.setMic(state.micOn)
                }
                MenuRow.KEYBOARD -> StreamMenuRow(R.drawable.lucide_keyboard, row.label, checked = state.keyboardOpen) { a.keyboard(); close() }
                MenuRow.TRACKPAD -> StreamMenuRow(R.drawable.lucide_mouse, row.label, checked = state.trackpad) {
                    state.trackpad = !state.trackpad; a.setTrackpad(state.trackpad); close()
                }
                MenuRow.PICTURE_IN_PICTURE -> StreamMenuRow(R.drawable.lucide_picture_in_picture_2, row.label) { close(); a.pictureInPicture() }
                MenuRow.RESOLUTION -> StreamMenuRow(R.drawable.lucide_monitor, row.label, value = sizeLabel(state.sizeW, state.sizeH), arrow = true) { page = MenuPage.RESOLUTION }
                MenuRow.SWITCH_DISPLAY -> StreamMenuRow(R.drawable.lucide_monitor, row.label, arrow = true) { page = MenuPage.DISPLAYS }
                MenuRow.STREAM_STATS -> StreamMenuRow(R.drawable.lucide_chart_no_axes_column_increasing, row.label, arrow = true) { page = MenuPage.STATS }
                MenuRow.DISCONNECT -> {
                    MenuDivider()
                    StreamMenuRow(R.drawable.lucide_log_out, row.label, value = com.pcremote.settings.SettingsModel.get(context).escapeKeys.chord('Q'), destructive = true) { a.disconnect() }
                }
            }
            Text("Secpar " + com.pcremote.BuildConfig.VERSION_NAME,
                color = MenuColors.muted,
                style = androidx.compose.ui.text.TextStyle(
                    fontFamily = androidx.compose.ui.text.font.FontFamily.SansSerif,
                    fontWeight = FontWeight.Normal,
                    fontSize = MenuTokens.FOOTER_SIZE.sp,
                    lineHeight = 12.sp,
                    letterSpacing = 0.sp,
                    platformStyle = androidx.compose.ui.text.PlatformTextStyle(includeFontPadding = false),
                ),
                maxLines = 1,
                modifier = Modifier.padding(start = (MenuTokens.FOOTER_X - MenuTokens.PANEL_PADDING).dp, top = MenuTokens.FOOTER_TOP.dp))
        } else {
            StreamMenuRow(R.drawable.lucide_arrow_left, StreamMenuModel.backTitle(page)) { page = StreamMenuModel.backTarget(page) }
            MenuDivider()
            when (page) {
                MenuPage.RESOLUTION -> STREAM_SIZES.forEach { (w, h) -> StreamMenuRow(R.drawable.lucide_monitor, sizeLabel(w, h), checked = w == state.sizeW && h == state.sizeH) {
                    if (w != state.sizeW || h != state.sizeH) { state.sizeW = w; state.sizeH = h; a.selectSize(w, h) }
                    page = StreamMenuModel.pageAfterPick()
                } }
                MenuPage.DISPLAYS -> state.displays.forEach { display -> StreamMenuRow(R.drawable.lucide_monitor, display.name, checked = display.id == state.display) {
                    state.display = display.id; a.selectDisplay(display.id); page = StreamMenuModel.pageAfterPick()
                } }
                MenuPage.STATS -> {
                    StreamMenuRow(R.drawable.lucide_chart_no_axes_column_increasing, StreamMenuModel.SHOW_STATS_BAR, checked = state.showPerf) { state.showPerf = !state.showPerf }
                    if (state.perfDetails.isNotEmpty()) {
                        Text(StreamMenuModel.VIDEO_HEADING, color = MenuColors.muted, fontSize = 12.sp,
                            modifier = Modifier.fillMaxWidth().padding(start = MenuTokens.ICON_X.dp, end = MenuTokens.ICON_X.dp, top = 6.dp))
                        Text(state.perfDetails.replace("   ·   ", "\n"), color = MenuColors.text, fontSize = 12.sp,
                            modifier = Modifier.fillMaxWidth().padding(horizontal = MenuTokens.ICON_X.dp, vertical = 8.dp))
                    }
                    Text(StreamMenuModel.AUDIO_HEADING, color = MenuColors.muted, fontSize = 12.sp,
                        modifier = Modifier.fillMaxWidth().padding(start = MenuTokens.ICON_X.dp, end = MenuTokens.ICON_X.dp, top = 6.dp))
                    val body = StreamMenuModel.audioBody(state.audioOn, audioDetails)
                    if (body.isNotEmpty()) Text(body, color = if (state.audioOn) MenuColors.text else MenuColors.muted, fontSize = 12.sp,
                        modifier = Modifier.fillMaxWidth().padding(horizontal = MenuTokens.ICON_X.dp, vertical = 8.dp))
                    if (state.audioOn) {
                        StreamMenuRow(R.drawable.lucide_clipboard, StreamMenuModel.AUDIO_COPY_DETAILS) { a.copyText(audioDetails) }
                        StreamMenuRow(R.drawable.lucide_volume_2, StreamMenuModel.AUDIO_REOPEN) { a.reopenAudio() }
                    }
                }
                MenuPage.MAIN -> Unit
            }
        }
    }
    }
}

/** The first row composed on a menu page takes this page's requester. */
private class FirstRow(val requester: FocusRequester) { var claimed = false }
private val LocalFirstRow = compositionLocalOf<FirstRow?> { null }

@Composable
internal fun StreamMenuRow(icon: Int, label: String, value: String? = null, arrow: Boolean = false,
    checked: Boolean = false, destructive: Boolean = false, onClick: () -> Unit) {
    val color = if (destructive) MenuColors.danger else MenuColors.text
    val source = remember { MutableInteractionSource() }
    val pressed by source.collectIsPressedAsState()
    val hovered by source.collectIsHoveredAsState()
    val focused by source.collectIsFocusedAsState()
    val first = LocalFirstRow.current
    val claim = remember(first) { first != null && !first.claimed.also { first.claimed = true } }
    val trailing = checked || arrow
    val shape = RoundedCornerShape(MenuTokens.ROW_RADIUS.dp)
    Row(Modifier.fillMaxWidth().height(MenuTokens.ROW_HEIGHT.dp).semantics { contentDescription = label }
        .then(if (claim) Modifier.focusRequester(first!!.requester) else Modifier)
        .clip(shape).background(if (pressed || hovered || focused) MenuColors.rowPressed else Color.Transparent)
        .then(if (focused) Modifier.border(2.dp, LocalMidnight.current.accent, shape) else Modifier)
        .hoverable(source).clickable(source, null, onClick = onClick).padding(start = MenuTokens.ICON_X.dp),
        verticalAlignment = Alignment.CenterVertically) {
        Icon(painterResource(icon), null, tint = color, modifier = Modifier.size(MenuTokens.ICON.dp))
        Spacer(Modifier.width((MenuTokens.LABEL_X - MenuTokens.ICON_X - MenuTokens.ICON).dp))
        Text(label, color = color, fontSize = 14.sp, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
        if (value != null) Text(value, color = MenuColors.muted, fontSize = 12.sp, maxLines = 1)
        if (trailing) {
            // the value ends 30 from the row edge; the 18 icon is centred 15 from it
            val end = (MenuTokens.TRAILING_CENTRE - MenuTokens.TRAILING_ICON / 2).dp
            val gap = (MenuTokens.VALUE_END_WITH_TRAILING - MenuTokens.TRAILING_ICON - MenuTokens.TRAILING_CENTRE + MenuTokens.TRAILING_ICON / 2).dp
            Spacer(Modifier.width(gap))
            Icon(painterResource(if (checked) R.drawable.lucide_check else R.drawable.lucide_chevron_right), null,
                tint = if (checked) MenuColors.check else MenuColors.muted, modifier = Modifier.size(MenuTokens.TRAILING_ICON.dp))
            Spacer(Modifier.width(end))
        } else if (value != null) Spacer(Modifier.width(MenuTokens.VALUE_END.dp))
    }
}

@Composable
private fun KeyboardBar(state: ToolbarState, a: ToolbarActions) {
    val c = LocalMidnight.current
    val haptics = rememberHaptics()
    var fn by remember { mutableStateOf(false) }
    @Suppress("UNUSED_EXPRESSION") state.barTick // recompose when modifiers change

    @Composable
    fun Cap(text: String? = null, @androidx.annotation.DrawableRes icon: Int? = null, mod: Mod? = null, onClick: () -> Unit) {
        val st = mod?.let { state.bar.state(it) } ?: ModState.OFF
        val bg = when (st) { ModState.LOCKED -> c.accent; ModState.ONE_SHOT -> c.accent.copy(alpha = 0.3f); else -> c.surfaceHigh }
        val fg = if (st == ModState.LOCKED) c.onAccent else c.text
        Box(
            Modifier.height(40.dp).widthIn(min = 44.dp).clip(MidnightShapes.control).background(bg)
                .clickable { haptics.tick(); onClick() }.padding(horizontal = 12.dp),
            contentAlignment = Alignment.Center,
        ) {
            if (icon != null) Icon(painterResource(icon), text, tint = fg, modifier = Modifier.size(20.dp))
            else Text(text ?: "", color = fg, style = MaterialTheme.typography.labelLarge, fontWeight = FontWeight.SemiBold)
        }
    }

    fun press(vk: Int) = a.keys(state.bar.key(vk)).also { state.barTick++ }
    fun tapMod(m: Mod) { state.bar.tap(m, System.currentTimeMillis()); state.barTick++ }

    Row(
        Modifier.clip(MidnightShapes.card).background(glass()).border(1.dp, c.border, MidnightShapes.card)
            .horizontalScroll(rememberScrollState()).padding(8.dp),
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        if (fn) {
            for (i in 0 until 12) Cap("F${i + 1}") { press(VK_F1 + i) }
            Cap(icon = R.drawable.lucide_corner_down_left) { fn = false }
        } else {
            Cap("Esc") { press(VK_ESC) }
            Cap(icon = R.drawable.lucide_arrow_right_to_line) { press(VK_TAB) }
            Cap("Ctrl", mod = Mod.CTRL) { tapMod(Mod.CTRL) }
            Cap("Alt", mod = Mod.ALT) { tapMod(Mod.ALT) }
            Cap("Shift", mod = Mod.SHIFT) { tapMod(Mod.SHIFT) }
            Cap(icon = R.drawable.lucide_app_window, mod = Mod.WIN) { tapMod(Mod.WIN) }
            Cap(icon = R.drawable.lucide_chevron_left) { press(VK_LEFT) }
            Cap(icon = R.drawable.lucide_chevron_up) { press(VK_UP) }
            Cap(icon = R.drawable.lucide_chevron_down) { press(VK_DOWN) }
            Cap(icon = R.drawable.lucide_chevron_right) { press(VK_RIGHT) }
            Cap("Fn") { fn = true }
            Cap("Del") { press(VK_DELETE) }
            Cap("Home") { press(VK_HOME) }
            Cap("End") { press(VK_END) }
            Cap("PgUp") { press(VK_PGUP) }
            Cap("PgDn") { press(VK_PGDN) }
        }
    }
}



/** Midnight connecting screen. */
@Composable
private fun Connecting(pcName: String?, stage: String, cancel: () -> Unit) {
    val c = LocalMidnight.current
    Box(Modifier.fillMaxSize().background(c.bg), contentAlignment = Alignment.Center) {
        com.pcremote.ui.components.Aurora(intensity = 0.7f)
        Column(horizontalAlignment = Alignment.CenterHorizontally, modifier = Modifier.padding(32.dp)) {
            androidx.compose.material3.CircularProgressIndicator(color = c.accent, trackColor = c.surfaceHigh, strokeWidth = 3.dp,
                modifier = Modifier.size(48.dp))
            Spacer(Modifier.height(28.dp))
            Text(stringResource(R.string.pcr_connecting_to, pcName ?: "computer"), color = c.text, style = MaterialTheme.typography.headlineSmall)
            Spacer(Modifier.height(8.dp))
            AnimatedContent(stage, transitionSpec = { fadeIn() togetherWith fadeOut() }, label = "stage") {
                Text(it, color = c.textDim, style = MaterialTheme.typography.bodyMedium)
            }
            Spacer(Modifier.height(32.dp))
            GhostButton(stringResource(R.string.pcr_cancel), cancel)
        }
    }
}
