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
    val bitrateLabels: List<String> = SettingsModel.BITRATES_MBPS.map { "$it Mbps" }
    /** Short pill labels, as on the desktop. */
    val resolutionPills: List<String> = STREAM_SIZES.map { (w, h) -> if (w == 0) "Native" else if (h >= 2160) "4K" else "${h}p" }
}

/**
 * The Settings tab, laid out like the desktop's: a segmented control for the sections, then titled
 * groups of rows with the label at the left and the value at the right.
 */
@Composable
fun SettingsPage(model: SettingsModel, onThemeChanged: () -> Unit, modifier: Modifier = Modifier,
                 computers: List<Pair<String, String>> = emptyList(), forget: (String) -> Unit = {}, updates: () -> Unit = {},
                 /** Two-step sign-in and Sign out everywhere, while signed in. */
                 security: (@Composable ColumnScope.() -> Unit)? = null,
                 /** Linked devices: apps signed in to the account, their pairing history and Remove. */
                 linked: (@Composable ColumnScope.() -> Unit)? = null) {
    var section by rememberSaveable { mutableIntStateOf(0) }
    var theme by remember { mutableStateOf(model.theme) }
    var haptics by remember { mutableStateOf(model.haptics) }
    var natural by remember { mutableStateOf(model.naturalScroll) }
    var pointer by remember { mutableFloatStateOf(model.pointerSpeed) }
    var deviceCursors by remember { mutableStateOf(model.deviceCursors) }
    var gyro by remember { mutableFloatStateOf(model.gyroSensitivity) }
    var resolution by remember { mutableStateOf(model.resolution) }
    var fps by remember { mutableIntStateOf(model.frameRate) }
    var bitrate by remember { mutableIntStateOf(model.bitrateMbps) }
    var fullColour by remember { mutableStateOf(model.fullColour) }
    var padKind by remember { mutableStateOf(model.padKind) }
    var escapeKeys by remember { mutableStateOf(model.escapeKeys) }
    var audio by remember { mutableStateOf(model.playHostAudio) }
    var clipboard by remember { mutableStateOf(model.shareClipboard) }
    var micSource by remember { mutableStateOf(model.micSource) }
    var camSource by remember { mutableStateOf(model.camSource) }
    val ctx = LocalContext.current
    val c = LocalMidnight.current

    // Client is how this phone streams, Controls is touch and pads, General is the app itself.
    val sections = listOf("Client" to "Streams on this device", "Controls" to "Touch, mouse and pads", "General" to "Appearance, security, updates, logs")
    val icons = listOf(R.drawable.lucide_monitor, R.drawable.lucide_gamepad_2, R.drawable.lucide_settings)
    val body: @Composable () -> Unit = {
        Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(bottom = 24.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp)) {
            when (section.coerceIn(0, 2)) {
                0 -> {
                    GroupText("Stream") {
                        // Smallest first, Native last, as on the desktop.
                        val sizes = SettingsOptions.resolutions.reversed()
                        PillsRow(stringResource(R.string.pcr_resolution), SettingsOptions.resolutionPills.reversed(),
                            sizes.indexOf(resolution)) { i ->
                            resolution = sizes[i]; model.resolution = resolution
                        }
                        PillsRow(stringResource(R.string.pcr_frame_rate), SettingsModel.FRAME_RATES.map { "$it" },
                            SettingsModel.FRAME_RATES.indexOf(fps)) { i ->
                            fps = SettingsModel.FRAME_RATES[i]; model.frameRate = fps
                        }
                        // A stepped slider with the value in mint, as on the desktop.
                        BitrateRow(stringResource(R.string.pcr_bitrate_limit), bitrate) { bitrate = it; model.bitrateMbps = it }
                        SwitchRow("Full colour (4:4:4)", fullColour) { fullColour = it; model.fullColour = it }
                    }
                    GroupText("Sound and clipboard") {
                        SwitchRow("Play sound here", audio) { audio = it; model.playHostAudio = it }
                        SwitchRow("Share clipboard", clipboard) { clipboard = it; model.shareClipboard = it }
                    }
                    GroupText("Microphone and camera") {
                        // What the stream bar's microphone and camera send. The bar can change them too.
                        val mics = remember { com.pcremote.stream2.MicSources.list(ctx) }
                        val cams = remember { com.pcremote.stream2.CamSources.list(ctx) }
                        FlatDropdown("Microphone", mics.firstOrNull { it.id == micSource }?.label ?: mics.first().label, mics.map { it.label },
                            { i -> micSource = mics[i].id; model.micSource = micSource }, Modifier.fillMaxWidth().padding(end = 8.dp, top = 6.dp))
                        if (cams.size > 1) FlatDropdown("Camera", cams.firstOrNull { it.id == camSource }?.label ?: cams.first().label, cams.map { it.label },
                            { i -> camSource = cams[i].id; model.camSource = camSource }, Modifier.fillMaxWidth().padding(end = 8.dp, top = 6.dp, bottom = 8.dp))
                        Text("Speakerphone uses the microphone Android uses for speaker calls, so you can talk with the phone away from your ear.",
                            color = c.textDim, style = MaterialTheme.typography.bodySmall, modifier = Modifier.padding(end = 8.dp, bottom = 6.dp))
                    }
                    GroupText("Paired on this device") {
                        if (computers.isEmpty()) {
                            Text("No computers paired on this device.",
                                color = c.textDim, style = MaterialTheme.typography.bodyMedium, modifier = Modifier.padding(vertical = 8.dp))
                        }
                        computers.forEach { (id, name) ->
                            SettingRow(name) { GhostButton(stringResource(R.string.pcr_forget), { forget(id) }, tint = c.bad, compact = true) }
                        }
                    }
                    WakeGroup()
                    UnlockGroup()
                }
                1 -> {
                    Group(R.string.pcr_set_controls) {
                        SwitchRow(stringResource(R.string.pcr_haptics), haptics) { haptics = it; model.haptics = it }
                        SwitchRow(stringResource(R.string.pcr_natural_scroll), natural) { natural = it; model.naturalScroll = it }
                        SliderRow(R.string.pcr_pointer_speed, pointer, 0.5f..3f) { pointer = it; model.pointerSpeed = it }
                        SliderRow(R.string.pcr_gyro_sensitivity, gyro, 0.25f..3f) { gyro = it; model.gyroSensitivity = it }
                    }
                    GroupText("Keyboard") {
                        // A hardware keyboard's chords that stay on this device: + Q disconnects, + S hides the button.
                        val all = com.pcremote.stream2.EscapeKeys.entries
                        PillsRow("Escape keys", all.map { it.label }, all.indexOf(escapeKeys)) { i ->
                            escapeKeys = all[i]; model.escapeKeys = escapeKeys
                        }
                    }
                    GroupText("Mouse") {
                        // Text, hand and resize cursors from the computer: its picture of them, or this device's own.
                        PillsRow("Cursor look", listOf("Host's", "This device's"), if (deviceCursors) 1 else 0) { i ->
                            deviceCursors = i == 1; model.deviceCursors = deviceCursors
                        }
                    }
                    GroupText("Controllers") {
                        PillsRow("Appears as", PadKinds.ALL.map { it.second }, PadKinds.ALL.indexOfFirst { it.first == padKind }) { i ->
                            padKind = PadKinds.ALL[i].first; model.padKind = padKind
                        }
                    }
                }
                else -> {
                    Group(R.string.pcr_set_appearance) {
                        val themes = listOf(ThemeChoice.SYSTEM to R.string.pcr_theme_system, ThemeChoice.DARK to R.string.pcr_theme_dark,
                            ThemeChoice.LIGHT to R.string.pcr_theme_light)
                        PillsRow(null, themes.map { stringResource(it.second) }, themes.indexOfFirst { it.first == theme }.coerceAtLeast(0)) { i ->
                            theme = themes[i].first; model.theme = theme; onThemeChanged()
                        }
                    }
                    security?.let { GroupText("Security", it) }
                    linked?.let { GroupText("Linked devices", it) }
                    Group(R.string.pcr_set_about) {
                        SettingRow("Version") { Text(com.pcremote.BuildConfig.VERSION_NAME, color = c.accent, style = com.pcremote.ui.theme.displayStyle(15)) }
                        SettingRow("Updates") { GhostButton("Check for updates", updates, compact = true) }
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
                        SettingRow("Send logs to Secpar") {
                            GhostButton("Send logs", {
                                busy = true
                                scope.launch { note = com.pcremote.account.Diagnostics.send(ctx); busy = false }
                            }, compact = true, enabled = !busy)
                        }
                        SwitchRow("Send logs after each session", sessionLogs) { sessionLogs = it; model.sendSessionLogs = it }
                        SettingRow("See this device's logs") {
                            GhostButton("View logs", {
                                busy = true
                                scope.launch {
                                    com.pcremote.account.Diagnostics.save(ctx)
                                        .onSuccess { viewing = it; note = null }
                                        .onFailure { note = "Could not save the log: ${it.message}" }
                                    busy = false
                                }
                            }, compact = true, enabled = !busy)
                        }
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
                sections.forEachIndexed { i, (title, note) ->
                    SideNavRow(icons[i], title, note, i == section.coerceIn(0, 2)) { section = i }
                }
            }
            Spacer(Modifier.width(20.dp))
            Box(Modifier.weight(1f)) { Column(Modifier.widthIn(max = 820.dp).fillMaxWidth()) {
                Row(verticalAlignment = Alignment.Bottom, modifier = Modifier.padding(bottom = 12.dp)) {
                    Text(sections[section.coerceIn(0, 2)].first, color = c.text, style = com.pcremote.ui.theme.displayStyle(28))
                    Spacer(Modifier.width(12.dp))
                    Text(sections[section.coerceIn(0, 2)].second, color = c.textDim, style = MaterialTheme.typography.bodyMedium,
                        modifier = Modifier.padding(bottom = 5.dp))
                }
                body()
            } }
        }
    } else Column(modifier.fillMaxSize().padding(start = 20.dp, end = 20.dp, top = 8.dp)) {
        SegmentedControl(sections.map { it.first }, section.coerceIn(0, 2)) { section = it }
        Spacer(Modifier.height(10.dp))
        body()
    }
}

/** One section in the wide Settings side list: glyph, title and a muted note, the chosen one with a mint edge. */
@Composable
private fun SideNavRow(@androidx.annotation.DrawableRes icon: Int, title: String, note: String, on: Boolean, onClick: () -> Unit) {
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
        Column {
            Text(title, color = c.text, style = if (on) com.pcremote.ui.theme.chosenStyle(14) else MaterialTheme.typography.bodyMedium, maxLines = 1)
            Text(note, color = c.textDim, style = MaterialTheme.typography.bodySmall, maxLines = 1)
        }
    }
}

