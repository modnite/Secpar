package com.pcremote.settings

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import com.pcremote.account.Diagnostics
import com.pcremote.ui.components.GhostButton
import com.pcremote.ui.theme.LocalMidnight
import com.pcremote.ui.theme.MidnightShapes
import kotlinx.coroutines.launch

/**
 * View logs, as on the desktop: the saved copy filling the screen, where it was saved at the top,
 * a button per part to jump to, then the text, one line per row so a long log stays quick.
 */
@Composable
fun LogViewer(saved: Diagnostics.Saved, onClose: () -> Unit) {
    val c = LocalMidnight.current
    val list = rememberLazyListState()
    val scope = rememberCoroutineScope()
    val sideways = rememberScrollState()
    Dialog(onDismissRequest = onClose, properties = DialogProperties(usePlatformDefaultWidth = false)) {
        BackHandler(onBack = onClose)
        Column(Modifier.fillMaxSize().background(c.bg).systemBarsPadding().padding(16.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text("Logs", color = c.text, style = com.pcremote.ui.theme.displayStyle(26), modifier = Modifier.weight(1f))
                GhostButton("Close", onClose, compact = true)
            }
            Spacer(Modifier.height(6.dp))
            // Where the copy is, selectable so it can be copied.
            SelectionContainer {
                Text(saved.where, color = c.textDim, style = MaterialTheme.typography.bodySmall)
            }
            if (saved.parts.size > 1) {
                Spacer(Modifier.height(8.dp))
                Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    saved.parts.forEach { (label, line) ->
                        GhostButton(label, { scope.launch { list.scrollToItem(line) } }, compact = true)
                    }
                }
            }
            Spacer(Modifier.height(10.dp))
            Box(Modifier.fillMaxSize().clip(MidnightShapes.card).background(c.surface).padding(10.dp)) {
                SelectionContainer {
                    LazyColumn(state = list, modifier = Modifier.fillMaxSize().horizontalScroll(sideways)) {
                        itemsIndexed(saved.lines) { _, line ->
                            Text(line, color = c.text, fontFamily = FontFamily.Monospace, fontSize = 11.sp, softWrap = false, maxLines = 1)
                        }
                    }
                }
            }
        }
    }
}
