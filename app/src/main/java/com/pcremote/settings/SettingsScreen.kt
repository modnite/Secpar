package com.pcremote.settings

import android.content.Intent
import android.net.Uri
import androidx.compose.foundation.background
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.*
import kotlin.math.roundToInt
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.pcremote.R
import kotlinx.coroutines.launch
import com.pcremote.home.RemoteWake
import com.pcremote.home.WakeMethod
import com.pcremote.stream2.STREAM_SIZES
import com.pcremote.stream2.sizeLabel
import com.pcremote.ui.components.*
import com.pcremote.ui.theme.LocalMidnight
import com.pcremote.ui.theme.MidnightShapes
import com.pcremote.ui.theme.rememberHaptics

private const val REPO_URL = "https://github.com/modnite/Secpar"
const val HELP_URL = "https://secpar.win/help/"

/** What the Video dropdowns offer, as the text shown. */
object SettingsOptions {
    val resolutions: List<Pair<Int, Int>> = STREAM_SIZES
    val resolutionLabels: List<String> = STREAM_SIZES.map { (w, h) -> sizeLabel(w, h) }
    val frameRateLabels: List<String> = SettingsModel.FRAME_RATES.map { "$it fps" }
    val bitrateLabels: List<String> = SettingsModel.BITRATES_MBPS.map { if (it == 0) "Automatic" else "$it Mb/s" }
    /** Short pill labels, as on the desktop. */
    val resolutionPills: List<String> = STREAM_SIZES.map { (w, h) -> if (w == 0) "Native" else if (h >= 2160) "4K" else "${h}p" }
}

/** Which Settings section is open: the avatar in the header opens General. */
object SettingsNav { var section by mutableIntStateOf(0) }

/**
 * The Settings tab, laid out like the desktop's: a segmented control for the sections, then titled
 * groups of rows with the label at the left and the value at the right.
 */
