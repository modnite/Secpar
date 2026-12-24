package com.pcremote.modes

import android.net.Uri
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.res.painterResource
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.pcremote.R
import com.pcremote.agent.FsEntry
import com.pcremote.ui.components.GhostButton
import com.pcremote.ui.components.PrimaryButton
import com.pcremote.ui.components.glass
import com.pcremote.ui.components.AnchoredMenu
import com.pcremote.ui.components.FlatDialog
import com.pcremote.ui.components.FlatField
import com.pcremote.ui.components.MenuItem
import com.pcremote.ui.components.SegmentedControl
import com.pcremote.ui.components.hoverSurface
import com.pcremote.ui.components.onPointerEvent
import com.pcremote.ui.components.onSecondaryClick
import com.pcremote.ui.theme.displayStyle
import kotlinx.coroutines.launch
import com.pcremote.ui.theme.LocalMidnight
import com.pcremote.ui.theme.MidnightShapes
import java.util.Date

@Composable
fun FilesScreen(pcId: String, onBack: () -> Unit, showPower: Boolean = true, initial: List<Uri> = emptyList()) {
    val session = rememberAgentSession(pcId)
    val ctx = LocalContext.current
    val hub = remember(pcId) { TransferHub.get(ctx, pcId) }
    // Queue shared files once, even if the screen is recreated
    var queuedInitial by rememberSaveable { mutableStateOf(false) }
    LaunchedEffect(hub) { if (!queuedInitial && initial.isNotEmpty()) { hub.send(initial); queuedInitial = true } }
    // Where the next pick goes: null is the computer's received-files folder, else the folder open in Browse.
    var into by remember { mutableStateOf<String?>(null) }
    val files = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris -> if (uris.isNotEmpty()) hub.send(uris, into) }
    val folder = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocumentTree()) { uri -> uri?.let { hub.sendTree(it, into) } }
    var tab by rememberSaveable { mutableIntStateOf(0) }
    ModeScaffold(R.string.pcr_mode_files, session, onBack, showPower, maxWidth = 960.dp) { st ->
        val online = st as? com.pcremote.agent.AgentState.Online
        val canBrowse = online != null && "fsbrowse" in online.caps
        val canEdit = online != null && "fsedit" in online.caps
        if (canBrowse) {
            // The Signal pill track, as Settings uses.
            Box(Modifier.padding(horizontal = 16.dp, vertical = 4.dp)) {
                SegmentedControl(listOf(stringResource(R.string.pcr_files_tab_transfers), stringResource(R.string.pcr_files_tab_browse)), tab) { tab = it }
            }
        }
        if (tab == 1 && canBrowse) Browser(hub, canEdit,
            onUpload = { dir, whole -> into = dir; if (whole) folder.launch(null) else files.launch(arrayOf("*/*")) })
        else Transfers(hub.transfers.collectAsState().value, hub, onFiles = { into = null; files.launch(arrayOf("*/*")) }, onFolder = { into = null; folder.launch(null) })
    }
}

