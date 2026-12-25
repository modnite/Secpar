package com.pcremote.ui.components

import android.os.Build
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.*
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.LocalIndication
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.interaction.collectIsHoveredAsState
import androidx.compose.foundation.hoverable
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.IconButton
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.PlainTooltip
import androidx.compose.material3.Text
import androidx.compose.material3.minimumInteractiveComponentSize
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.composed
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Shape
import androidx.annotation.DrawableRes
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.pcremote.ui.theme.LocalMidnight
import com.pcremote.ui.theme.MidnightShapes
import com.pcremote.ui.theme.Springs
import com.pcremote.ui.theme.rememberHaptics

/** Plain backgrounds and tonal surfaces shared by app screens. */
@Composable
fun Aurora(modifier: Modifier = Modifier, intensity: Float = 1f, screen: ImageBitmap? = null) {
    Box(modifier.fillMaxSize().background(LocalMidnight.current.bg))
}

/**
 * A 2dp accent border while this element has focus, or with [within] while anything inside it does.
 * For controls that set their own indication (Material icon buttons) and for whole cards.
 */
fun Modifier.focusRing(shape: Shape = MidnightShapes.control, within: Boolean = false): Modifier = composed {
    val c = LocalMidnight.current
    var on by remember { mutableStateOf(false) }
    onFocusChanged { on = if (within) it.hasFocus else it.isFocused }
        .then(if (on) Modifier.border(2.dp, c.accent, shape) else Modifier)
}

fun Modifier.glass(shape: Shape = MidnightShapes.card, strong: Boolean = false): Modifier = composed {
    val c = LocalMidnight.current
    clip(shape).background(if (strong) c.surfaceHigh else c.surface)
}

/** Visual button height and minimum width. The touch target stays 48dp around it. */
private val ButtonHeight = 32.dp
private val ButtonMinWidth = 144.dp

@Composable
private fun ButtonFace(text: String, onClick: () -> Unit, modifier: Modifier, enabled: Boolean, @DrawableRes icon: Int?,
    fill: Color, content: Color, border: Color?, compact: Boolean = false) {
    val shape = MidnightShapes.pill
    val c = LocalMidnight.current
    val interaction = remember { MutableInteractionSource() }
    // A remote or keyboard needs a visible focus: a ring in the accent, or in the text colour on the
    // accent-filled button, where the accent ring and the default overlay both disappear (Chromecast).
    val focused by interaction.collectIsFocusedAsState()
    val ring = if (focused) (if (fill == c.accent) c.text else c.accent) else border
    Row(
        modifier.minimumInteractiveComponentSize().defaultMinSize(minWidth = if (compact) 0.dp else ButtonMinWidth, minHeight = ButtonHeight)
            .clip(shape).background(fill).then(if (ring != null) Modifier.border(if (focused) 2.dp else 1.dp, ring, shape) else Modifier)
            .clickable(interactionSource = interaction, indication = LocalIndication.current, enabled = enabled, role = Role.Button, onClick = onClick)
            .padding(horizontal = 12.dp, vertical = 7.dp),
        horizontalArrangement = Arrangement.Center, verticalAlignment = Alignment.CenterVertically,
    ) {
        if (icon != null) { Icon(painterResource(icon), null, tint = content, modifier = Modifier.size(20.dp)); Spacer(Modifier.width(8.dp)) }
        Text(text, color = content, style = if (fill == c.accent) com.pcremote.ui.theme.displayStyle(15) else MaterialTheme.typography.labelLarge, maxLines = 1)
    }
}

/** The one solid accent button per screen: the thing to do next. 144 x 32, radius 5. */
@Composable
fun PrimaryButton(text: String, onClick: () -> Unit, modifier: Modifier = Modifier, enabled: Boolean = true, @DrawableRes icon: Int? = null,
    compact: Boolean = false) {
    val c = LocalMidnight.current
    val haptics = rememberHaptics()
    ButtonFace(text, { haptics.click(); onClick() }, modifier, enabled, icon,
        fill = if (enabled) c.accent else c.surfaceHigh, content = if (enabled) c.onAccent else c.textDim, border = null, compact = compact)
}

/** Secondary action: surface fill, 1dp stroke. */
@Composable
fun GhostButton(text: String, onClick: () -> Unit, modifier: Modifier = Modifier, @DrawableRes icon: Int? = null, tint: Color? = null,
    compact: Boolean = false, enabled: Boolean = true) {
    val c = LocalMidnight.current
    val haptics = rememberHaptics()
    ButtonFace(text, { haptics.tick(); onClick() }, modifier, enabled, icon,
        fill = c.surfaceHigh, content = (tint ?: c.text).let { if (enabled) it else c.textDim }, border = c.controlBorder, compact = compact)
}

