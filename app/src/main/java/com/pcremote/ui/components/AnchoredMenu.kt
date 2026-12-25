package com.pcremote.ui.components

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.DpOffset
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntRect
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Popup
import androidx.compose.ui.window.PopupPositionProvider
import androidx.compose.ui.window.PopupProperties
import com.pcremote.R
import com.pcremote.stream.StreamMenuRow
import com.pcremote.ui.theme.LocalMidnight
import com.pcremote.ui.theme.MenuColors
import com.pcremote.ui.theme.MenuTokens

/** One row of an [AnchoredMenu]. */
class MenuItem(val icon: Int, val label: String, val destructive: Boolean = false, val keepOpen: Boolean = false, val onClick: () -> Unit)

/** Drops the popup under the anchor, right edges aligned, kept inside the window. */
internal class BelowEnd : PopupPositionProvider {
    override fun calculatePosition(anchorBounds: IntRect, windowSize: IntSize, layoutDirection: LayoutDirection, popupContentSize: IntSize): IntOffset {
        val x = (anchorBounds.right - popupContentSize.width).coerceIn(0, (windowSize.width - popupContentSize.width).coerceAtLeast(0))
        val y = anchorBounds.bottom.coerceAtMost((windowSize.height - popupContentSize.height).coerceAtLeast(0))
        return IntOffset(x, y)
    }
}

/**
 * The "…" button and its menu. The panel uses the stream menu numbers: rows 34dp, Lucide icons 20dp,
 * 6dp padding, radius 5.
 */
@Composable
fun AnchoredMenu(label: String, items: List<MenuItem>, modifier: Modifier = Modifier,
    /** Lets the row around it open the menu too, from a right click. */
    state: MutableState<Boolean>? = null) {
    val c = LocalMidnight.current
    val openState = state ?: remember { mutableStateOf(false) }
    var open by openState
    Box(modifier) {
        IconButton({ open = true }, Modifier.size(48.dp).focusRing(androidx.compose.foundation.shape.CircleShape)) {
            Icon(painterResource(R.drawable.lucide_ellipsis), label, tint = c.textDim, modifier = Modifier.size(20.dp))
        }
        if (open) MenuPanel({ open = false }) {
            items.forEach { item ->
                StreamMenuRow(item.icon, item.label, destructive = item.destructive) {
                    if (!item.keepOpen) open = false
                    item.onClick()
                }
            }
        }
    }
}

/** The panel of a row's menu, under what opened it. */
@Composable
fun MenuPanel(close: () -> Unit, content: @Composable androidx.compose.foundation.layout.ColumnScope.() -> Unit) {
    Popup(BelowEnd(), close, PopupProperties(focusable = true)) {
        Column(Modifier.width(MenuTokens.PANEL_WIDTH.dp).clip(RoundedCornerShape(MenuTokens.PANEL_RADIUS.dp))
            .background(MenuColors.fill)
            .border(1.dp, androidx.compose.ui.graphics.Color(MenuTokens.LINE), RoundedCornerShape(MenuTokens.PANEL_RADIUS.dp))
            .padding(MenuTokens.PANEL_PADDING.dp), content = content)
    }
}

/** The account as a round initial in the header; its menu holds Refresh and Sign out. As on the desktop. */
@Composable
fun AvatarButton(handle: String, label: String, onClick: () -> Unit, modifier: Modifier = Modifier) {
    val c = LocalMidnight.current
    val initial = handle.trimStart('@').firstOrNull()?.uppercase() ?: "?"
    Box(modifier.size(48.dp).focusRing(androidx.compose.foundation.shape.CircleShape)
        .clip(androidx.compose.foundation.shape.CircleShape)
        .clickable(role = androidx.compose.ui.semantics.Role.Button, onClickLabel = label, onClick = onClick)
        .semantics { contentDescription = label }, contentAlignment = Alignment.Center) {
        val photo = com.pcremote.account.rememberAvatar(handle)
        if (photo != null) androidx.compose.foundation.Image(photo, null, Modifier.size(32.dp).clip(androidx.compose.foundation.shape.CircleShape),
            contentScale = androidx.compose.ui.layout.ContentScale.Crop)
        else Box(Modifier.size(32.dp).clip(androidx.compose.foundation.shape.CircleShape).background(c.accent), contentAlignment = Alignment.Center) {
            Text(initial, color = c.onAccent, style = MaterialTheme.typography.labelLarge)
        }
    }
}