/** A heading in the display face with a muted note after it, as the desktop's Transfers. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun Heading(text: String, note: String = "", modifier: Modifier = Modifier, trailing: @Composable RowScope.() -> Unit = {}) {
    val c = LocalMidnight.current
    // Large text on a narrow phone: what follows goes under the heading.
    FlowRow(modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween, itemVerticalAlignment = Alignment.CenterVertically) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(text, color = c.text, style = displayStyle(18))
            if (note.isNotEmpty()) Text(note, color = c.textDim, style = MaterialTheme.typography.bodySmall, modifier = Modifier.padding(start = 8.dp))
        }
        Row { trailing() }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun Transfers(list: List<Transfer>, hub: TransferActs, onFiles: () -> Unit, onFolder: () -> Unit) {
    val c = LocalMidnight.current
    LazyColumn(contentPadding = PaddingValues(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        item {
            Column(Modifier.fillMaxWidth().glass().padding(22.dp)) {
                Icon(painterResource(R.drawable.lucide_arrow_left_right), null, tint = c.accent, modifier = Modifier.size(32.dp))
                Spacer(Modifier.height(12.dp))
                Text(stringResource(R.string.pcr_files_send), color = c.text, style = displayStyle(24))
                Spacer(Modifier.height(18.dp))
                FlowRow(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                    PrimaryButton(stringResource(R.string.pcr_files_pick), onFiles, Modifier.weight(1f), icon = R.drawable.lucide_upload)
                    GhostButton(stringResource(R.string.pcr_files_pick_folder), onFolder, icon = R.drawable.lucide_folder_up)
                }
            }
        }
        if (list.isNotEmpty()) item {
            val going = list.count { !it.finished }
            Heading(stringResource(R.string.pcr_files_recent), if (going > 0) stringResource(R.string.pcr_files_going, going) else "",
                Modifier.padding(start = 6.dp, top = 10.dp)) {
                if (list.any { it.finished }) TextButton(hub::clearFinished) { Text(stringResource(R.string.pcr_files_clear), color = c.accent) }
            }
        }
        items(list, key = { it.id }) { t -> TransferRow(t, hub) }
    }
}

@Composable
private fun TransferRow(t: Transfer, hub: TransferActs) {
    val c = LocalMidnight.current
    val p by animateFloatAsState(t.progress, label = "p")
    val color = when (t.status) {
        Transfer.Status.FAILED -> c.bad
        Transfer.Status.PAUSED -> c.warn
        else -> c.accent
    }
    // A card, not a pill: with its progress bar it is ~80dp tall and a pill clipped the bar's ends.
    Column(Modifier.fillMaxWidth().glass(MidnightShapes.card).padding(14.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Box(Modifier.size(38.dp).clip(MidnightShapes.pill).background(color.copy(alpha = 0.14f)), contentAlignment = Alignment.Center) {
                Icon(
                    painterResource(when (t.status) {
                        Transfer.Status.DONE -> R.drawable.lucide_check
                        Transfer.Status.FAILED -> R.drawable.lucide_circle_alert
                        else -> if (t.outgoing) R.drawable.lucide_upload else R.drawable.lucide_download
                    }), null, tint = color, modifier = Modifier.size(18.dp),
                )
            }
            Spacer(Modifier.width(12.dp))
            Column(Modifier.weight(1f)) {
                Text(t.name.substringAfterLast('/'), color = c.text, style = MaterialTheme.typography.bodyLarge, maxLines = 1, overflow = TextOverflow.Ellipsis)
                Text(detail(t), color = if (t.status == Transfer.Status.FAILED) c.bad else c.textDim, style = MaterialTheme.typography.bodySmall, maxLines = 2)
            }
            // How far along, in mint in the display face, as on the desktop.
            if (t.status == Transfer.Status.ACTIVE && t.size > 0) Text("${(p * 100).toInt()}%", color = c.accent, style = displayStyle(15),
                modifier = Modifier.padding(start = 8.dp))
            if (t.outgoing && t.status == Transfer.Status.ACTIVE) IconButton({ hub.pause(t.id) }) { Icon(painterResource(R.drawable.lucide_pause), stringResource(R.string.pcr_files_pause), tint = c.text) }
            if (t.outgoing && (t.status == Transfer.Status.PAUSED || (t.status == Transfer.Status.FAILED && t.resumable))) IconButton({ hub.resume(t.id) }) { Icon(painterResource(R.drawable.lucide_play), stringResource(R.string.pcr_files_resume), tint = c.text) }
            if (!t.finished || t.status == Transfer.Status.FAILED) IconButton({ hub.cancel(t.id) }) { Icon(painterResource(R.drawable.lucide_x), stringResource(R.string.pcr_cancel), tint = c.textDim) }
        }
        if (!t.finished) {
            Spacer(Modifier.height(10.dp))
            LinearProgressIndicator(progress = { p }, Modifier.fillMaxWidth().height(6.dp).clip(MidnightShapes.pill), color = color, trackColor = c.surfaceHigh,
                gapSize = 0.dp, drawStopIndicator = {})
        }
    }
}

@Composable
private fun detail(t: Transfer): String {
    val size = Format.bytes(t.size)
    return when (t.status) {
        Transfer.Status.ACTIVE -> buildString {
            append("${Format.bytes(t.done)} of $size")
            if (t.speed > 1) append(" · ${Format.bytes(t.speed.toLong())}/s")
            t.eta?.let { append(" · ${stringResource(R.string.pcr_files_left, Format.eta(it))}") }
        }
        Transfer.Status.QUEUED -> stringResource(R.string.pcr_files_waiting) + " · $size"
        Transfer.Status.PAUSED -> stringResource(R.string.pcr_files_paused) + " · ${Format.bytes(t.done)} of $size"
        Transfer.Status.DONE -> stringResource(if (t.outgoing) R.string.pcr_files_sent else R.string.pcr_files_saved) + " · $size"
        Transfer.Status.FAILED -> t.note.ifBlank { stringResource(R.string.pcr_files_failed) }
    }
}

/** A rename or new-folder name being typed, or a delete waiting for a yes. */
private sealed interface FileEdit {
    data class Name(val path: String?, val start: String) : FileEdit
    data class Delete(val entries: List<FsEntry>) : FileEdit
}