/** A glass panel. */
@Composable
fun GlassCard(modifier: Modifier = Modifier, onClick: (() -> Unit)? = null, padding: Dp = 20.dp, content: @Composable ColumnScope.() -> Unit) {
    val haptics = rememberHaptics()
    Column(
        modifier.glass().then(if (onClick != null) Modifier.clickable { haptics.tick(); onClick() } else Modifier).padding(padding),
        content = content,
    )
}

/** A round glass icon button. */
@Composable
fun GlassIconButton(@DrawableRes icon: Int, label: String, onClick: () -> Unit, modifier: Modifier = Modifier, tint: Color? = null) {
    val c = LocalMidnight.current
    val haptics = rememberHaptics()
    IconButton(onClick = { haptics.tick(); onClick() }, modifier = modifier.size(48.dp).focusRing(CircleShape),
        colors = IconButtonDefaults.iconButtonColors(containerColor = c.surface, contentColor = tint ?: c.text)) {
        Icon(painterResource(icon), label, modifier = Modifier.size(20.dp))
    }
}

/** A flat status dot: no pulse, no halo. */
@Composable
fun StatusDot(color: Color, size: Dp = 8.dp) {
    val col by animateColorAsState(color, label = "c")
    Box(Modifier.size(size).clip(CircleShape).background(col))
}

/** A small header for a group of settings or items. */
@Composable
fun SectionLabel(text: String, modifier: Modifier = Modifier) {
    val c = LocalMidnight.current
    Text(text, color = c.textDim, style = MaterialTheme.typography.titleSmall, modifier = modifier.padding(start = 6.dp, top = 12.dp, bottom = 4.dp))
}

/** Animated page indicator: the active dot stretches into a pill. */
@Composable
fun PagerDots(count: Int, current: Int) {
    val c = LocalMidnight.current
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        repeat(count) { i ->
            val w by animateDpAsState(if (i == current) 24.dp else 8.dp, Springs.snappy(), label = "w")
            Box(Modifier.height(8.dp).width(w).clip(CircleShape).background(if (i == current) c.accent else c.surfaceHigh))
        }
    }
}


/** Single-line text field: 34dp high, radius 5, 1dp stroke. Same look as the desktop field. */
@Composable
fun FlatField(value: String, onChange: (String) -> Unit, hint: String, modifier: Modifier = Modifier, masked: Boolean = false,
    isError: Boolean = false, mono: Boolean = false,
    keyboardType: androidx.compose.ui.text.input.KeyboardType = androidx.compose.ui.text.input.KeyboardType.Text,
    /** What Enter, or the keyboard's own Go key, does. */
    onGo: (() -> Unit)? = null) {
    val c = LocalMidnight.current
    val shape = MidnightShapes.control
    var focused by remember { mutableStateOf(false) }
    androidx.compose.foundation.text.BasicTextField(
        value, onChange, modifier.heightIn(min = 34.dp).onFocusChanged { focused = it.isFocused }.clip(shape).background(c.bg)
            .border(if (focused) 2.dp else 1.dp, if (isError) c.bad else if (focused) c.accent else c.controlBorder, shape),
        singleLine = true,
        keyboardOptions = androidx.compose.foundation.text.KeyboardOptions(keyboardType = keyboardType,
            imeAction = if (onGo != null) androidx.compose.ui.text.input.ImeAction.Go else androidx.compose.ui.text.input.ImeAction.Default),
        keyboardActions = androidx.compose.foundation.text.KeyboardActions(onGo = onGo?.let { go -> { go() } }),
        textStyle = MaterialTheme.typography.bodyMedium.copy(color = c.text,
            fontFamily = if (mono) androidx.compose.ui.text.font.FontFamily.Monospace else MaterialTheme.typography.bodyMedium.fontFamily),
        cursorBrush = androidx.compose.ui.graphics.SolidColor(c.accent),
        visualTransformation = if (masked) androidx.compose.ui.text.input.PasswordVisualTransformation() else androidx.compose.ui.text.input.VisualTransformation.None,
        decorationBox = { inner ->
            Box(Modifier.heightIn(min = 34.dp).padding(horizontal = 10.dp), contentAlignment = Alignment.CenterStart) {
                if (value.isEmpty()) Text(hint, color = c.textDim, style = MaterialTheme.typography.bodyMedium, maxLines = 1)
                inner()
            }
        },
    )
}

