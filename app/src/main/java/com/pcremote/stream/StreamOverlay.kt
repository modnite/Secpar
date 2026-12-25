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
import androidx.compose.ui.focus.focusProperties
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
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.layout.positionInParent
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
internal fun StreamOverlay(state: ToolbarState, a: ToolbarActions, initialPage: MenuPage? = null, initialX: androidx.compose.ui.unit.Dp = 0.dp, onLocalUi: (Boolean) -> Unit = {}) {
    // The bar and its menus have fixed sizes: Android's largest text cut "Disconnect", the ping and "720p" in half.
    val d = androidx.compose.ui.platform.LocalDensity.current
    CompositionLocalProvider(androidx.compose.ui.platform.LocalDensity provides androidx.compose.ui.unit.Density(d.density, d.fontScale.coerceAtMost(MAX_FONT_SCALE))) {
        Overlay(state, a, initialPage, initialX, onLocalUi)
    }
}

private const val MAX_FONT_SCALE = 1.15f

@Composable
private fun Overlay(state: ToolbarState, a: ToolbarActions, initialPage: MenuPage?, initialX: androidx.compose.ui.unit.Dp, onLocalUi: (Boolean) -> Unit) {
    // The open dropdown of the stream bar (owner, 2026-12-12: the menu lives in the bar), and where it hangs.
    var page by remember { mutableStateOf(initialPage) }
    var pageX by remember { mutableStateOf(initialX) }
    val panel = page != null
    // Only what is on screen: over a failed or connecting stream Back leaves (StreamScreen).
    BackHandler(enabled = (panel || state.keyboardOpen) && state.connected) { if (panel) page = null else state.keyboardOpen = false }
    // What a menu belongs to can go while it is open: the last other computer, the microphone, the whole stream.
    val gone = when (page) {
        MenuPage.DISPLAYS -> state.displays.size < 2 && state.computers.isEmpty()
        MenuPage.MIC_SOURCE -> !state.micOffered
        MenuPage.CAM_SOURCE -> !state.camOffered
        else -> false
    } || (!state.connected && state.connecting == null)
    LaunchedEffect(gone) { if (gone) page = null }
    DisposableEffect(panel, state.keyboardOpen, state.filesOpen) {
        onLocalUi(panel || state.keyboardOpen || state.filesOpen)
        onDispose { }
    }
    BoxWithConstraints(Modifier.fillMaxSize().safeDrawingPadding()) {
        AnimatedVisibility(state.connecting != null, enter = fadeIn(), exit = fadeOut()) {
            Connecting(state.pcName, state.connecting.orEmpty(), a::disconnect)
        }
        if (!state.connected) return@BoxWithConstraints
        LaunchedEffect(state.buttonHidden) { if (state.buttonHidden) page = null }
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
            logoFocus = button, openPage = page, closeMenu = { page = null },
            // Files covers the right of the screen, menus too: one of them at a time.
            toggle = { p, x -> if (page == p) page = null else { page = p; pageX = x; state.filesOpen = false } })
        // Pinned stats stay with the bar open or closed; menus and the keyboard's keys go over them.
        // Their page in the menu shows the same numbers, so they step aside for it.
        if (state.statsPinned && page != MenuPage.STATS)
            PinnedStats(state, low = maxHeight < 420.dp, Modifier.align(Alignment.TopStart).padding(start = 12.dp, top = MenuTokens.PANEL_Y_WITH_STRIP.dp, bottom = 12.dp)) {
                state.statsPinned = false; a.setStatsPinned(false)
            }
        AnimatedVisibility(state.keyboardOpen, Modifier.align(Alignment.TopCenter).padding(top = 56.dp),
            enter = slideInVertically { -it } + fadeIn(), exit = slideOutVertically { -it } + fadeOut()) {
            KeyboardBar(state, a)
        }
        // Scrim + side panel
        AnimatedVisibility(panel, enter = fadeIn(), exit = fadeOut()) {
            Box(Modifier.fillMaxSize().background(Color.Transparent)
                .pointerInput(Unit) { detectTapGestures { page = null } })
        }
        // The list hangs under the control that opened it, kept inside the screen.
        val top = StreamMenuModel.panelTop(strip).dp
        val width = if (page == MenuPage.STATS) 300.dp else if (page == MenuPage.RESOLUTION || page == MenuPage.DISPLAYS && state.computers.isNotEmpty()) 320.dp else if (page == MenuPage.MIC_SOURCE || page == MenuPage.CAM_SOURCE) 280.dp else if (page == MenuPage.MORE || page == MenuPage.AUDIO) 260.dp else 240.dp
        val start = (MenuTokens.BUTTON_MARGIN.dp + pageX).coerceAtMost(maxWidth - width - 12.dp).coerceAtLeast(12.dp)
        val shown = page
        val listMax = (maxHeight - top - 12.dp).coerceAtLeast(120.dp)
        if (shown != null) Box(Modifier.align(Alignment.TopStart).padding(start = start, top = top, bottom = 12.dp).width(width)) {
            EdgePanel(state, a, shown, Modifier.heightIn(max = listMax), open = { page = it }) { page = null }
        }

    }
}