@Composable
fun SettingsPage(model: SettingsModel, onThemeChanged: () -> Unit, modifier: Modifier = Modifier,
                 updates: () -> Unit = {},
                 /** General's Account group: who is signed in, Sign out, Show me in search. */
                 account: (@Composable () -> Unit)? = null,
                 /** Whether an update is waiting: its Install button is the page's one mint button. */
                 updateReady: Boolean = false,
                 /** Two-step sign-in and Sign out everywhere, while signed in. */
                 security: (@Composable ColumnScope.() -> Unit)? = null,
                 /** Linked devices: apps signed in to the account, their pairing history and Remove. */
                 linked: (@Composable ColumnScope.() -> Unit)? = null) {
    var section by SettingsNav::section
    var theme by remember { mutableStateOf(model.theme) }
    var accent by remember { mutableStateOf(model.accent) }
    var customAccent by remember { mutableLongStateOf(model.accentCustom) }
    var haptics by remember { mutableStateOf(model.haptics) }
    var natural by remember { mutableStateOf(model.naturalScroll) }
    var pointer by remember { mutableFloatStateOf(model.pointerSpeed) }
    var deviceCursors by remember { mutableStateOf(model.deviceCursors) }
    var gyro by remember { mutableFloatStateOf(model.gyroSensitivity) }
    var resolution by remember { mutableStateOf(model.resolution) }
    var fps by remember { mutableIntStateOf(model.frameRate) }
    var bitrate by remember { mutableIntStateOf(model.bitrateMbps) }
    var fullColour by remember { mutableStateOf(model.fullColour) }
    var codec by remember { mutableStateOf(model.codec) }
    val hevc = remember { runCatching { "hevc" in com.pcremote.prs.CodecPicker.supported() }.getOrDefault(true) }
    var padKind by remember { mutableStateOf(model.padKind) }
    var escapeKeys by remember { mutableStateOf(model.escapeKeys) }
    var fastest by remember { mutableStateOf(model.fastestFrames) }
    var stylusPen by remember { mutableStateOf(model.stylusPen) }
    var smoothScroll by remember { mutableStateOf(model.smoothScroll) }
    var pauseOthers by remember { mutableStateOf(model.pauseOtherSound) }
    var audio by remember { mutableStateOf(model.playHostAudio) }
    var clipboard by remember { mutableStateOf(model.shareClipboard) }
    var copiedPasswords by remember { mutableStateOf(model.shareCopiedPasswords) }
    var micSource by remember { mutableStateOf(model.micSource) }
    var camSource by remember { mutableStateOf(model.camSource) }
    var camHeight by remember { mutableStateOf(model.camHeight) }
    val ctx = LocalContext.current
    val c = LocalMidnight.current

    // Client is how this device streams and controls, General is the account and the app itself.
    val sections = listOf("Client", "General")
    val icons = listOf(R.drawable.lucide_monitor, R.drawable.lucide_settings)
    val body: @Composable () -> Unit = {
        Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(bottom = 24.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp)) {
            when (section.coerceIn(0, 1)) {
                0 -> {
                    GroupText("Picture") {
                        // Smallest first, Native last, as on the desktop. A very narrow phone gets a dropdown.
                        val sizes = SettingsOptions.resolutions.reversed()
                        val narrow = androidx.compose.ui.platform.LocalConfiguration.current.screenWidthDp < 360
                        Hint("The size of the picture asked for. Native is the computer's own screen size.") {
                            if (narrow) FlatDropdown(stringResource(R.string.pcr_resolution), SettingsOptions.resolutionPills.reversed()[sizes.indexOf(resolution).coerceAtLeast(0)],
                                SettingsOptions.resolutionPills.reversed(), { i -> resolution = sizes[i]; model.resolution = resolution },
                                Modifier.fillMaxWidth().padding(end = 8.dp, top = 6.dp))
                            else PillsRow(stringResource(R.string.pcr_resolution), SettingsOptions.resolutionPills.reversed(),
                                sizes.indexOf(resolution)) { i ->
                                resolution = sizes[i]; model.resolution = resolution
                            }
                        }
                        Hint("Frames per second asked for. Higher is smoother and uses more data.") {
                            PillsRow(stringResource(R.string.pcr_frame_rate), SettingsModel.FRAME_RATES.map { "$it" },
                                SettingsModel.FRAME_RATES.indexOf(fps)) { i ->
                                fps = SettingsModel.FRAME_RATES[i]; model.frameRate = fps
                            }
                        }
                        // A stepped slider with the value in mint, as on the desktop.
                        Hint("The most video data per second. Automatic picks it from the size and frame rate and lowers it on a weak network.") {
                            BitrateRow("Bitrate", bitrate) { bitrate = it; model.bitrateMbps = it }
                        }
                        Hint("Sharper coloured text, at about twice the data.") {
                            SwitchRow("Full colour (4:4:4)", fullColour) { fullColour = it; model.fullColour = it }
                        }
                        Hint("HEVC looks better at the same bitrate. Automatic uses it when both devices can.") {
                            val codecs = SettingsModel.CODECS.filter { hevc || it.first != "hevc" }
                            PillsRow("Codec", codecs.map { it.second }, codecs.indexOfFirst { it.first == codec }.coerceAtLeast(0)) { i ->
                                codec = codecs[i].first; model.codec = codec
                            }
                        }
                        Hint("Fastest shows each frame at once. Even spaces them out.") {
                            PillsRow("Frame pacing", listOf("Even", "Fastest"), if (fastest) 1 else 0) { i ->
                                fastest = i == 1; model.fastestFrames = fastest
                            }
                        }
                    }
                    GroupText("Sound and clipboard") {
                        Hint("Plays the computer's sound on this device.") {
                            SwitchRow("Play sound here", audio) { audio = it; model.playHostAudio = it }
                        }
                        Hint("Music on this device pauses while the computer plays sound.") {
                            SwitchRow("Pause other sound", pauseOthers) { pauseOthers = it; model.pauseOtherSound = it }
                        }
                        Hint("Copy on one device, paste on the other.") {
                            SwitchRow("Share clipboard", clipboard) { clipboard = it; model.shareClipboard = it }
                        }
                        if (clipboard) {
                            Hint("Password managers mark what they copy. Off, it stays on this device.") {
                                SwitchRow("Share copied passwords", copiedPasswords) { copiedPasswords = it; model.shareCopiedPasswords = it }
                            }
                        }
                    }
                    // What the stream bar's microphone and camera send. The bar can change them too.
                    // The heading names only what the card holds: no camera picker with a single camera.
                    val mics = remember { com.pcremote.stream2.MicSources.list(ctx) }
                    val cams = remember { com.pcremote.stream2.CamSources.list(ctx) }
                    GroupText(if (cams.size > 1) "Microphone and camera" else "Microphone") {
                        Hint("The microphone sent when you turn it on in the stream bar.") {
                            DeviceRow(if (cams.size > 1) "Microphone" else "", false, micSource, mics.firstOrNull { it.id == micSource }?.label ?: mics.first().label, mics.map { it.label }) { i ->
                                micSource = mics[i].id; model.micSource = micSource
                            }
                        }
                        if (cams.size > 1) Hint("The camera sent when you turn it on in the stream bar.") {
                            DeviceRow("Camera", true, camSource, cams.firstOrNull { it.id == camSource }?.label ?: "Not connected", cams.map { it.label }) { i ->
                                camSource = cams[i].id; model.camSource = camSource
                            }
                        }
                        if (cams.size > 1) Hint("The size of the camera's picture on the other computer. 1080p needs about twice the bandwidth.") {
                            PillsRow("Camera size", listOf("720p", "1080p"), if (camHeight == 1080) 1 else 0) { i ->
                                camHeight = if (i == 1) 1080 else 720; model.camHeight = camHeight
                            }
                        }
                    }
                    GroupText("Touch") {
                        Hint("A small buzz on taps and clicks.") {
                            SwitchRow(stringResource(R.string.pcr_haptics), haptics) { haptics = it; model.haptics = it }
                        }
                        Hint("Two-finger scrolling moves the page the way your fingers go.") {
                            SwitchRow(stringResource(R.string.pcr_natural_scroll), natural) { natural = it; model.naturalScroll = it }
                        }
                        Hint("Two-finger scrolling in small steps. Off sends whole wheel steps.") {
                            SwitchRow("Smooth scrolling", smoothScroll) { smoothScroll = it; model.smoothScroll = it }
                        }
                        if (remember { com.pcremote.stream2.StylusModel.present() }) Hint("Pressure and tilt for drawing. Off makes it a mouse.") {
                            SwitchRow("Pen pressure", stylusPen) { stylusPen = it; model.stylusPen = it }
                        }
                        Hint("How far the pointer moves for each swipe on the trackpad.") {
                            SliderRow(R.string.pcr_pointer_speed, pointer, 0.5f..3f) { pointer = it; model.pointerSpeed = it }
                        }
                        Hint("How much tilting the device moves a controller's gyro aim.") {
                            SliderRow(R.string.pcr_gyro_sensitivity, gyro, 0.25f..3f) { gyro = it; model.gyroSensitivity = it }
                        }
                    }
                    GroupText("Keyboard and mouse") {
                        // A hardware keyboard's chords that stay on this device: + Q disconnects, + S hides the button.
                        val all = com.pcremote.stream2.EscapeKeys.entries
                        Hint("Hold these on a keyboard to get it back during a stream.") {
                            PillsRow("Release keys", all.map { it.label }, all.indexOf(escapeKeys)) { i ->
                                escapeKeys = all[i]; model.escapeKeys = escapeKeys
                            }
                        }
                        // Text, hand and resize cursors from the computer: its picture of them, or this device's own.
                        Hint("Text, hand and resize pointers as the computer draws them, or as this device does.") {
                            PillsRow("Cursor", listOf("Host's arrow", "My arrow"), if (deviceCursors) 1 else 0) { i ->
                                deviceCursors = i == 1; model.deviceCursors = deviceCursors
                            }
                        }
                    }
                    GroupText("Controllers") {
                        Hint("The controller the computer sees when you use one here.") {
                            PillsRow("Appears as", PadKinds.ALL.map { it.second }, PadKinds.ALL.indexOfFirst { it.first == padKind }) { i ->
                                padKind = PadKinds.ALL[i].first; model.padKind = padKind
                            }
                        }
                    }
                    WakeGroup()
                    UnlockGroup()
                }
                else -> {
                    account?.invoke()
                    Group(R.string.pcr_set_appearance) {
                        val themes = listOf(ThemeChoice.SYSTEM to R.string.pcr_theme_system, ThemeChoice.DARK to R.string.pcr_theme_dark,
                            ThemeChoice.OLED to R.string.pcr_theme_oled, ThemeChoice.LIGHT to R.string.pcr_theme_light)
                        Hint("System follows this device's light or dark mode.") {
                            PillsRow("Theme", themes.map { stringResource(it.second) }, themes.indexOfFirst { it.first == theme }.coerceAtLeast(0)) { i ->
                                theme = themes[i].first; model.theme = theme; onThemeChanged()
                            }
                        }
                        Hint("Buttons, highlights and the stream bar.") {
                            AccentRow(accent, customAccent) { a -> accent = a; model.accent = a; onThemeChanged() }
                        }
                        if (accent == AccentChoice.CUSTOM) Hint("Made lighter or darker where needed to stay readable.") {
                            CustomColourRow(customAccent) { v -> customAccent = v; model.accentCustom = v; onThemeChanged() }
                        }
                    }
                    if (security != null || linked != null) GroupText("Security") {
                        security?.invoke(this)
                        linked?.let { Text("Linked devices", color = c.text, style = MaterialTheme.typography.bodyMedium,
                            modifier = Modifier.padding(top = 6.dp)); it() }
                    }
                    GroupText("About") {
                        // As on the desktop: the logo, the version, where updates stand, and one button.
                        val update by com.pcremote.update.Updater.state.collectAsState()
                        Row(Modifier.fillMaxWidth().heightIn(min = 64.dp), verticalAlignment = Alignment.CenterVertically) {
                            Column(Modifier.weight(1f).padding(end = 8.dp)) {
                                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                    // On a small phone with Install showing, the logo gives way so the version stays on one line.
                                    com.pcremote.ui.components.SecparWordmark(Modifier.weight(1f, fill = false).widthIn(max = 100.dp).height(24.dp))
                                    Text(com.pcremote.BuildConfig.VERSION_NAME.replace('-', ' '), color = c.text,
                                        style = com.pcremote.ui.theme.displayStyle(16), maxLines = 1, softWrap = false)
                                }
                                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                    if (update.busy && !update.downloading) CircularProgressIndicator(Modifier.size(11.dp), color = c.textDim, strokeWidth = 1.5.dp)
                                    Text(update.line(), color = when { update.failed -> c.warn; update.release != null && !update.busy -> c.accent; else -> c.textDim },
                                        style = MaterialTheme.typography.bodySmall)
                                }
                            }
                            if (updateReady) PrimaryButton("Install ${update.release?.version?.replace('-', ' ').orEmpty()}", updates, compact = true)
                            else GhostButton("Check now", { com.pcremote.update.Updater.checkNow(ctx) }, compact = true, enabled = !update.busy)
                        }
                        com.pcremote.update.DownloadBar(update)
                        LinkRow(R.string.pcr_help) { ctx.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(HELP_URL))) }
                        LinkRow(R.string.pcr_source) { ctx.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(REPO_URL))) }
                    }
                    GroupText("Logs") {
                        // As on the desktop: send now, send after each session (opt-in), view a saved copy.
                        val scope = rememberCoroutineScope()
                        var busy by remember { mutableStateOf(false) }
                        var note by remember { mutableStateOf<String?>(null) }
                        var sessionLogs by remember { mutableStateOf(model.sendSessionLogs) }
                        var viewing by remember { mutableStateOf<com.pcremote.account.Diagnostics.Saved?>(null) }
                        Hint("Sends this device's recent logs to the developer.") { SettingRow("Send logs to Secpar") {
                            GhostButton("Send", {
                                busy = true
                                scope.launch { note = com.pcremote.account.Diagnostics.send(ctx); busy = false }
                            }, compact = true, enabled = !busy)
                        } }
                        Hint("Sends the logs by themselves after each session ends.") { SwitchRow("Auto-send logs", sessionLogs) { sessionLogs = it; model.sendSessionLogs = it } }
                        Hint("Saves this device's logs to a folder and opens them here.") { SettingRow("View logs") {
                            GhostButton("Open", {
                                busy = true
                                scope.launch {
                                    com.pcremote.account.Diagnostics.save(ctx)
                                        .onSuccess { viewing = it; note = null }
                                        .onFailure { note = "Couldn't save the log" }
                                    busy = false
                                }
                            }, compact = true, enabled = !busy)
                        } }
                        note?.let { Text(it, color = c.textDim, style = MaterialTheme.typography.bodySmall, modifier = Modifier.padding(end = 8.dp, bottom = 8.dp)) }
                        viewing?.let { LogViewer(it) { viewing = null } }
                    }
                }
            }
        }
    }
    if (com.pcremote.home.LocalWide.current) {
        // A wide window: the desktop's Settings, the sections down a side list and the page beside it.
        // The side list and the page centred together, as Computers and Friends are.
        Row(modifier.fillMaxSize().wrapContentWidth(Alignment.CenterHorizontally).widthIn(max = 1110.dp).fillMaxWidth()
            .padding(start = 20.dp, end = 20.dp, top = 16.dp)) {
            Column(Modifier.width(230.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                sections.forEachIndexed { i, title ->
                    SideNavRow(icons[i], title, i == section.coerceIn(0, 1)) { section = i }
                }
            }
            Spacer(Modifier.width(20.dp))
            Box(Modifier.weight(1f)) { Column(Modifier.widthIn(max = 820.dp).fillMaxWidth()) {
                Text(sections[section.coerceIn(0, 1)], color = c.text, style = com.pcremote.ui.theme.displayStyle(28),
                    modifier = Modifier.padding(bottom = 12.dp))
                body()
            } }
        }
    } else Column(modifier.fillMaxSize().padding(start = 20.dp, end = 20.dp, top = 8.dp)) {
        SegmentedControl(sections, section.coerceIn(0, 1)) { section = it }
        Spacer(Modifier.height(10.dp))
        body()
    }
}