/** Checkbox: 20dp square, radius 3, accent fill with a Lucide check, label on the right. 48dp row for touch. */
@Composable
fun FlatCheckbox(checked: Boolean, label: String, onChange: (Boolean) -> Unit, modifier: Modifier = Modifier) {
    val c = LocalMidnight.current
    val haptics = rememberHaptics()
    val box = RoundedCornerShape(3.dp)
    Row(
        modifier.fillMaxWidth().heightIn(min = 48.dp).clickable(role = Role.Checkbox) { haptics.tick(); onChange(!checked) },
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(Modifier.size(20.dp).clip(box).background(if (checked) c.accent else c.surfaceHigh)
            .then(if (checked) Modifier else Modifier.border(1.dp, c.controlBorder, box)), contentAlignment = Alignment.Center) {
            if (checked) Icon(painterResource(com.pcremote.R.drawable.lucide_check), null, tint = c.onAccent, modifier = Modifier.size(14.dp))
        }
        Spacer(Modifier.width(10.dp))
        Text(label, color = c.text, style = MaterialTheme.typography.bodyMedium)
    }
}

/**
 * A labelled drop-down: 12 MUTED label above a 36dp pill, 48dp to touch. Its list is the app's menu
 * panel (as the "…" menus and the stream bar use), as wide as the pill, under it when it fits and
 * over it when it doesn't, scrolling when the list is longer than the screen allows.
 */