@Composable
private fun StreamBar(state: ToolbarState, a: ToolbarActions, open: Boolean, showLogo: Boolean, maxWidth: androidx.compose.ui.unit.Dp,
                      modifier: Modifier, logoFocus: FocusRequester, openPage: MenuPage?, closeMenu: () -> Unit,
                      toggle: (MenuPage, androidx.compose.ui.unit.Dp) -> Unit) {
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
    LaunchedEffect(state.colourNotice) { state.colourNotice?.let { answerIcon = R.drawable.lucide_palette; answer = it; state.colourNotice = null } }
    LaunchedEffect(state.logsAnswer) { state.logsAnswer?.let { answerIcon = R.drawable.lucide_check; answer = it; state.logsAnswer = null } }
    LaunchedEffect(answer) {
        if (answer != null) {
            fade.snapTo(1f); delay(1000)
            fade.animateTo(0f, androidx.compose.animation.core.tween(2000))
            answer = null
        }
    }
    if (!showLogo && !open && state.switching == null && answer == null) return
    val mint = com.pcremote.ui.theme.LocalMidnight.current.streamAccent
    val pings = if (state.resizeNotice || state.perfText.isEmpty()) emptyList() else state.rttHistory
    val density = androidx.compose.ui.platform.LocalDensity.current
    // One row of fixed width (owner, 2026-12-12), ordered as the desktop's (owner, 2026-12-18): what
    // you see (Display, Quality), what you hear and say, the tools, More, Disconnect. On a narrow
    // window the dropdowns drop their values, then the ping bars go.
    val display = state.displays.size > 1 || state.computers.isNotEmpty()
    val drops = 1 + if (display) 1 else 0
    val glyphs = (if (state.filesOffered) 1 else 0) + (if (state.audioOn) 1 else 0) + (if (state.micOffered) 1 else 0) + (if (state.camOffered) 1 else 0) + 3
    // No computer name in the bar (owner, 2026-12-15): its room went to the Files glyph.
    val fixed = 40 + 52 + drops * 54 + 9 + glyphs * 38 + 100 + 24
    // Too narrow for the word: Disconnect shows its icon, as on the desktop. Sound, microphone and camera each carry a chevron.
    val splits = (if (state.audioOn) 1 else 0) + (if (state.micOffered) 1 else 0) + (if (state.camOffered) 1 else 0)
    val tight = maxWidth.value < fixed + splits * 20 + 9
    val values = maxWidth.value >= fixed + 62 + drops * 80
    val barsFit = maxWidth.value >= fixed + 62 + (if (values) drops * 80 else 0) + 68
    // Closed, a line under the button starts at its edge, so the button stays where it was.
    Column(modifier, horizontalAlignment = if (open) Alignment.CenterHorizontally else Alignment.Start) {
        if (showLogo || open) Row(Modifier.widthIn(max = maxWidth).height(MenuTokens.BUTTON.dp).clip(RoundedCornerShape(50))
            .background(if (open) MenuColors.stripFill.copy(alpha = 0.68f) else MenuColors.buttonFill)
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
                .clickable(logoTouch, indication = null) { state.showPerf = !open; if (open) closeMenu() }, contentAlignment = Alignment.Center) {
                Image(painterResource(R.drawable.secpar_mark), null, Modifier.size(MenuTokens.LOGO.dp))
            }
            if (open) {
                Spacer(Modifier.width(if (showLogo) 4.dp else 10.dp))
                if (state.resizeNotice) {
                    Text(RESIZE_UNSUPPORTED, color = MenuColors.text, fontSize = 12.sp, maxLines = 1, overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f, fill = false).padding(end = 12.dp))
                } else {
                // The ping bars and the latest round trip, as on the desktop.
                if (pings.isNotEmpty() && barsFit) {
                    com.pcremote.ui.components.PingBars(pings, Modifier.width(62.dp).height(16.dp), mint = mint,
                        amber = Color(0xFFFBBF24), empty = Color(MenuTokens.LINE))
                    Spacer(Modifier.width(6.dp))
                }
                // Fixed slot with tabular digits: a changing ping never resizes the bar.
                Text(if (pings.isNotEmpty()) "${pings.last()} ms" else "– ms", style = com.pcremote.ui.theme.displayStyle(14).copy(fontFeatureSettings = "tnum"),
                    color = if (pings.isNotEmpty()) mint else MenuColors.muted, maxLines = 1, modifier = Modifier.width(52.dp))
                var barX by remember { mutableStateOf(0f) }
                @Composable
                fun Drop(page: MenuPage, icon: Int, label: String, value: String) {
                    var x by remember { mutableStateOf(0f) }
                    val on = openPage == page
                    Row(Modifier.padding(end = 6.dp).height(32.dp)
                        .onGloballyPositioned { x = it.positionInRoot().x }
                        .clip(RoundedCornerShape(50)).background(if (on) Color(0xFF1E2632) else Color(0xFF161D27))
                        .border(1.dp, if (on) mint else Color(0xFF2A3340), RoundedCornerShape(50))
                        .semantics { contentDescription = "$label: $value" }
                        .clickable { toggle(page, with(density) { (x - barX).toDp() }) }.padding(start = 10.dp, end = 8.dp),
                        verticalAlignment = Alignment.CenterVertically) {
                        Icon(painterResource(icon), null, Modifier.size(16.dp), tint = MenuColors.muted)
                        if (values) Text(value, color = MenuColors.text, fontSize = 13.sp, maxLines = 1, overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.padding(start = 6.dp).widthIn(max = 120.dp))
                        Icon(painterResource(if (on) R.drawable.lucide_chevron_up else R.drawable.lucide_chevron_down), null,
                            Modifier.padding(start = 4.dp).size(12.dp), tint = MenuColors.muted)
                    }
                }
                Row(Modifier.onGloballyPositioned { barX = it.positionInRoot().x - it.positionInParent().x }, verticalAlignment = Alignment.CenterVertically) {
                    Spacer(Modifier.width(4.dp))
                    if (display) Drop(MenuPage.DISPLAYS, R.drawable.lucide_monitor, "Display",
                        state.displays.firstOrNull { it.id == state.display }?.name ?: "Display")
                    Drop(MenuPage.RESOLUTION, R.drawable.lucide_ratio, "Quality", qualityLabel(state.sizeW, state.sizeH, state.fps, state.decoder))
                }
                Box(Modifier.padding(horizontal = 4.dp).width(1.dp).height(20.dp).background(Color(0xFF2A3340)))
                @Composable
                fun Glyph(icon: Int, label: String, on: Boolean = false, enabled: Boolean = true, click: () -> Unit) {
                    Box(Modifier.size(38.dp).padding(2.dp).clip(RoundedCornerShape(50)).background(if (on) Color(0xFF122E26) else Color.Transparent)
                        .semantics { contentDescription = label }.clickable(enabled = enabled, onClick = click), contentAlignment = Alignment.Center) {
                        Icon(painterResource(icon), null, Modifier.size(17.dp), tint = if (!enabled) MenuColors.muted else if (on) mint else MenuColors.text)
                    }
                }
                // Microphone and camera: the glyph turns it on and off; the chevron beside it picks
                // which one is sent, on a page under it like the other dropdowns.
                @Composable
                fun Split(icon: Int, label: String, on: Boolean, page: MenuPage, click: () -> Unit) {
                    var x by remember { mutableStateOf(0f) }
                    val open = openPage == page
                    Row(Modifier.padding(horizontal = 2.dp).height(34.dp).onGloballyPositioned { x = it.positionInRoot().x }
                        .clip(RoundedCornerShape(50)).background(if (on) Color(0xFF122E26) else Color.Transparent)
                        .border(1.dp, if (open) mint else Color.Transparent, RoundedCornerShape(50)),
                        verticalAlignment = Alignment.CenterVertically) {
                        Box(Modifier.size(34.dp).semantics { contentDescription = label }.clickable(onClick = click), contentAlignment = Alignment.Center) {
                            Icon(painterResource(icon), null, Modifier.size(17.dp), tint = if (on) mint else MenuColors.text)
                        }
                        Box(Modifier.width(20.dp).fillMaxHeight().semantics { contentDescription = "Choose the $label".lowercase().replaceFirstChar { it.uppercase() } }
                            .clickable { toggle(page, with(density) { (x - barX).toDp() }) }, contentAlignment = Alignment.CenterStart) {
                            Icon(painterResource(if (open) R.drawable.lucide_chevron_up else R.drawable.lucide_chevron_down), null,
                                Modifier.size(12.dp), tint = if (open) mint else MenuColors.muted)
                        }
                    }
                }
                // Sound: the glyph mutes; the chevron opens Reopen output, as on the desktop.
                if (state.audioOn) Split(if (state.muted) R.drawable.lucide_volume_x else R.drawable.lucide_volume_2,
                    "Sound", state.muted, MenuPage.AUDIO) { state.muted = !state.muted; a.setMuted(state.muted) }
                if (state.micOffered) Split(R.drawable.lucide_mic, "Microphone", state.micOn, MenuPage.MIC_SOURCE) { state.micOn = !state.micOn; a.setMic(state.micOn) }
                if (state.camOffered) Split(R.drawable.lucide_video, "Camera", state.camOn, MenuPage.CAM_SOURCE) { state.camOn = !state.camOn; a.setCam(state.camOn) }
                Box(Modifier.padding(horizontal = 4.dp).width(1.dp).height(20.dp).background(Color(0xFF2A3340)))
                Glyph(R.drawable.lucide_keyboard, "Keyboard", on = state.keyboardOpen) { closeMenu(); state.filesOpen = false; a.keyboard() }
                Glyph(R.drawable.lucide_mouse, "Trackpad", on = state.trackpad) { state.trackpad = !state.trackpad; a.setTrackpad(state.trackpad) }
                // Files on this computer, as a sheet over the stream. Mint while it is open.
                if (state.filesOffered) Glyph(R.drawable.lucide_folder, if (state.filesOpen) "Close Files" else "Files on this computer", on = state.filesOpen) {
                    closeMenu(); state.keyboardOpen = false; state.filesOpen = !state.filesOpen
                }
                // Colour, Send logs, Stats for nerds, picture in picture and the special keys: one More menu.
                var moreX by remember { mutableStateOf(0f) }
                Box(Modifier.onGloballyPositioned { moreX = it.positionInRoot().x }) {
                    Glyph(R.drawable.lucide_ellipsis, "More", on = openPage == MenuPage.MORE || openPage == MenuPage.STATS) {
                        if (openPage == MenuPage.STATS) closeMenu() else toggle(MenuPage.MORE, with(density) { (moreX - barX).toDp() })
                    }
                }
                // Disconnect: a quiet red pill, as in the mock.
                Box(Modifier.padding(start = 4.dp, end = 5.dp).height(30.dp).clip(RoundedCornerShape(50)).background(Color(0xFF40181C))
                    .semantics { contentDescription = "Disconnect" }
                    .clickable { a.disconnect() }.padding(horizontal = if (tight) 8.dp else 12.dp), contentAlignment = Alignment.Center) {
                    if (tight) Icon(painterResource(R.drawable.lucide_log_out), null, Modifier.size(15.dp), tint = Color(0xFFF2695E))
                    else Text("Disconnect", style = com.pcremote.ui.theme.displayStyle(12), color = Color(0xFFF2695E), maxLines = 1)
                }
                }
            }
        }
        // Another computer is on its way; this stream stays until it is there.
        // An open menu says it itself, on the computer's row.
        state.switching?.takeIf { openPage == null }?.let {
            Row(Modifier.padding(top = 8.dp).widthIn(max = maxWidth).clip(RoundedCornerShape(13.dp))
                .background(MenuColors.stripFill).padding(horizontal = 12.dp, vertical = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                // Still in the screenshot tests: a turning one never lets them settle.
                if (androidx.compose.ui.platform.LocalInspectionMode.current) androidx.compose.material3.CircularProgressIndicator({ 0.3f }, Modifier.size(13.dp), color = mint, strokeWidth = 1.5.dp)
                else androidx.compose.material3.CircularProgressIndicator(Modifier.size(13.dp), color = mint, strokeWidth = 1.5.dp)
                Spacer(Modifier.width(6.dp))
                Text(it, color = MenuColors.text, fontSize = 12.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
        answer?.let {
            Row(Modifier.padding(top = 8.dp).graphicsLayer { alpha = fade.value }.clip(RoundedCornerShape(13.dp))
                .background(MenuColors.stripFill).padding(horizontal = 12.dp, vertical = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                Icon(painterResource(answerIcon), null, Modifier.size(13.dp), tint = if (answerIcon == R.drawable.lucide_check || (answerIcon == R.drawable.lucide_palette && it.endsWith(" on"))) mint else MenuColors.muted)
                Spacer(Modifier.width(6.dp))
                Text(it, color = MenuColors.text, fontSize = 12.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
    }
}

@Composable
internal fun MenuDivider() {
    Box(Modifier.fillMaxWidth().padding(vertical = MenuTokens.DIVIDER_GAP.dp).height(1.dp).background(MenuColors.divider))
}

@Composable
private fun EdgePanel(state: ToolbarState, a: ToolbarActions, page: MenuPage, modifier: Modifier, open: (MenuPage) -> Unit = {}, close: () -> Unit) {
    val scope = rememberCoroutineScope()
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
    // Quality's rows of pills need more room than a list of rows.
    Column(modifier.widthIn(max = if (page == MenuPage.RESOLUTION) 330.dp else MenuTokens.PANEL_WIDTH.dp).fillMaxWidth()
        .clip(RoundedCornerShape(MenuTokens.PANEL_RADIUS.dp))
        .background(MenuColors.fill)
        .border(1.dp, Color(MenuTokens.LINE), RoundedCornerShape(MenuTokens.PANEL_RADIUS.dp))
        .verticalScroll(rememberScrollState()).padding(MenuTokens.PANEL_PADDING.dp)) {
            when (page) {
                MenuPage.RESOLUTION -> {
                    // Quality: size, frame rate and bitrate, then how this device decodes it, as on the
                    // desktop (owner, 2026-12-18: all three change while connected).
                    val sizes = STREAM_SIZES.reversed()
                    PanelHeading("Resolution")
                    MenuPills(sizes.map { (w, h) -> sizeLabel(w, h) }, sizes.indexOfFirst { (w, h) -> w == state.sizeW && h == state.sizeH }) { i ->
                        val (w, h) = sizes[i]; state.sizeW = w; state.sizeH = h; a.selectSize(w, h)
                    }
                    val rates = com.pcremote.settings.SettingsModel.FRAME_RATES
                    PanelHeading("Frame rate")
                    MenuPills(rates.map { "$it fps" }, rates.indexOf(state.fps)) { i -> state.fps = rates[i]; a.setRate(state.fps, state.bitrateMbps) }
                    val rateSteps = com.pcremote.settings.SettingsModel.BITRATES_MBPS
                    PanelHeading("Bitrate (Mb/s)")
                    MenuPills(rateSteps.map { if (it == 0) "Auto" else "$it" }, rateSteps.indexOf(state.bitrateMbps)) { i ->
                        state.bitrateMbps = rateSteps[i]; a.setRate(state.fps, state.bitrateMbps)
                    }
                    val codecs = com.pcremote.settings.SettingsModel.CODECS.filter { state.hevcDecoder || it.first != "hevc" }
                    PanelHeading("Codec")
                    MenuPills(codecs.map { if (it.first == "auto") "Auto" else it.second }, codecs.indexOfFirst { it.first == state.codec }.coerceAtLeast(0)) { i ->
                        state.codec = codecs[i].first; a.setCodec(state.codec)
                    }
                    val decoders = DECODERS.filter { it.first != "software" || state.softwareDecoder }
                    PanelHeading("Decoder")
                    MenuPills(decoders.map { if (it.second == "Automatic") "Auto" else it.second }, decoders.indexOfFirst { it.first == state.decoder }) { i ->
                        val id = decoders[i].first; state.decoder = id; a.setDecoder(id)
                    }
                    Spacer(Modifier.height(4.dp))
                }
                MenuPage.MORE -> {
                    StreamMenuRow(R.drawable.lucide_keyboard, "Ctrl+Alt+Del") { a.shortcut(Shortcut.CTRL_ALT_DEL); close() }
                    StreamMenuRow(R.drawable.lucide_keyboard, "Windows key") { a.shortcut(Shortcut.WIN); close() }
                    MenuDivider()
                    StreamMenuRow(R.drawable.lucide_palette, "Full colour (4:4:4)", checked = state.fullColour) {
                        state.fullColour = !state.fullColour; a.setFullColour(state.fullColour); close()
                    }
                    // Only where it changes something: a computer whose encoder can't keep up.
                    if (state.smooth || state.hostSlow) StreamMenuRow(R.drawable.lucide_zap, "Prefer smooth motion", checked = state.smooth) {
                        state.smooth = !state.smooth; a.setSmooth(state.smooth); close()
                    }
                    StreamMenuRow(R.drawable.lucide_chart_no_axes_column_increasing, MenuRow.STREAM_STATS.label, arrow = true) { open(MenuPage.STATS) }
                    if (state.canPip) StreamMenuRow(R.drawable.lucide_picture_in_picture_2, "Picture in picture") { close(); a.pictureInPicture() }
                    StreamMenuRow(R.drawable.lucide_file_up, if (state.sendingLogs) "Sending logs…" else "Send logs") {
                        if (!state.sendingLogs) {
                            state.sendingLogs = true
                            scope.launch { val sent = com.pcremote.account.Diagnostics.send(context); state.logsAnswer = sent; state.sendingLogs = false }
                        }
                        close()
                    }
                }
                MenuPage.DISPLAYS -> {
                    // Headings only where there are two lists to tell apart.
                    if (state.computers.isNotEmpty() && state.displays.isNotEmpty()) PanelHeading("Displays")
                    state.displays.forEach { display -> StreamMenuRow(R.drawable.lucide_monitor, display.name, checked = display.id == state.display) {
                        state.display = display.id; a.selectDisplay(display.id); close()
                    } }
                    val (theirs, yours) = state.computers.partition { it.friend != null }
                    for ((heading, list) in listOf("Computers" to yours, com.pcremote.account.FriendsConnect.HEADING to theirs)) {
                        if (list.isNotEmpty()) PanelHeading(heading)
                        list.forEach { pc ->
                            val value = if (pc.connecting) com.pcremote.account.FriendsConnect.CANCEL else pc.ping?.let { "$it ms" }
                            StreamMenuRow(R.drawable.lucide_monitor, pc.name, value = value, under = pc.friend?.let { "@$it" }) { a.switchComputer(pc.id); close() }
                        }
                    }
                }
                MenuPage.STATS -> {
                    StatsHeading(state.statsPinned) {
                        state.statsPinned = !state.statsPinned; a.setStatsPinned(state.statsPinned)
                        if (state.statsPinned) close()
                    }
                    DelayRows(state.delay)
                    VideoRows(state.perfDetails)
                    Text(StreamMenuModel.AUDIO_HEADING, color = MenuColors.muted, fontSize = 12.sp,
                        modifier = Modifier.fillMaxWidth().padding(start = MenuTokens.ICON_X.dp, end = MenuTokens.ICON_X.dp, top = 6.dp))
                    val body = StreamMenuModel.audioBody(state.audioOn, audioDetails)
                    if (body.isNotEmpty()) Text(body, color = if (state.audioOn) MenuColors.text else MenuColors.muted, fontSize = 12.sp,
                        modifier = Modifier.fillMaxWidth().padding(horizontal = MenuTokens.ICON_X.dp, vertical = 8.dp))
                    if (state.audioOn) StreamMenuRow(R.drawable.lucide_clipboard, StreamMenuModel.AUDIO_COPY_DETAILS) { a.copyText(audioDetails) }
                }
                MenuPage.AUDIO -> {
                    // Volume on this device, then the output to play it on.
                    Row(Modifier.fillMaxWidth().height(MenuTokens.ROW_HEIGHT.dp).padding(start = MenuTokens.ICON_X.dp, end = 12.dp),
                        verticalAlignment = Alignment.CenterVertically) {
                        Icon(painterResource(if (state.volume == 0f) R.drawable.lucide_volume_x else R.drawable.lucide_volume_2), null,
                            tint = MenuColors.muted, modifier = Modifier.size(MenuTokens.ICON.dp))
                        androidx.compose.material3.Slider(state.volume, { state.volume = it; a.setVolume(it) },
                            Modifier.weight(1f).padding(horizontal = 8.dp).semantics { contentDescription = "Volume" },
                            colors = androidx.compose.material3.SliderDefaults.colors(thumbColor = LocalMidnight.current.accent,
                                activeTrackColor = LocalMidnight.current.accent, inactiveTrackColor = Color(0xFF2A3340)))
                        Text("${(state.volume * 100).toInt()}%", color = MenuColors.muted, fontSize = 12.sp, modifier = Modifier.width(36.dp))
                    }
                    if (state.bluetoothSound) {
                        // Bluetooth plays late: the picture can wait for it, which also makes control slower.
                        val auto = com.pcremote.settings.SettingsModel.SOUND_AUTO
                        fun match(ms: Int) { state.matchSoundMs = ms; a.setMatchSound(ms) }
                        StreamMenuRow(R.drawable.lucide_timer, "Match Bluetooth sound", checked = state.matchSoundMs != 0) { match(if (state.matchSoundMs != 0) 0 else auto) }
                        if (state.matchSoundMs != 0) Row(Modifier.fillMaxWidth().height(MenuTokens.ROW_HEIGHT.dp).padding(start = MenuTokens.ICON_X.dp, end = 12.dp),
                            verticalAlignment = Alignment.CenterVertically) {
                            Text("Delay", color = MenuColors.muted, fontSize = 12.sp)
                            // All the way left measures it.
                            androidx.compose.material3.Slider(state.matchSoundMs.coerceAtLeast(0).toFloat(), { v -> match((v / 10).toInt() * 10).let { if (state.matchSoundMs == 0) match(auto) } },
                                Modifier.weight(1f).padding(horizontal = 8.dp).semantics { contentDescription = "Sound delay" }, valueRange = 0f..400f,
                                colors = androidx.compose.material3.SliderDefaults.colors(thumbColor = LocalMidnight.current.accent,
                                    activeTrackColor = LocalMidnight.current.accent, inactiveTrackColor = Color(0xFF2A3340)))
                            Text(if (state.matchSoundMs == auto) "Auto" else "${state.matchSoundMs} ms", color = MenuColors.muted, fontSize = 12.sp, modifier = Modifier.width(48.dp))
                        }
                    }
                    MenuDivider()
                    StreamMenuRow(R.drawable.lucide_volume_2, StreamMenuModel.AUDIO_REOPEN) { a.reopenAudio(); close() }
                }
                MenuPage.MIC_SOURCE, MenuPage.CAM_SOURCE -> {
                    val camera = page == MenuPage.CAM_SOURCE
                    val sources = remember(page) { if (camera) a.camSources() else a.micSources() }
                    val chosen = remember(page) { if (camera) a.camSource() else a.micSource() }
                    Text(StreamMenuModel.backTitle(page), color = MenuColors.muted, fontSize = 12.sp,
                        modifier = Modifier.fillMaxWidth().padding(start = MenuTokens.ICON_X.dp, end = MenuTokens.ICON_X.dp, top = 6.dp, bottom = 4.dp))
                    // Names only: the same icon on every row was noise, and long USB names need the room.
                    sources.forEach { source ->
                        com.pcremote.ui.components.DropdownOption(source.label, source.id == chosen, MenuTokens.ROW_HEIGHT.dp) {
                            if (camera) a.pickCam(source.id) else a.pickMic(source.id)
                            close()
                        }
                    }
                }
                MenuPage.MAIN -> Unit
            }
            if (page == MenuPage.STATS) {
                MenuDivider()
                Text("Secpar " + com.pcremote.BuildConfig.VERSION_NAME + "   ·   Disconnect " +
                    com.pcremote.settings.SettingsModel.get(context).escapeKeys.chord('Q'), color = MenuColors.muted, fontSize = MenuTokens.FOOTER_SIZE.sp,
                    maxLines = 1, modifier = Modifier.padding(start = (MenuTokens.FOOTER_X - MenuTokens.PANEL_PADDING).dp, top = 2.dp))
            }
    }
    }
}

/** The Quality chip's value: the size, frame rate and decoder, "720p60 · Auto". */
internal fun qualityLabel(w: Int, h: Int, fps: Int, decoder: String): String =
    sizeLabel(w, h).let { if (it.endsWith("p")) "$it$fps" else "$it $fps" } + " · " + (DECODERS.firstOrNull { it.first == decoder }?.second?.let { if (it == "Automatic") "Auto" else it } ?: "Auto")

internal val DECODERS = listOf("auto" to "Automatic", "software" to "Software", "hardware" to "Hardware")

/** One row of equal pills on a dark track, the chosen one mint, as the desktop's Quality menu. */
@Composable
private fun MenuPills(options: List<String>, chosen: Int, onPick: (Int) -> Unit) {
    val c = LocalMidnight.current
    Row(Modifier.fillMaxWidth().padding(horizontal = MenuTokens.ICON_X.dp, vertical = 4.dp).height(36.dp)
        .clip(RoundedCornerShape(18.dp)).background(c.bg).padding(3.dp), horizontalArrangement = Arrangement.spacedBy(2.dp)) {
        options.forEachIndexed { i, text ->
            val on = i == chosen
            // Each pill as wide as its words need, so "1080p" and "Native" never cut off.
            Box(Modifier.weight(text.length.coerceAtLeast(3).toFloat()).fillMaxHeight().clip(RoundedCornerShape(15.dp)).background(if (on) c.accent else Color.Transparent)
                .clickable(role = androidx.compose.ui.semantics.Role.RadioButton) { if (!on) onPick(i) }, contentAlignment = Alignment.Center) {
                Text(text, color = if (on) c.onAccent else MenuColors.text, fontSize = 12.sp, maxLines = 1,
                    fontWeight = if (on) androidx.compose.ui.text.font.FontWeight.Bold else null)
            }
        }
    }
}

/** "Stats for nerds" and its pin, mint while pinned. The pin takes focus only in the menu: over the
 *  stream a remote's arrows belong to the computer. */
@Composable
private fun StatsHeading(pinned: Boolean, focusable: Boolean = true, toggle: () -> Unit) {
    val source = remember { MutableInteractionSource() }
    val focused by source.collectIsFocusedAsState()
    Row(Modifier.fillMaxWidth().padding(start = MenuTokens.ICON_X.dp), verticalAlignment = Alignment.CenterVertically) {
        Text(MenuRow.STREAM_STATS.label, color = MenuColors.text, fontSize = 12.sp, maxLines = 1, modifier = Modifier.weight(1f))
        Box(Modifier.size(36.dp).semantics { contentDescription = if (pinned) "Unpin" else "Pin" }
            .focusProperties { canFocus = focusable }.clickable(source, null, onClick = toggle), contentAlignment = Alignment.Center) {
            Box(Modifier.size(28.dp).clip(RoundedCornerShape(50))
                .background(if (pinned) Color(0xFF122E26) else if (focused) MenuColors.rowPressed else Color.Transparent)
                .then(if (focused) Modifier.border(2.dp, LocalMidnight.current.accent, RoundedCornerShape(50)) else Modifier), contentAlignment = Alignment.Center) {
                Icon(painterResource(R.drawable.lucide_pin), null, Modifier.size(15.dp),
                    tint = if (pinned) LocalMidnight.current.streamAccent else MenuColors.text)
            }
        }
    }
}

/** Stats for nerds pinned over the stream: the delay and the video. Nothing but the pin takes a
 *  touch, so taps on the rest reach the computer. */
@Composable
private fun PinnedStats(state: ToolbarState, low: Boolean, modifier: Modifier, unpin: () -> Unit) {
    Column(modifier.width(256.dp).clip(RoundedCornerShape(MenuTokens.PANEL_RADIUS.dp))
        .background(MenuColors.stripFill.copy(alpha = 0.75f))
        .border(1.dp, Color(MenuTokens.LINE), RoundedCornerShape(MenuTokens.PANEL_RADIUS.dp)).padding(MenuTokens.PANEL_PADDING.dp)) {
        StatsHeading(true, focusable = false, toggle = unpin)
        DelayRows(state.delay)
        // A phone on its side is too low for one number to a line.
        if (low) Text(StreamMenuModel.pack(state.perfDetails), color = MenuColors.text, fontSize = 12.sp, lineHeight = 16.sp,
            modifier = Modifier.fillMaxWidth().padding(horizontal = MenuTokens.ICON_X.dp, vertical = 4.dp))
        else VideoRows(state.perfDetails)
    }
}

/** The video's numbers, one to a line. */
@Composable
private fun VideoRows(details: String) {
    if (details.isEmpty()) return
    Text(StreamMenuModel.VIDEO_HEADING, color = MenuColors.muted, fontSize = 12.sp,
        modifier = Modifier.fillMaxWidth().padding(start = MenuTokens.ICON_X.dp, end = MenuTokens.ICON_X.dp, top = 6.dp))
    Text(details.replace("   ·   ", "\n"), color = MenuColors.text, fontSize = 12.sp, lineHeight = 17.sp,
        modifier = Modifier.fillMaxWidth().padding(start = MenuTokens.ICON_X.dp, end = MenuTokens.ICON_X.dp, top = 4.dp, bottom = 6.dp))
}

/** The whole delay, then a bar for each part of it, as on the desktop. */
@Composable
private fun DelayRows(parts: List<Pair<String, Float>>) {
    if (parts.isEmpty()) return
    val longest = parts.maxOf { it.second }.coerceAtLeast(1f)
    val label = com.pcremote.prs.Delay::label
    Column(Modifier.fillMaxWidth().padding(horizontal = MenuTokens.ICON_X.dp).padding(top = 6.dp, bottom = 4.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Row(Modifier.semantics(mergeDescendants = true) {}) {
            Text("Delay", color = MenuColors.muted, fontSize = 12.sp, modifier = Modifier.weight(1f))
            Text(label(parts.map { it.second }.sum()), color = MenuColors.text, fontSize = 12.sp)
        }
        // One column of names and one of values, each as wide as its longest text.
        Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            Column(verticalArrangement = Arrangement.spacedBy(4.dp)) { parts.forEach { Text(it.first, color = MenuColors.text, fontSize = 12.sp, lineHeight = 16.sp, maxLines = 1) } }
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                parts.forEach { (_, ms) ->
                    Box(Modifier.fillMaxWidth().height(with(androidx.compose.ui.platform.LocalDensity.current) { 16.sp.toDp() }), contentAlignment = Alignment.CenterStart) {
                        Box(Modifier.fillMaxWidth(ms / longest).widthIn(min = 2.dp).height(8.dp).background(LocalMidnight.current.accent, RoundedCornerShape(2.dp)))
                    }
                }
            }
            Column(verticalArrangement = Arrangement.spacedBy(4.dp), horizontalAlignment = Alignment.End) { parts.forEach { Text(label(it.second), color = MenuColors.text, fontSize = 12.sp, lineHeight = 16.sp, maxLines = 1) } }
        }
    }
}

@Composable
private fun PanelHeading(text: String) {
    Text(text, color = MenuColors.muted, fontSize = 12.sp,
        modifier = Modifier.fillMaxWidth().padding(start = MenuTokens.ICON_X.dp, end = MenuTokens.ICON_X.dp, top = 6.dp, bottom = 2.dp))
}

/** The first row composed on a menu page takes this page's requester. */
private class FirstRow(val requester: FocusRequester) { var claimed = false }
private val LocalFirstRow = compositionLocalOf<FirstRow?> { null }

@Composable
internal fun StreamMenuRow(icon: Int, label: String, value: String? = null, arrow: Boolean = false,
    checked: Boolean = false, destructive: Boolean = false,
    /** A second, quieter line: whose computer it is. */
    under: String? = null, onClick: () -> Unit) {
    val color = if (destructive) MenuColors.danger else MenuColors.text
    val source = remember { MutableInteractionSource() }
    val pressed by source.collectIsPressedAsState()
    val hovered by source.collectIsHoveredAsState()
    val focused by source.collectIsFocusedAsState()
    val first = LocalFirstRow.current
    val claim = remember(first) { first != null && !first.claimed.also { first.claimed = true } }
    val trailing = checked || arrow
    val shape = RoundedCornerShape(MenuTokens.ROW_RADIUS.dp)
    Row(Modifier.fillMaxWidth().height((MenuTokens.ROW_HEIGHT + if (under != null) 12 else 0).dp).semantics { contentDescription = if (under != null) "$label, $under" else label }
        .then(if (claim) Modifier.focusRequester(first!!.requester) else Modifier)
        .clip(shape).background(if (pressed || hovered || focused) MenuColors.rowPressed else Color.Transparent)
        .then(if (focused) Modifier.border(2.dp, LocalMidnight.current.accent, shape) else Modifier)
        .hoverable(source).clickable(source, null, onClick = onClick).padding(start = MenuTokens.ICON_X.dp),
        verticalAlignment = Alignment.CenterVertically) {
        Icon(painterResource(icon), null, tint = color, modifier = Modifier.size(MenuTokens.ICON.dp))
        Spacer(Modifier.width((MenuTokens.LABEL_X - MenuTokens.ICON_X - MenuTokens.ICON).dp))
        Column(Modifier.weight(1f)) {
            Text(label, color = color, fontSize = 14.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            if (under != null) Text(under, color = MenuColors.muted, fontSize = 12.sp, lineHeight = 14.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        if (value != null) Text(value, color = MenuColors.muted, fontSize = 12.sp, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.padding(start = 8.dp).widthIn(max = 90.dp))
        if (trailing) {
            // the value ends 30 from the row edge; the 18 icon is centred 15 from it
            val end = (MenuTokens.TRAILING_CENTRE - MenuTokens.TRAILING_ICON / 2).dp
            val gap = (MenuTokens.VALUE_END_WITH_TRAILING - MenuTokens.TRAILING_ICON - MenuTokens.TRAILING_CENTRE + MenuTokens.TRAILING_ICON / 2).dp
            Spacer(Modifier.width(gap))
            Icon(painterResource(if (checked) R.drawable.lucide_check else R.drawable.lucide_chevron_right), null,
                tint = if (checked) com.pcremote.ui.theme.LocalMidnight.current.streamAccent else MenuColors.muted, modifier = Modifier.size(MenuTokens.TRAILING_ICON.dp))
            Spacer(Modifier.width(end))
        } else Spacer(Modifier.width(MenuTokens.VALUE_END.dp))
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