/** One section in the wide Settings side list: glyph and title, the chosen one with a mint edge. */
@Composable
private fun SideNavRow(@androidx.annotation.DrawableRes icon: Int, title: String, on: Boolean, onClick: () -> Unit) {
    val c = LocalMidnight.current
    Row(Modifier.fillMaxWidth().height(56.dp).focusRing(MidnightShapes.control).clip(MidnightShapes.control)
        .background(if (on) c.surface else androidx.compose.ui.graphics.Color.Transparent)
        .hoverSurface(MidnightShapes.control, enabled = !on)
        .clickable(role = androidx.compose.ui.semantics.Role.Tab, onClick = onClick), verticalAlignment = Alignment.CenterVertically) {
        Spacer(Modifier.width(5.dp))
        Box(Modifier.width(3.dp).height(28.dp).clip(MidnightShapes.pill).background(if (on) c.accent else androidx.compose.ui.graphics.Color.Transparent))
        Spacer(Modifier.width(10.dp))
        Icon(painterResource(icon), null, tint = if (on) c.accent else c.textDim, modifier = Modifier.size(18.dp))
        Spacer(Modifier.width(12.dp))
        Text(title, color = c.text, style = if (on) com.pcremote.ui.theme.chosenStyle(14) else MaterialTheme.typography.bodyMedium, maxLines = 1)
    }
}