@Composable
fun FlatDropdown(label: String, value: String, options: List<String>, onPick: (Int) -> Unit, modifier: Modifier = Modifier) {
    val c = LocalMidnight.current
    val haptics = rememberHaptics()
    // Layout review: the screen renders can show one list open.
    var open by remember { mutableStateOf(ReviewHint.open == "dropdown:$label") }
    var anchorWidth by remember { mutableStateOf(0) }
    val density = androidx.compose.ui.platform.LocalDensity.current
    Column(modifier) {
        if (label.isNotEmpty()) {
            HintLabel(label, c.textDim, MaterialTheme.typography.bodySmall)
        }
        Box(Modifier.fillMaxWidth().heightIn(min = 48.dp).onSizeChanged { anchorWidth = it.width }
            .clickable(role = Role.DropdownList, onClickLabel = label.ifEmpty { value }) { haptics.tick(); open = true },
            contentAlignment = Alignment.CenterStart) {
            Row(
                Modifier.fillMaxWidth().height(36.dp).clip(MidnightShapes.control).background(c.surfaceHigh)
                    .border(1.dp, if (open) c.accent else c.controlBorder, MidnightShapes.control)
                    .padding(start = 14.dp, end = 10.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(value, color = c.text, style = MaterialTheme.typography.bodyMedium, maxLines = 1,
                    overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
                Icon(painterResource(if (open) com.pcremote.R.drawable.lucide_chevron_up else com.pcremote.R.drawable.lucide_chevron_down),
                    null, tint = c.textDim, modifier = Modifier.size(18.dp))
            }
            if (open) {
                val gap = with(density) { 4.dp.roundToPx() }
                val edge = with(density) { 8.dp.roundToPx() }
                androidx.compose.ui.window.Popup(DropdownPosition(gap, edge), { open = false },
                    androidx.compose.ui.window.PopupProperties(focusable = true)) {
                    val maxHeight = (androidx.compose.ui.platform.LocalConfiguration.current.screenHeightDp * 0.6f).dp.coerceAtLeast(160.dp)
                    val shape = RoundedCornerShape(com.pcremote.ui.theme.MenuTokens.PANEL_RADIUS.dp)
                    Column(Modifier.width(with(density) { anchorWidth.toDp() }.coerceAtLeast(200.dp)).heightIn(max = maxHeight)
                        .clip(shape).background(com.pcremote.ui.theme.MenuColors.fill.copy(alpha = 1f))
                        .border(1.dp, Color(com.pcremote.ui.theme.MenuTokens.LINE), shape)
                        .verticalScroll(rememberScrollState()).padding(com.pcremote.ui.theme.MenuTokens.PANEL_PADDING.dp)) {
                        options.forEachIndexed { i, text ->
                            DropdownOption(text, text == value) { open = false; if (text != value) { haptics.tick(); onPick(i) } }
                        }
                    }
                }
            }
        }
    }
}

/** One choice in a [FlatDropdown]'s list or the stream bar's source lists: the stream menu's row without an icon, a mint check on the chosen one. */
@Composable
internal fun DropdownOption(text: String, chosen: Boolean, minHeight: androidx.compose.ui.unit.Dp = 44.dp, onClick: () -> Unit) {
    val shape = RoundedCornerShape(com.pcremote.ui.theme.MenuTokens.ROW_RADIUS.dp)
    val source = remember { androidx.compose.foundation.interaction.MutableInteractionSource() }
    val pressed by source.collectIsPressedAsState()
    val hovered by source.collectIsHoveredAsState()
    val focused by source.collectIsFocusedAsState()
    Row(Modifier.fillMaxWidth().heightIn(min = minHeight).clip(shape)
        .background(if (pressed || hovered || focused) com.pcremote.ui.theme.MenuColors.rowPressed else Color.Transparent)
        .then(if (focused) Modifier.border(2.dp, LocalMidnight.current.accent, shape) else Modifier)
        .hoverable(source).clickable(source, null, role = Role.RadioButton, onClick = onClick)
        .padding(start = 12.dp, end = 10.dp),
        verticalAlignment = Alignment.CenterVertically) {
        Text(text, color = if (chosen) com.pcremote.ui.theme.LocalMidnight.current.streamAccent else com.pcremote.ui.theme.MenuColors.text,
            fontSize = 14.sp, maxLines = 2, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f).padding(vertical = 6.dp))
        if (chosen) Icon(painterResource(com.pcremote.R.drawable.lucide_check), null,
            tint = com.pcremote.ui.theme.LocalMidnight.current.streamAccent, modifier = Modifier.padding(start = 8.dp).size(18.dp))
    }
}

/** Under the anchor, left edges lined up, when the list fits there; over it when it fits there instead; else the roomier side. */
private class DropdownPosition(val gap: Int, val edge: Int) : androidx.compose.ui.window.PopupPositionProvider {
    override fun calculatePosition(anchorBounds: androidx.compose.ui.unit.IntRect, windowSize: androidx.compose.ui.unit.IntSize,
        layoutDirection: androidx.compose.ui.unit.LayoutDirection, popupContentSize: androidx.compose.ui.unit.IntSize): androidx.compose.ui.unit.IntOffset {
        val h = popupContentSize.height
        val below = anchorBounds.bottom - edge + gap
        val above = anchorBounds.top + edge - gap - h
        val fitsBelow = below + h <= windowSize.height - edge
        val fitsAbove = above >= edge
        val y = when {
            fitsBelow -> below
            fitsAbove -> above
            windowSize.height - anchorBounds.bottom >= anchorBounds.top -> (windowSize.height - edge - h).coerceAtLeast(edge)
            else -> edge
        }
        val x = anchorBounds.left.coerceIn(edge, (windowSize.width - popupContentSize.width - edge).coerceAtLeast(edge))
        return androidx.compose.ui.unit.IntOffset(x, y)
    }
}

/** Flat dialog card: surface, radius 7, 1dp border, title 14 strong. */
@Composable
fun FlatDialog(title: String, onDismiss: () -> Unit, actions: @Composable RowScope.() -> Unit, content: @Composable ColumnScope.() -> Unit) {
    val c = LocalMidnight.current
    androidx.compose.ui.window.Dialog(onDismiss) {
        Column(Modifier.fillMaxWidth().widthIn(max = 400.dp).clip(MidnightShapes.card).background(c.surface)
            .border(1.dp, c.border, MidnightShapes.card).padding(16.dp)) {
            Text(title, color = c.text, style = MaterialTheme.typography.titleMedium)
            Spacer(Modifier.height(12.dp))
            content()
            Spacer(Modifier.height(12.dp))
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
                verticalAlignment = Alignment.CenterVertically, content = actions)
        }
    }
}

/** Page title: 20 heading, 32dp high, actions right-aligned. */
@Composable
fun PageHeader(title: String, modifier: Modifier = Modifier, actions: @Composable RowScope.() -> Unit = {}) {
    val c = LocalMidnight.current
    Row(modifier.fillMaxWidth().heightIn(min = 32.dp), verticalAlignment = Alignment.CenterVertically) {
        Text(title, color = c.text, style = MaterialTheme.typography.headlineMedium, maxLines = 1,
            overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis, modifier = Modifier.weight(1f).padding(end = 8.dp))
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically, content = actions)
    }
}