/** A label over one row of pills on a dark 3 dp track; the chosen one mint in Inter Bold, as on the desktop. */
@Composable
private fun PillsRow(label: String?, options: List<String>, chosen: Int, onPick: (Int) -> Unit) {
    val c = LocalMidnight.current
    val h = rememberHaptics()
    Column(Modifier.fillMaxWidth().padding(end = 8.dp, top = 6.dp, bottom = 8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        label?.let { Text(it, color = c.text, style = MaterialTheme.typography.bodyMedium) }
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
            Text(label, color = c.text, style = MaterialTheme.typography.bodyMedium, modifier = Modifier.weight(1f))
            Text("$mbps Mb/s", color = c.accent, style = com.pcremote.ui.theme.displayStyle(15))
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
                Text(stringResource(when (option) {
                    WakeMethod.LOCAL -> R.string.secpar_wake_local
                    WakeMethod.WEBHOOK -> R.string.secpar_wake_webhook
                    WakeMethod.HOME_ASSISTANT -> R.string.secpar_wake_ha
                }), color = c.text, style = MaterialTheme.typography.bodyMedium)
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
            Text(stringResource(title), color = c.text, style = MaterialTheme.typography.bodyMedium, modifier = Modifier.weight(1f))
            Text("%.1f×".format(value), color = c.textDim, style = MaterialTheme.typography.bodySmall)
        }
        val colors = SliderDefaults.colors(thumbColor = c.accent, activeTrackColor = c.accent, inactiveTrackColor = c.surfaceHigh)
        Slider(value, onChange, valueRange = range, interactionSource = source, colors = colors,
            thumb = { SliderDefaults.Thumb(source, colors = colors, thumbSize = DpSize(16.dp, 16.dp)) },
            track = { state -> SliderDefaults.Track(state, Modifier.height(4.dp), colors = colors, drawStopIndicator = null, thumbTrackGapSize = 0.dp) })
    }
}