/** A label over one row of pills on a dark 3 dp track; the chosen one mint in Inter Bold, as on the desktop. */
@Composable
private fun PillsRow(label: String?, options: List<String>, chosen: Int, onPick: (Int) -> Unit) {
    val c = LocalMidnight.current
    val h = rememberHaptics()
    Column(Modifier.fillMaxWidth().padding(end = 8.dp, top = 6.dp, bottom = 8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        label?.let { HintLabel(it, c.text, MaterialTheme.typography.bodyMedium) }
        // Scrolls sideways on a narrow phone rather than wrapping onto a second row. The track is drawn
        // outside the scroll so it keeps its round ends; inside it, 480p to Native fit a 411 dp phone.
        Row(Modifier.clip(MidnightShapes.pill).background(c.bg).horizontalScroll(rememberScrollState()).padding(3.dp),
            horizontalArrangement = Arrangement.spacedBy(3.dp)) {
            options.forEachIndexed { i, text ->
                val on = i == chosen
                Box(Modifier.height(34.dp).clip(MidnightShapes.pill).background(if (on) c.accent else androidx.compose.ui.graphics.Color.Transparent)
                    .clickable(role = androidx.compose.ui.semantics.Role.RadioButton) { h.tick(); onPick(i) }
                    .padding(horizontal = 8.dp), contentAlignment = Alignment.Center) {
                    Text(text, color = if (on) c.onAccent else c.text, maxLines = 1,
                        style = if (on) com.pcremote.ui.theme.chosenStyle(13) else MaterialTheme.typography.bodyMedium.copy(fontSize = 13.sp))
                }
            }
        }
    }
}

/** A labelled 0..1 slider over a colour gradient, its thumb a ring: one channel of the picker. */
@Composable
private fun GradientSlider(label: String, at: Float, track: androidx.compose.ui.graphics.Brush, onChange: (Float) -> Unit) {
    val c = LocalMidnight.current
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Text(label, color = c.textDim, style = MaterialTheme.typography.bodySmall)
        androidx.compose.foundation.Canvas(Modifier.fillMaxWidth().height(28.dp)
            .semantics { contentDescription = label; stateDescription = "${(at * 100).roundToInt()}%" }
            .pointerInput(Unit) {
                detectTapGestures { onChange((it.x / size.width).coerceIn(0f, 1f)) }
            }
            .pointerInput(Unit) {
                detectHorizontalDragGestures { change, _ -> onChange((change.position.x / size.width).coerceIn(0f, 1f)) }
            }) {
            val r = size.height / 2
            drawRoundRect(track, topLeft = androidx.compose.ui.geometry.Offset(0f, size.height * 0.2f),
                size = androidx.compose.ui.geometry.Size(size.width, size.height * 0.6f),
                cornerRadius = androidx.compose.ui.geometry.CornerRadius(size.height * 0.3f))
            val x = (at.coerceIn(0f, 1f) * (size.width - 2 * r)) + r
            drawCircle(androidx.compose.ui.graphics.Color.White, r - 2.dp.toPx(), androidx.compose.ui.geometry.Offset(x, r),
                style = androidx.compose.ui.graphics.drawscope.Stroke(3.dp.toPx()))
            drawCircle(androidx.compose.ui.graphics.Color.Black.copy(alpha = 0.5f), r - 0.5.dp.toPx(), androidx.compose.ui.geometry.Offset(x, r),
                style = androidx.compose.ui.graphics.drawscope.Stroke(1.dp.toPx()))
        }
    }
}