/** An on and off switch drawn like the desktop's: a 32 x 18 track, accent when on. 48dp to touch. */
@Composable
fun FlatSwitch(checked: Boolean, label: String, onChange: (Boolean) -> Unit) {
    val c = LocalMidnight.current
    val haptics = rememberHaptics()
    Box(Modifier.size(48.dp).clickable(role = Role.Switch, onClickLabel = label) { haptics.tick(); onChange(!checked) }
        .semantics { contentDescription = label }, contentAlignment = Alignment.Center) {
        Box(Modifier.size(width = 34.dp, height = 20.dp).clip(RoundedCornerShape(10.dp))
            .background(if (checked) c.accent else c.controlBorder)) {
            Box(Modifier.align(if (checked) Alignment.CenterEnd else Alignment.CenterStart).padding(horizontal = 3.dp).size(14.dp)
                .clip(androidx.compose.foundation.shape.CircleShape).background(if (checked) c.onAccent else c.text))
        }
    }
}

/** What the setting does, shown by [HintLabel] for rows inside [Hint] (owner, 2026-12-18: every setting has one). */
val LocalHint = staticCompositionLocalOf { "" }

/** Gives the setting rows drawn in [content] a hint: on mouse hover or a long press on their name. */
@Composable
fun Hint(text: String, content: @Composable () -> Unit) {
    CompositionLocalProvider(LocalHint provides text, content = content)
}

/** A setting's name, with the [LocalHint] text as its tooltip when there is one. */
@OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)
@Composable
fun HintLabel(text: String, color: Color, style: androidx.compose.ui.text.TextStyle, modifier: Modifier = Modifier) {
    val hint = LocalHint.current
    // Two lines, so a large font size does not cut the setting's name down to a few letters.
    val label = @Composable { Text(text, color = color, style = style, maxLines = 2,
        overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis) }
    if (hint.isEmpty()) { Box(modifier) { label() }; return }
    val state = androidx.compose.material3.rememberTooltipState(isPersistent = false)
    // Layout review: one row's hint shown open (screen renders).
    if (ReviewHint.open == text) LaunchedEffect(Unit) { state.show() }
    Box(modifier) {
        androidx.compose.material3.TooltipBox(
            positionProvider = androidx.compose.material3.TooltipDefaults.rememberPlainTooltipPositionProvider(),
            tooltip = { PlainTooltip { Text(hint) } },
            state = state,
        ) { label() }
    }
}

/** [size] in sp, growing with the phone's font size only up to [most] times: for names in fixed narrow places. */
@Composable
fun cappedSp(size: Float, most: Float): androidx.compose.ui.unit.TextUnit = with(androidx.compose.ui.platform.LocalDensity.current) {
    minOf(size.sp.toDp(), (size * most).dp).toSp()
}

/** Which row's hint the screen renders show open; empty in the app. */
object ReviewHint { var open = ""; var friend = "" }

/** One settings row, as on the desktop: the label at the left, its control at the right. */
@Composable
fun SettingRow(label: String, stacks: Boolean = true, content: @Composable RowScope.() -> Unit) {
    val c = LocalMidnight.current
    // With the phone's largest text a button beside its label leaves the label a few letters: it goes under it.
    if (stacks && androidx.compose.ui.platform.LocalDensity.current.fontScale > 1.5f) {
        Column(Modifier.fillMaxWidth().padding(top = 6.dp, bottom = 6.dp, end = 8.dp)) {
            HintLabel(label, c.text, MaterialTheme.typography.bodyMedium)
            Row(Modifier.heightIn(min = 40.dp), verticalAlignment = Alignment.CenterVertically, content = content)
        }
        return
    }
    Row(Modifier.fillMaxWidth().heightIn(min = 48.dp), verticalAlignment = Alignment.CenterVertically) {
        HintLabel(label, c.text, MaterialTheme.typography.bodyMedium, Modifier.weight(1f).padding(end = 8.dp))
        content()
    }
}

/** A settings row whose value is a switch. */
@Composable
fun SwitchRow(label: String, checked: Boolean, onChange: (Boolean) -> Unit) {
    SettingRow(label, stacks = false) { FlatSwitch(checked, label, onChange) }
}

/** A settings row whose value is a drop-down. */
@Composable
fun DropdownRow(label: String, value: String, options: List<String>, onPick: (Int) -> Unit) {
    SettingRow(label) { FlatDropdown("", value, options, onPick, Modifier.width(170.dp)) }
}

