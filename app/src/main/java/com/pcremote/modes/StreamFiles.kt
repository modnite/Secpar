package com.pcremote.modes

import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.pcremote.ui.components.PrimaryButton
import com.pcremote.ui.theme.LocalMidnight
import com.pcremote.ui.theme.MidnightShapes

/**
 * The Files sheet over a running stream (owner, 2026-12-15): the Files tab's Browse, already on the
 * computer being streamed, on the right of the picture while the stream keeps going beside it.
 * The stream bar's Files glyph opens and closes it; so do its × and Back.
 */
@Composable
fun StreamFilesSheet(pcId: String, canEdit: Boolean, close: () -> Unit) {
    // Over the video, like the bar: dark in every theme.
    com.pcremote.ui.theme.MidnightTheme(dark = true, accent = LocalMidnight.current.accentChoice, customAccent = LocalMidnight.current.customAccent) {
        Sheet(pcId, canEdit, close)
    }
}

@Composable
private fun Sheet(pcId: String, canEdit: Boolean, close: () -> Unit) {
    val c = LocalMidnight.current
    val ctx = LocalContext.current
    val hub = remember(pcId) { TransferHub.get(ctx, pcId) }
    // Uploads go into the folder that is open when the computer allows edits, else its received files folder.
    var path by remember { mutableStateOf("") }
    val into = path.takeIf { canEdit && it.isNotEmpty() }
    val files = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris -> if (uris.isNotEmpty()) hub.send(uris, into) }
    BackHandler { close() }
    val list by hub.transfers.collectAsState()
    val moving = list.firstOrNull { !it.finished }
    // The newest one, when it failed: its line stays until another transfer starts.
    val failed = if (moving == null) list.firstOrNull()?.takeIf { it.status == Transfer.Status.FAILED } else null
    BoxWithConstraints(Modifier.fillMaxSize().safeDrawingPadding()) {
        // A tap on the stream beside the sheet still reaches the computer: the sheet takes only its own area.
        val width = (maxWidth * 0.46f).coerceIn(320.dp, 440.dp).coerceAtMost(maxWidth - 24.dp)
        Column(Modifier.align(Alignment.TopEnd).padding(top = 68.dp, end = 12.dp, bottom = 10.dp).width(width).fillMaxHeight()
            .clip(RoundedCornerShape(24.dp)).background(Color(0xF20B0F14))
            .border(1.dp, Color(0xFF2A333F), RoundedCornerShape(24.dp))
            // Touches inside the sheet stay here, never fall through to the stream.
            .clickable(remember { MutableInteractionSource() }, indication = null) {}
            .padding(bottom = 10.dp)) {
            Box(Modifier.weight(1f)) {
                Browser(hub, canEdit, onUpload = { _, _ -> }, uploadInHeader = false, onPath = { path = it }, onClose = close)
            }
            Row(Modifier.fillMaxWidth().padding(start = 18.dp, end = 12.dp, top = 6.dp), verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f).padding(end = 12.dp)) {
                    if (moving != null) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Text(moving.name.substringAfterLast('/'), color = c.text, fontSize = 12.sp, maxLines = 1, overflow = TextOverflow.Ellipsis,
                                modifier = Modifier.weight(1f))
                            if (moving.size > 0) Text("${(moving.progress * 100).toInt()}%", color = c.accent, fontSize = 12.sp, modifier = Modifier.padding(start = 8.dp))
                        }
                        Spacer(Modifier.height(5.dp))
                        LinearProgressIndicator(progress = { moving.progress }, Modifier.fillMaxWidth().height(5.dp).clip(MidnightShapes.pill),
                            color = c.accent, trackColor = c.surfaceHigh, gapSize = 0.dp, drawStopIndicator = {})
                    } else if (failed != null) FailedTransfer(failed) { hub.resume(failed.id) }
                }
                PrimaryButton(androidx.compose.ui.res.stringResource(com.pcremote.R.string.pcr_files_upload), { files.launch(arrayOf("*/*")) },
                    compact = true, icon = com.pcremote.R.drawable.lucide_upload)
            }
        }
    }
}

/** A transfer that stopped: its name, "Failed", and Retry where trying again can work. */
@Composable
internal fun FailedTransfer(t: Transfer, retry: () -> Unit) {
    val c = LocalMidnight.current
    Row(verticalAlignment = Alignment.CenterVertically) {
        Text(t.name.substringAfterLast('/'), color = c.text, fontSize = 12.sp, maxLines = 1, overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f, fill = false))
        Text("Failed", color = c.bad, fontSize = 12.sp, maxLines = 1, softWrap = false, modifier = Modifier.padding(horizontal = 8.dp))
        if (t.outgoing && t.resumable) com.pcremote.ui.components.GhostButton(androidx.compose.ui.res.stringResource(com.pcremote.R.string.pcr_retry), retry, compact = true)
    }
}