/** The accent as round swatches under its name, the chosen one ringed, as on the desktop. The last
 *  one, with a ring of hues, is the custom colour. One row when they fit, else two of five. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun AccentRow(chosen: AccentChoice, custom: Long, onPick: (AccentChoice) -> Unit) {
    val c = LocalMidnight.current
    val h = rememberHaptics()
    Column(Modifier.fillMaxWidth().padding(end = 8.dp, top = 6.dp, bottom = 8.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        HintLabel("Accent", c.text, MaterialTheme.typography.bodyMedium)
        BoxWithConstraints(Modifier.fillMaxWidth()) {
            val perRow = if (maxWidth >= 44.dp * AccentChoice.entries.size) AccentChoice.entries.size else 5
            FlowRow(horizontalArrangement = Arrangement.spacedBy(4.dp), verticalArrangement = Arrangement.spacedBy(4.dp), maxItemsInEachRow = perRow) {
                AccentChoice.entries.forEach { a ->
                    val colour = androidx.compose.ui.graphics.Color(if (c.isDark) com.pcremote.ui.theme.Accents.dark(a, custom).first
                        else com.pcremote.ui.theme.Accents.light(a, custom).first)
                    val on = a == chosen
                    val name = a.name.lowercase().replaceFirstChar { it.uppercase() }
                    val circle = androidx.compose.foundation.shape.CircleShape
                    Box(Modifier.size(40.dp).clip(circle)
                        .clickable(role = androidx.compose.ui.semantics.Role.RadioButton) { if (!on) { h.tick(); onPick(a) } }
                        .semantics { contentDescription = name; selected = on }, contentAlignment = Alignment.Center) {
                        if (a == AccentChoice.CUSTOM) {
                            Box(Modifier.size(30.dp).border(if (on) 3.dp else 2.5.dp, HUES, circle))
                            Box(Modifier.size(if (on) 16.dp else 18.dp).clip(circle).background(colour))
                        } else {
                            if (on) Box(Modifier.size(30.dp).border(2.dp, colour, circle))
                            Box(Modifier.size(if (on) 20.dp else 24.dp).clip(circle).background(colour))
                        }
                    }
                }
            }
        }
    }
}

/** A ring of hues: the colour picker's own mark. */
private val HUES = androidx.compose.ui.graphics.Brush.sweepGradient(
    (0..12).map { androidx.compose.ui.graphics.Color.hsv((it * 30f) % 360f, 0.75f, 1f) })