/**
 * The computer's folders, as the desktop's Files: tap to open, long-press to pick, the "…" menu for
 * Download, Rename, Move and Delete. With `fsedit` there are also New folder and Upload here.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
internal fun Browser(hub: FsSource, canEdit: Boolean, start: String = "", uploadInHeader: Boolean = true, onPath: (String) -> Unit = {},
                     onClose: (() -> Unit)? = null, onUpload: (dir: String, whole: Boolean) -> Unit) {
    val c = LocalMidnight.current
    val scope = rememberCoroutineScope()
    var path by rememberSaveable { mutableStateOf(start) }
    val stack = rememberSaveable(saver = androidx.compose.runtime.saveable.listSaver({ it.toList() }, { it.toMutableStateList() })) { mutableStateListOf<String>() }
    var entries by remember { mutableStateOf<List<FsEntry>?>(null) }
    var failed by remember { mutableStateOf(false) }
    var reload by remember { mutableIntStateOf(0) }
    val picked = remember { mutableStateListOf<String>() }
    var moving by remember { mutableStateOf<List<String>>(emptyList()) }
    var editing by remember { mutableStateOf<FileEdit?>(null) }
    var problem by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    LaunchedEffect(path) { onPath(path) }
    val refused = stringResource(R.string.pcr_files_get_failed)
    LaunchedEffect(hub) {
        val before = hub.refusals.value
        hub.refusals.collect { if (it != before) problem = refused }
    }
    LaunchedEffect(path, reload) {
        if (reload == 0) entries = null
        failed = false
        val r = hub.list(path)
        if (r == null) failed = true else entries = r
    }
    fun open(to: String) { stack.add(path); path = to; picked.clear(); reload = 0 }
    fun up() { path = stack.removeAt(stack.lastIndex); picked.clear(); reload = 0 }
    fun run(m: com.pcremote.agent.Msg) {
        busy = true; problem = null
        scope.launch {
            problem = hub.edit(m)
            busy = false
            reload++
        }
    }
    BackHandler(enabled = stack.isNotEmpty()) { up() }
    // Ctrl or Shift held on the last mouse press: that click picks the row instead of opening it.
    var pickModifier by remember { mutableStateOf(false) }
    val list = entries?.distinctBy { it.path }
    Column(Modifier.fillMaxSize()) {
        // Where you are: the folder's name large, the full path muted under it.
        Row(Modifier.padding(start = 12.dp, end = 12.dp, top = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            if (stack.isNotEmpty()) IconButton({ up() }) { Icon(painterResource(R.drawable.lucide_arrow_up), stringResource(R.string.pcr_files_up), tint = c.text) }
            Column(Modifier.weight(1f).padding(start = 4.dp)) {
                Text(if (path.isEmpty()) stringResource(R.string.pcr_files_this_pc) else path.trimEnd('/', '\\').substringAfterLast('/').substringAfterLast('\\').ifEmpty { path },
                    color = c.text, style = displayStyle(22), maxLines = 1, overflow = TextOverflow.Ellipsis)
                if (path.isNotEmpty()) Text(path, color = c.textDim, style = MaterialTheme.typography.bodySmall, maxLines = 1, overflow = TextOverflow.StartEllipsis)
            }
            if (canEdit && path.isNotEmpty() && moving.isEmpty() && picked.isEmpty()) {
                IconButton({ editing = FileEdit.Name(null, "") }) { Icon(painterResource(R.drawable.lucide_folder_plus), stringResource(R.string.pcr_files_new_folder), tint = c.text) }
                if (uploadInHeader) AnchoredMenu(stringResource(R.string.pcr_files_upload_here), listOf(
                    MenuItem(R.drawable.lucide_upload, stringResource(R.string.pcr_files_upload_files_here)) { onUpload(path, false) },
                    MenuItem(R.drawable.lucide_folder_up, stringResource(R.string.pcr_files_upload_folder_here)) { onUpload(path, true) },
                ))
            }
            onClose?.let { IconButton(it) { Icon(painterResource(R.drawable.lucide_x), stringResource(R.string.pcr_files_close), tint = c.text) } }
        }
        problem?.let { Text(it, color = c.bad, style = MaterialTheme.typography.bodySmall, modifier = Modifier.padding(horizontal = 20.dp, vertical = 4.dp)) }
        // Picked rows: the count in mint, then what can be done with them (the desktop's selection bar).
        if (picked.isNotEmpty() && list != null) {
            val chosen = list.filter { it.path in picked }
            Row(Modifier.padding(horizontal = 16.dp, vertical = 6.dp).fillMaxWidth().clip(MidnightShapes.pill).background(c.surfaceHigh)
                .border(1.dp, c.accent.copy(alpha = 0.35f), MidnightShapes.pill).padding(start = 16.dp, end = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                // As the desktop banner: the count, then how many folders and the size of the files.
                // On a phone the whole line doesn't fit beside four buttons: the count leads in mint, the rest goes under it.
                val (count, rest) = pickedText(chosen.size, chosen.count { it.dir }, chosen.filter { !it.dir }.sumOf { it.size }).split(" · ", limit = 2).let { it[0] to it.getOrElse(1) { "" } }
                Column(Modifier.weight(1f).padding(vertical = 6.dp)) {
                    Text(count, color = c.accent, style = displayStyle(15), maxLines = 1)
                    if (rest.isNotEmpty()) Text(rest, color = c.textDim, fontSize = 12.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
                IconButton({ chosen.forEach { hub.download(it.path) }; picked.clear() }) { Icon(painterResource(R.drawable.lucide_download), stringResource(R.string.pcr_files_download), tint = c.text) }
                if (canEdit) {
                    IconButton({ moving = chosen.map { it.path }; picked.clear() }) { Icon(painterResource(R.drawable.lucide_folder_input), stringResource(R.string.pcr_files_move), tint = c.text) }
                    IconButton({ editing = FileEdit.Delete(chosen) }) { Icon(painterResource(R.drawable.lucide_trash_2), stringResource(R.string.pcr_files_delete), tint = c.bad) }
                }
                IconButton({ picked.clear() }) { Icon(painterResource(R.drawable.lucide_x), stringResource(R.string.pcr_files_clear_picked), tint = c.textDim) }
            }
        }
        // Moving: open the folder to move into, then Move here.
        if (moving.isNotEmpty()) {
            Row(Modifier.padding(horizontal = 16.dp, vertical = 6.dp).fillMaxWidth().glass(MidnightShapes.pill).padding(start = 16.dp, end = 6.dp, top = 6.dp, bottom = 6.dp),
                verticalAlignment = Alignment.CenterVertically) {
                Text(androidx.compose.ui.res.pluralStringResource(R.plurals.pcr_files_moving, moving.size, moving.size), color = c.text,
                    style = MaterialTheme.typography.bodyMedium, modifier = Modifier.weight(1f))
                GhostButton(stringResource(R.string.pcr_cancel), { moving = emptyList() }, compact = true)
                Spacer(Modifier.width(8.dp))
                PrimaryButton(stringResource(R.string.pcr_files_move_here), { run(com.pcremote.agent.Msg.FsMove(moving, path)); moving = emptyList() },
                    enabled = path.isNotEmpty() && !busy, compact = true)
            }
        }
        when {
            failed -> Column(Modifier.padding(24.dp)) {
                Text(hub.listProblem ?: stringResource(R.string.pcr_files_browse_failed), color = c.textDim)
                GhostButton(stringResource(R.string.pcr_retry), { reload++ }, Modifier.padding(top = 8.dp), compact = true)
            }
            list == null -> Box(Modifier.fillMaxWidth().padding(32.dp), contentAlignment = Alignment.Center) { CircularProgressIndicator(color = c.accent) }
            list.isEmpty() -> Text(stringResource(R.string.pcr_files_empty), color = c.textDim, modifier = Modifier.padding(24.dp))
            else -> LazyColumn(contentPadding = PaddingValues(16.dp, 4.dp, 16.dp, 24.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                items(list, key = { it.path }) { e ->
                    val on = e.path in picked
                    val picking = picked.isNotEmpty()
                    val menuOpen = remember(e.path) { mutableStateOf(false) }
                    val canPick = path.isNotEmpty() && moving.isEmpty()
                    Row(Modifier.fillMaxWidth().glass(MidnightShapes.control)
                        .then(if (on) Modifier.background(c.accent.copy(alpha = 0.10f)).border(1.dp, c.accent.copy(alpha = 0.45f), MidnightShapes.control) else Modifier)
                        // With a mouse: a right click opens the row's menu, Ctrl or Shift and a click picks, as on the desktop.
                        .then(if (canPick && canEdit && !picking) Modifier.onSecondaryClick { menuOpen.value = true } else Modifier)
                        .onPointerEvent { mods -> pickModifier = mods }
                        .hoverSurface(MidnightShapes.control)
                        .combinedClickable(
                            onClick = {
                                if (canPick && pickModifier && !picking) picked.add(e.path)
                                else if (picking) { if (on) picked.remove(e.path) else picked.add(e.path) } else if (e.dir) open(e.path)
                            },
                            onLongClick = { if (path.isNotEmpty() && moving.isEmpty()) { if (on) picked.remove(e.path) else picked.add(e.path) } },
                        ).padding(start = 14.dp, top = 6.dp, bottom = 6.dp),
                        verticalAlignment = Alignment.CenterVertically) {
                        Icon(painterResource(if (on) R.drawable.lucide_check else if (e.dir) R.drawable.lucide_folder else R.drawable.lucide_file), null,
                            tint = if (on) c.accent else c.textDim)
                        Spacer(Modifier.width(14.dp))
                        Column(Modifier.weight(1f).padding(vertical = 6.dp)) {
                            Text(e.name, color = c.text, style = MaterialTheme.typography.bodyLarge, maxLines = 1, overflow = TextOverflow.Ellipsis,
                                modifier = Modifier.padding(end = 14.dp))
                            if (!e.dir || e.mtime > 0) Text(listOfNotNull(e.size.takeIf { !e.dir }?.let(Format::bytes),
                                e.mtime.takeIf { it > 0 }?.let(::isoDate)).joinToString(" · "),
                                color = c.textDim, style = MaterialTheme.typography.bodySmall)
                        }
                        if (path.isNotEmpty() && !picking && moving.isEmpty()) {
                            if (canEdit) AnchoredMenu(stringResource(R.string.pcr_files_more, e.name), state = menuOpen, items = listOf(
                                MenuItem(R.drawable.lucide_download, stringResource(R.string.pcr_files_download)) { hub.download(e.path) },
                                MenuItem(R.drawable.lucide_pencil, stringResource(R.string.pcr_files_rename)) { editing = FileEdit.Name(e.path, e.name) },
                                MenuItem(R.drawable.lucide_folder_input, stringResource(R.string.pcr_files_move)) { moving = listOf(e.path) },
                                MenuItem(R.drawable.lucide_trash_2, stringResource(R.string.pcr_files_delete), destructive = true) { editing = FileEdit.Delete(listOf(e)) },
                            ))
                            // Without editing, the quiet download glyph the desktop rows have.
                            else IconButton({ hub.download(e.path) }) { Icon(painterResource(R.drawable.lucide_download), stringResource(R.string.pcr_files_download), tint = c.textDim) }
                        }
                    }
                }
            }
        }
    }
    when (val ed = editing) {
        is FileEdit.Name -> {
            var name by remember(ed) { mutableStateOf(ed.start) }
            val renaming = ed.path != null
            FlatDialog(stringResource(if (renaming) R.string.pcr_files_rename else R.string.pcr_files_new_folder), { editing = null }, actions = {
                GhostButton(stringResource(R.string.pcr_cancel), { editing = null }, compact = true)
                PrimaryButton(stringResource(if (renaming) R.string.pcr_files_rename else R.string.pcr_files_make), {
                    run(if (ed.path != null) com.pcremote.agent.Msg.FsRename(ed.path, name.trim()) else com.pcremote.agent.Msg.FsMkdir(path, name.trim()))
                    editing = null
                }, enabled = name.isNotBlank() && name.trim() != ed.start, compact = true)
            }) {
                FlatField(name, { name = it }, stringResource(R.string.pcr_files_name), Modifier.fillMaxWidth())
            }
        }
        is FileEdit.Delete -> FlatDialog(if (ed.entries.size == 1) stringResource(R.string.pcr_files_delete_one, shortName(ed.entries[0].name))
            else stringResource(R.string.pcr_files_delete_many, ed.entries.size), { editing = null }, actions = {
            GhostButton(stringResource(R.string.pcr_cancel), { editing = null }, compact = true)
            GhostButton(stringResource(R.string.pcr_files_delete), {
                run(com.pcremote.agent.Msg.FsDelete(ed.entries.map { it.path })); picked.clear(); editing = null
            }, tint = c.bad, compact = true)
        }) {
            Text(deleteNote(ed.entries.size, ed.entries.count { it.dir }), color = c.textDim, style = MaterialTheme.typography.bodyMedium)
        }
        null -> {}
    }
}

/** A long name's two ends: a dialog's title has no limit, and 200 letters of it push the buttons off a low screen. */
internal fun shortName(name: String): String = if (name.length <= 60) name else name.take(40) + "…" + name.takeLast(16)

/** The desktop's picked banner: "3 picked · 1 folder · 2.3 MB". */
internal fun pickedText(count: Int, folders: Int, bytes: Long): String {
    var text = "$count picked"
    if (folders > 0) text += " · $folders folder${if (folders == 1) "" else "s"}"
    if (bytes > 0) text += " · ${Format.bytes(bytes)}"
    return text
}

/** The desktop's modified column: the UTC day as 2026-10-26. */
internal fun isoDate(secs: Long): String =
    java.time.Instant.ofEpochSecond(secs).atZone(java.time.ZoneOffset.UTC).toLocalDate().toString()

/** The desktop's delete warning, word for word. */
internal fun deleteNote(count: Int, folders: Int): String {
    var text = if (count == 1) "It is deleted for good on this computer, not put in its Recycle Bin or Trash."
        else "They are deleted for good on this computer, not put in its Recycle Bin or Trash."
    if (folders > 0) text += if (folders == 1) " Everything inside the folder goes too." else " Everything inside the folders goes too."
    return text
}