/** A segmented control as in the mocks: a dark pill track, equal parts, the chosen one mint in Inter Bold. */
@Composable
fun SegmentedControl(options: List<String>, selected: Int, onSelect: (Int) -> Unit) {
    val c = LocalMidnight.current
    val haptics = rememberHaptics()
    Row(Modifier.fillMaxWidth().height(42.dp).clip(MidnightShapes.pill).background(c.bg).padding(3.dp),
        horizontalArrangement = Arrangement.spacedBy(3.dp)) {
        options.forEachIndexed { i, text ->
            val on = i == selected
            Box(Modifier.weight(1f).fillMaxHeight().clip(MidnightShapes.pill).background(if (on) c.accent else Color.Transparent)
                .clickable(role = Role.Tab) { if (!on) { haptics.tick(); onSelect(i) } }, contentAlignment = Alignment.Center) {
                Text(text, color = if (on) c.onAccent else c.text, maxLines = 1,
                    style = if (on) com.pcremote.ui.theme.chosenStyle(13) else MaterialTheme.typography.bodyMedium.copy(fontSize = 13.sp))
            }
        }
    }
}

/** How many round trips the ping bars show. */
const val PING_HISTORY = 16

/**
 * Recent round trips as a row of bars, newest at the right (desktop: design::ping_bars). Fast and
 * steady is a full mint bar; a spike well above the best recent ping is short and amber.
 */
@Composable
fun PingBars(samples: List<Int>, modifier: Modifier = Modifier,
             mint: Color = com.pcremote.ui.theme.LocalMidnight.current.accent,
             amber: Color = com.pcremote.ui.theme.LocalMidnight.current.warn,
             empty: Color = com.pcremote.ui.theme.LocalMidnight.current.border) {
    Canvas(modifier) {
        val count = PING_HISTORY
        val gap = (size.width / count * 0.35f).coerceIn(1f, 3f * density)
        val bar = (size.width - gap * (count - 1)) / count
        val best = (samples.minOrNull() ?: 1).coerceAtLeast(1).toFloat()
        val start = count - samples.size.coerceAtMost(count)
        val shown = samples.takeLast(count)
        for (i in 0 until count) {
            val (h, colour) = if (i < start) 0.15f to empty else {
                val ms = shown[i - start].toFloat()
                val height = (1f - (ms - best) / (best + 60f)).coerceIn(0.3f, 1f)
                val spike = ms > best + maxOf(best, 15f)
                (if (spike) minOf(height, 0.45f) else height) to (if (spike) amber else mint)
            }
            val top = size.height - maxOf(size.height * h, 2f)
            drawRoundRect(colour, Offset(i * (bar + gap), top), androidx.compose.ui.geometry.Size(bar, size.height - top),
                androidx.compose.ui.geometry.CornerRadius(1f * density))
        }
    }
}

/** Four rising bars lit by how quick the latest round trip was, as on the desktop's computer rows. */
@Composable
fun SignalGlyph(ms: Int, modifier: Modifier = Modifier) {
    val mint = com.pcremote.ui.theme.LocalMidnight.current.accent; val off = com.pcremote.ui.theme.LocalMidnight.current.controlBorder
    val level = when { ms < 15 -> 4; ms < 40 -> 3; ms < 90 -> 2; else -> 1 }  // desktop: design::signal_level
    Canvas(modifier) {
        val gap = size.width / 10f
        val w = (size.width - gap * 3) / 4
        for (i in 0 until 4) {
            val h = size.height * (i + 1) / 4f
            drawRoundRect(if (i < level) mint else off, topLeft = androidx.compose.ui.geometry.Offset(i * (w + gap), size.height - h),
                size = androidx.compose.ui.geometry.Size(w, h), cornerRadius = androidx.compose.ui.geometry.CornerRadius(w / 3))
        }
    }
}

/**
 * A ghost button that copies [text]. Android 13 and later show their own "Copied" panel, so only
 * older versions turn the button's words into "Copied" for a moment: one sign either way.
 */
@Composable
fun CopyButton(label: String, text: () -> String, compact: Boolean = true) {
    val clipboard = androidx.compose.ui.platform.LocalClipboardManager.current
    var copied by remember { mutableStateOf(false) }
    LaunchedEffect(copied) { if (copied) { kotlinx.coroutines.delay(1500); copied = false } }
    GhostButton(if (copied) "Copied" else label, {
        clipboard.setText(androidx.compose.ui.text.AnnotatedString(text()))
        if (Build.VERSION.SDK_INT < 33) copied = true
    }, compact = compact)
}