/** The picked colour as a chip and its hex; tapping opens the picker. */
@Composable
private fun CustomColourRow(colour: Long, onChange: (Long) -> Unit) {
    val c = LocalMidnight.current
    var open by remember { mutableStateOf(false) }
    val hex = "#%06x".format(colour and 0xFFFFFF)
    Row(Modifier.fillMaxWidth().padding(end = 8.dp, top = 2.dp, bottom = 8.dp), verticalAlignment = Alignment.CenterVertically) {
        HintLabel("Custom colour", c.text, MaterialTheme.typography.bodyMedium, Modifier.weight(1f))
        Row(Modifier.clip(MidnightShapes.pill).clickable { open = true }.background(c.surfaceHigh).padding(horizontal = 12.dp, vertical = 6.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Box(Modifier.size(20.dp).clip(androidx.compose.foundation.shape.CircleShape).background(androidx.compose.ui.graphics.Color(colour)))
            Text(hex, color = c.text, style = MaterialTheme.typography.bodyMedium)
        }
    }
    if (open) ColourPicker(colour, onDismiss = { open = false }) { onChange(it); open = false }
}

/** Hue, saturation and brightness sliders over a preview, and the hex to type one in. */
@Composable
internal fun ColourPicker(start: Long, onDismiss: () -> Unit, onDone: (Long) -> Unit) {
    val c = LocalMidnight.current
    val hsv = remember { FloatArray(3).also { android.graphics.Color.colorToHSV((start and 0xFFFFFFFF).toInt(), it) } }
    var hue by remember { mutableFloatStateOf(hsv[0]) }
    var sat by remember { mutableFloatStateOf(hsv[1]) }
    var value by remember { mutableFloatStateOf(hsv[2]) }
    val argb = android.graphics.Color.HSVToColor(floatArrayOf(hue, sat, value)).toLong() and 0xFFFFFFFF
    var hex by remember { mutableStateOf("#%06x".format(start and 0xFFFFFF)) }
    AlertDialog(onDismissRequest = onDismiss, containerColor = c.surface,
        title = { Text("Custom colour", color = c.text) },
        text = {
            Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Box(Modifier.fillMaxWidth().height(40.dp).clip(MidnightShapes.pill).background(androidx.compose.ui.graphics.Color(argb)))
                fun hexOf(h: Float, s: Float, v: Float) = "#%06x".format(android.graphics.Color.HSVToColor(floatArrayOf(h, s, v)) and 0xFFFFFF)
                val C = androidx.compose.ui.graphics.Color
                GradientSlider("Hue", hue / 359f, androidx.compose.ui.graphics.Brush.horizontalGradient((0..6).map { C.hsv(it * 60f % 360f, 1f, 1f) })) {
                    hue = it * 359f; hex = hexOf(hue, sat, value) }
                GradientSlider("Saturation", sat, androidx.compose.ui.graphics.Brush.horizontalGradient(listOf(C.hsv(hue, 0f, value), C.hsv(hue, 1f, value)))) {
                    sat = it; hex = hexOf(hue, sat, value) }
                GradientSlider("Brightness", value, androidx.compose.ui.graphics.Brush.horizontalGradient(listOf(C.Black, C.hsv(hue, sat, 1f)))) {
                    value = it; hex = hexOf(hue, sat, value) }
                OutlinedTextField(hex, { t ->
                    hex = t.take(7)
                    val v = hex.removePrefix("#").takeIf { it.length == 6 }?.toLongOrNull(16)
                    if (v != null) {
                        val out = FloatArray(3); android.graphics.Color.colorToHSV((v or 0xFF000000).toInt(), out)
                        hue = out[0]; sat = out[1]; value = out[2]
                    }
                }, singleLine = true, label = { Text("Hex") }, modifier = Modifier.fillMaxWidth())
            }
        },
        confirmButton = { TextButton({ onDone(argb or 0xFF000000) }) { Text("Done", color = c.accent) } },
        dismissButton = { TextButton(onDismiss) { Text("Cancel", color = c.textDim) } })
}

/** Bitrate as a slider over the offered steps, the value in mint at the right. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun BitrateRow(label: String, mbps: Int, onChange: (Int) -> Unit) {
    val c = LocalMidnight.current
    val steps = SettingsModel.BITRATES_MBPS
    val at = steps.indexOf(mbps).coerceAtLeast(0)
    val source = remember { MutableInteractionSource() }
    Column(Modifier.fillMaxWidth().padding(end = 8.dp, top = 6.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            HintLabel(label, c.text, MaterialTheme.typography.bodyMedium, Modifier.weight(1f))
            Text(if (mbps == 0) "Automatic" else "$mbps Mb/s", color = c.accent, style = com.pcremote.ui.theme.displayStyle(15))
        }
        val colors = SliderDefaults.colors(thumbColor = c.accent, activeTrackColor = c.accent, inactiveTrackColor = c.surfaceHigh,
            activeTickColor = androidx.compose.ui.graphics.Color.Transparent, inactiveTickColor = androidx.compose.ui.graphics.Color.Transparent)
        Slider(at.toFloat(), { v -> val i = v.roundToInt().coerceIn(0, steps.lastIndex); if (steps[i] != mbps) onChange(steps[i]) },
            valueRange = 0f..steps.lastIndex.toFloat(), steps = (steps.size - 2).coerceAtLeast(0), interactionSource = source, colors = colors,
            thumb = { SliderDefaults.Thumb(source, colors = colors, thumbSize = DpSize(16.dp, 16.dp)) },
            track = { state -> SliderDefaults.Track(state, Modifier.height(4.dp), colors = colors, drawStopIndicator = null, thumbTrackGapSize = 0.dp) })
    }
}

/** Wake from the phone: on the network, through an HTTPS link, or through Home Assistant. */
@Composable
private fun WakeGroup() {
    val c = LocalMidnight.current
    val ctx = LocalContext.current
    val ha = remember { com.pcremote.home.HomeAssistant.get(ctx) }
    val remote = remember { RemoteWake.get(ctx) }
    var method by remember { mutableStateOf(remote.method) }
    var url by remember(method) { mutableStateOf(if (method == WakeMethod.HOME_ASSISTANT) ha.url else remote.url) }
    var token by remember(method) { mutableStateOf(if (method == WakeMethod.HOME_ASSISTANT) ha.token else remote.token) }
    var saved by remember(method) { mutableStateOf(false) }
    var invalid by remember { mutableStateOf(false) }
    Group(R.string.pcr_set_wake) {
        WakeMethod.entries.forEach { option ->
            Row(Modifier.fillMaxWidth().heightIn(min = 48.dp).clickable { method = option; remote.method = option; invalid = false },
                verticalAlignment = Alignment.CenterVertically) {
                RadioButton(selected = option == method, onClick = null)
                Spacer(Modifier.width(10.dp))
                Hint(when (option) {
                    WakeMethod.LOCAL -> "Wakes the computer from this network."
                    WakeMethod.WEBHOOK -> "Opens your link to wake the computer from anywhere."
                    WakeMethod.HOME_ASSISTANT -> "Asks your Home Assistant to wake the computer."
                }) {
                    HintLabel(stringResource(when (option) {
                        WakeMethod.LOCAL -> R.string.secpar_wake_local
                        WakeMethod.WEBHOOK -> R.string.secpar_wake_webhook
                        WakeMethod.HOME_ASSISTANT -> R.string.secpar_wake_ha
                    }), c.text, MaterialTheme.typography.bodyMedium)
                }
            }
        }
        if (method != WakeMethod.LOCAL) {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                FlatField(url, { url = it; saved = false; invalid = false }, stringResource(if (method == WakeMethod.WEBHOOK) R.string.secpar_wake_link else R.string.pcr_ha_url),
                    Modifier.fillMaxWidth(), masked = true, isError = invalid)
                if (invalid) Text(stringResource(R.string.secpar_wake_https), color = c.bad, style = MaterialTheme.typography.bodySmall)
                FlatField(token, { token = it; saved = false }, stringResource(R.string.secpar_wake_token), Modifier.fillMaxWidth(), masked = true)
                GhostButton(stringResource(if (saved) R.string.pcr_saved else R.string.pcr_save), {
                    if (method == WakeMethod.WEBHOOK) {
                        invalid = !RemoteWake.validUrl(url)
                        if (!invalid) { remote.url = url; remote.token = token; saved = true }
                    } else { ha.url = url; ha.token = token; saved = true }
                }, icon = if (saved) R.drawable.lucide_check else null)
            }
        }
    }
}

/** PINs kept behind the fingerprint, one per computer. */
@Composable
private fun UnlockGroup() {
    val c = LocalMidnight.current
    val ctx = LocalContext.current
    val pcs = remember { com.pcremote.agent.PcStore.get(ctx).all() }
    var tick by remember { mutableIntStateOf(0) }
    Group(R.string.pcr_set_unlock) {
        key(tick) {
            val saved = pcs.filter { com.pcremote.agent.PinVault.has(ctx, it.id) }
            if (saved.isEmpty()) Text(stringResource(R.string.pcr_unlock_none), color = c.textDim, style = MaterialTheme.typography.bodyMedium)
            saved.forEach { pc ->
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    Text(pc.name, color = c.text, style = MaterialTheme.typography.bodyMedium, maxLines = 1,
                        overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
                    GhostButton(stringResource(R.string.pcr_forget), { com.pcremote.agent.PinVault.forget(ctx, pc.id); tick++ }, tint = c.bad, compact = true)
                }
            }
        }
    }
}

/** Settings group as on the desktop: surface, one quiet border, a 12sp muted title, then rows. */
@Composable
private fun Group(title: Int, content: @Composable ColumnScope.() -> Unit) = GroupText(stringResource(title), content)

@Composable
private fun GroupText(title: String, content: @Composable ColumnScope.() -> Unit) {
    val c = LocalMidnight.current
    Column(Modifier.fillMaxWidth().clip(MidnightShapes.card).background(c.surface)
        .padding(start = 14.dp, end = 6.dp, top = 12.dp, bottom = 6.dp)) {
        Text(title, color = c.text, style = com.pcremote.ui.theme.displayStyle(15))
        content()
    }
}

@Composable
private fun Segment(text: String, selected: Boolean, modifier: Modifier, onClick: () -> Unit) {
    val c = LocalMidnight.current
    val h = rememberHaptics()
    Box(modifier.minimumInteractiveComponentSize().height(32.dp).clip(MidnightShapes.control).background(if (selected) c.accent else c.surfaceHigh)
        .clickable { h.tick(); onClick() }, contentAlignment = Alignment.Center) {
        Text(text, color = if (selected) c.onAccent else c.text, style = MaterialTheme.typography.labelLarge)
    }
}

@Composable
private fun LinkRow(title: Int, onClick: () -> Unit) {
    val c = LocalMidnight.current
    Row(Modifier.fillMaxWidth().heightIn(min = 48.dp).clickable(onClick = onClick), verticalAlignment = Alignment.CenterVertically) {
        Text(stringResource(title), color = c.text, style = MaterialTheme.typography.bodyMedium, modifier = Modifier.weight(1f))
        Icon(painterResource(R.drawable.lucide_chevron_right), null, tint = c.textDim, modifier = Modifier.size(18.dp))
    }
}

/** Label and value (12 muted) over a flat slider: 4dp track, 16dp thumb, no halo. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun SliderRow(title: Int, value: Float, range: ClosedFloatingPointRange<Float>, onChange: (Float) -> Unit) {
    val c = LocalMidnight.current
    val source = remember { MutableInteractionSource() }
    Column {
        Row(verticalAlignment = Alignment.CenterVertically) {
            HintLabel(stringResource(title), c.text, MaterialTheme.typography.bodyMedium, Modifier.weight(1f))
            Text("%.1f×".format(value), color = c.textDim, style = MaterialTheme.typography.bodySmall)
        }
        val colors = SliderDefaults.colors(thumbColor = c.accent, activeTrackColor = c.accent, inactiveTrackColor = c.surfaceHigh)
        Slider(value, onChange, valueRange = range, interactionSource = source, colors = colors,
            thumb = { SliderDefaults.Thumb(source, colors = colors, thumbSize = DpSize(16.dp, 16.dp)) },
            track = { state -> SliderDefaults.Track(state, Modifier.height(4.dp), colors = colors, drawStopIndicator = null, thumbTrackGapSize = 0.dp) })
    }
}
