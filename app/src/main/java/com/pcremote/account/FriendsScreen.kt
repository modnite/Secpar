package com.pcremote.account

import androidx.compose.foundation.layout.Box
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.foundation.selection.toggleable
import android.content.Intent
import android.net.Uri
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.pcremote.R
import com.pcremote.ui.components.*
import com.pcremote.ui.theme.LocalMidnight
import kotlinx.coroutines.launch


/** Friends: people only. Their computers are on Computers; a friend's count opens them there. */
@Composable
fun FriendsPage(state: AccountUi, acts: AccountActions, modifier: Modifier = Modifier, alertsOn: Boolean = false) {
    val c = LocalMidnight.current
    var query by remember { mutableStateOf("") }
    // Asked again when the friends change, so a person just added stops offering Add.
    LaunchedEffect(query, state.user?.id, state.friends) {
        if (query.isNotBlank() && state.user != null) { kotlinx.coroutines.delay(300); acts.search(query) }
    }
    val user = state.user
    // In a wide window the page keeps a readable width in the middle; the wheel scrolls it anywhere.
    val wide = com.pcremote.home.LocalWide.current
    Box(modifier.fillMaxSize().verticalScroll(rememberScrollState()), contentAlignment = Alignment.TopCenter) {
    Column(Modifier.widthIn(max = if (wide) 680.dp else androidx.compose.ui.unit.Dp.Infinity).fillMaxWidth()
        .padding(horizontal = 20.dp, vertical = if (wide) 16.dp else 8.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp)) {
        if (user == null) return@Column
        val accepted = state.friends.filter { it.accepted }
        fun computersOf(f: Friend) = state.friendComputers.filter { it.owner == f.id || it.ownerHandle == f.handle }
        val online = accepted.count { computersOf(it).isNotEmpty() }
        Row(verticalAlignment = Alignment.Bottom) {
            Text("Friends", color = c.text, style = com.pcremote.ui.theme.displayStyle(28))
            Spacer(Modifier.width(10.dp))
            if (!state.loading) Text("$online online · ${state.friendComputers.size} ${if (state.friendComputers.size == 1) "computer" else "computers"}",
                color = c.textDim, style = MaterialTheme.typography.bodyMedium, modifier = Modifier.padding(bottom = 5.dp))
        }
        FriendSection {
            FlatField(query, { query = it }, FriendsModel.ADD_FRIEND, Modifier.fillMaxWidth())
            if (query.isNotBlank()) {
                val people = FriendsModel.people(query, state.people, state.friends, user.id, state.peopleFor == query, user.handle)
                if (people.isEmpty() && state.peopleFor == query) Text(FriendsModel.NO_ONE, color = c.textDim, style = MaterialTheme.typography.bodyMedium)
                people.forEach { person ->
                    Row(Modifier.fillMaxWidth().heightIn(min = 40.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Text("@${person.handle}", color = c.text, style = MaterialTheme.typography.bodyMedium, maxLines = 1,
                            overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
                        val label = FriendsModel.personLabel(person)
                        if (label == null) GhostButton(FriendsModel.ADD, { acts.friend(FriendAction.INVITE, person.handle) }, compact = true, enabled = !state.working)
                        else Text(label, color = c.textDim, style = MaterialTheme.typography.bodySmall)
                    }
                }
            }
        }
        // Requests in one place: people asking to be friends and friends asking to use a computer.
        val waiting = FriendsModel.waiting(state.requests, user.id)
        val incoming = state.friends.filter { FriendsModel.label(it, user.id) == FriendLabel.ACCEPT }
        val sent = state.friends.filter { !it.accepted && FriendsModel.label(it, user.id) == FriendLabel.REQUEST_SENT }
        if (waiting.isNotEmpty() || incoming.isNotEmpty()) FriendSection {
            Text("Requests", color = c.text, style = com.pcremote.ui.theme.displayStyle(15))
            incoming.forEach { friend ->
                RequestRow(friend.handle, "Friend request", state.working,
                    { acts.friend(FriendAction.REMOVE, friend.id) }, { acts.friend(FriendAction.ACCEPT, friend.id) })
            }
            waiting.forEach { request ->
                RequestRow(request.guestHandle, "Wants to use ${request.computerName ?: "your computer"}", state.working,
                    { acts.answer(Answer.DENY_CONNECTION, request.id) }, { acts.answer(Answer.ALLOW_CONNECTION, request.id) })
            }
        }
        if (accepted.isEmpty() && sent.isEmpty() && !state.loading) Text(FriendsModel.EMPTY, color = c.textDim, style = MaterialTheme.typography.bodyMedium)
        // Keyed, so an open menu goes with its person instead of passing to the next one in the list.
        accepted.forEach { friend ->
            key(friend.id) { FriendSection { FriendRow(friend, user.id, state.working, acts, computersOf(friend)) } }
        }
        sent.forEach { friend -> key(friend.id) { FriendSection { FriendRow(friend, user.id, state.working, acts) } } }
        if (state.blocked.isNotEmpty()) FriendSection { BlockedList(state.blocked, state.working, acts) }
        // The sent request already reads "Request sent" on its own row, so that note isn't repeated below.
        state.note?.takeIf { !(it == AccountText.REQUEST_SENT && sent.isNotEmpty()) }
            ?.let { Text(it, color = c.textDim, style = MaterialTheme.typography.bodySmall) }
    }
    }
}

/** One request: avatar, who, what, then Decline and Accept. */
@Composable
private fun RequestRow(handle: String, what: String, working: Boolean, decline: () -> Unit, accept: () -> Unit) {
    val c = LocalMidnight.current
    // On a phone the buttons drop under the name so the request text never wraps or cuts off.
    androidx.compose.foundation.layout.BoxWithConstraints(Modifier.fillMaxWidth()) {
        val maxWidthNow = maxWidth
        val narrow = maxWidth < 360.dp
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                Avatar(handle, 32)
                Column(Modifier.weight(1f)) {
                    Text(handle, color = c.text, style = com.pcremote.ui.theme.displayStyle(15), maxLines = 1, overflow = TextOverflow.Ellipsis)
                    Text(what, color = c.textDim, style = MaterialTheme.typography.bodySmall, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
                if (!narrow) {
                    GhostButton(FriendsModel.DENY, decline, compact = true, enabled = !working)
                    PrimaryButton(FriendsModel.ALLOW, accept, compact = true, enabled = !working)
                }
            }
            if (narrow) Row(Modifier.fillMaxWidth().padding(start = if (maxWidthNow < 260.dp) 0.dp else 42.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                GhostButton(FriendsModel.DENY, decline, Modifier.weight(1f), compact = true, enabled = !working)
                PrimaryButton(FriendsModel.ALLOW, accept, Modifier.weight(1f), compact = true, enabled = !working)
            }
        }
    }
}

/**
 * General's Account group: who is signed in, Sign out, Show me in search and request notifications.
 * Signed out, a row that leads to the sign-in form on Computers.
 */
@Composable
fun AccountGroup(state: AccountUi, acts: AccountActions, alertsOn: Boolean, signIn: () -> Unit) {
    val c = LocalMidnight.current
    val ctx = LocalContext.current
    val permission = androidx.activity.compose.rememberLauncherForActivityResult(
        androidx.activity.result.contract.ActivityResultContracts.RequestPermission()) { granted -> acts.setAlerts(granted) }
    val user = state.user
    Column(Modifier.fillMaxWidth().clip(com.pcremote.ui.theme.MidnightShapes.card).background(c.surface)
        .padding(start = 14.dp, end = 8.dp, top = 12.dp, bottom = 8.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        if (user == null) {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                Text("Not signed in", color = c.text, style = MaterialTheme.typography.bodyMedium, modifier = Modifier.weight(1f))
                GhostButton("Sign in", signIn, compact = true)
            }
            return@Column
        }
        // The system photo picker: no permission needed. The picture is squared and shrunk off the main thread.
        val scope = rememberCoroutineScope()
        var photoNote by remember { mutableStateOf<String?>(null) }
        var preparing by remember { mutableStateOf(false) }
        val picker = androidx.activity.compose.rememberLauncherForActivityResult(
            androidx.activity.result.contract.ActivityResultContracts.PickVisualMedia()) { uri ->
            if (uri == null) return@rememberLauncherForActivityResult
            preparing = true; photoNote = null
            scope.launch {
                val jpeg = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) { runCatching { loadPhoto(ctx, uri) }.getOrNull() }
                if (jpeg == null) { preparing = false; photoNote = "Can't use that picture"; return@launch }
                acts.setPhoto(jpeg) { preparing = false; photoNote = it }
            }
        }
        val pick = { if (!preparing && !state.working) picker.launch(androidx.activity.result.PickVisualMediaRequest(
            androidx.activity.result.contract.ActivityResultContracts.PickVisualMedia.ImageOnly)) }
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            Avatar(user.handle, 40, Modifier.clip(androidx.compose.foundation.shape.CircleShape)
                .clickable(onClickLabel = if (user.avatar != null) "Change photo" else "Add photo") { pick() })
            Column(Modifier.weight(1f)) {
                Text("@${user.handle}", color = c.text, style = com.pcremote.ui.theme.displayStyle(18), maxLines = 1,
                    overflow = TextOverflow.Ellipsis)
                // On a narrow phone Remove drops under Change photo rather than breaking up.
                @OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)
                FlowRow(horizontalArrangement = Arrangement.spacedBy(14.dp)) {
                    Text(maxLines = 1, softWrap = false, text = if (preparing) "Opening…" else if (user.avatar != null) "Change photo" else "Add photo", color = c.accent,
                        style = MaterialTheme.typography.bodySmall, modifier = Modifier.clickable(enabled = !preparing && !state.working) { pick() }.padding(vertical = 4.dp))
                    if (user.avatar != null) Text("Remove", maxLines = 1, softWrap = false, color = c.textDim, style = MaterialTheme.typography.bodySmall,
                        modifier = Modifier.clickable(enabled = !preparing && !state.working) { preparing = true; photoNote = null; acts.setPhoto(null) { preparing = false; photoNote = it } }.padding(vertical = 4.dp))
                }
            }
            GhostButton("Sign out", { if (!state.busy) acts.signOut() }, compact = true, enabled = !state.busy)
        }
        photoNote?.let { Text(it, color = c.textDim, style = MaterialTheme.typography.bodySmall) }
        var visibleNote by remember { mutableStateOf<String?>(null) }
        SwitchRow(FriendsModel.SHOW_ME, user.visible) { on -> visibleNote = null; acts.setVisible(on) { visibleNote = it } }
        visibleNote?.let { Text(it, color = c.bad, style = MaterialTheme.typography.bodySmall) }
        SwitchRow(FriendsModel.NOTIFY, alertsOn) { on ->
            if (!on) acts.setAlerts(false)
            else if (android.os.Build.VERSION.SDK_INT >= 33 &&
                androidx.core.content.ContextCompat.checkSelfPermission(ctx, android.Manifest.permission.POST_NOTIFICATIONS) !=
                android.content.pm.PackageManager.PERMISSION_GRANTED) permission.launch(android.Manifest.permission.POST_NOTIFICATIONS)
            else acts.setAlerts(true)
        }
    }
}

@Composable
private fun FriendSection(content: @Composable ColumnScope.() -> Unit) {
    val c = LocalMidnight.current
    val shape = RoundedCornerShape(16.dp)
    Column(Modifier.fillMaxWidth().clip(shape).background(c.surface).padding(14.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp), content = content)
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun FriendGlyph(@androidx.annotation.DrawableRes icon: Int, label: String, allowed: Boolean = true) {
    val c = LocalMidnight.current
    TooltipBox(positionProvider = TooltipDefaults.rememberPlainTooltipPositionProvider(),
        tooltip = { PlainTooltip { Text(label) } }, state = rememberTooltipState()) {
        Icon(painterResource(icon), label, tint = if (allowed) c.accent else c.textDim, modifier = Modifier.size(18.dp))
    }
}

/** Their profile photo, or a round initial on the person's own colour, as on the desktop. */
@Composable
fun Avatar(handle: String, size: Int = 40, modifier: Modifier = Modifier) {
    val photo = rememberAvatar(handle)
    if (photo != null) {
        androidx.compose.foundation.Image(photo, null, modifier.size(size.dp).clip(androidx.compose.foundation.shape.CircleShape),
            contentScale = androidx.compose.ui.layout.ContentScale.Crop)
        return
    }
    val tint = Color(FriendsModel.avatarTint(handle))
    Box(modifier.size(size.dp).clip(RoundedCornerShape((size / 2).dp)).background(tint), contentAlignment = Alignment.Center) {
        Text(FriendsModel.initial(handle), color = Color(0xFF04110C), style = com.pcremote.ui.theme.displayStyle(size * 2 / 5 + 2))
    }
}

@Composable
private fun FriendRow(friend: Friend, ownId: String, working: Boolean, acts: AccountActions, computers: List<FriendComputer> = emptyList()) {
    val c = LocalMidnight.current
    val label = FriendsModel.label(friend, ownId)
    var settingsOpen by remember(friend.id) { mutableStateOf(com.pcremote.ui.components.ReviewHint.friend == friend.handle) }
    var confirmRemove by remember(friend.id) { mutableStateOf(false) }
    var confirmBlock by remember(friend.id) { mutableStateOf(false) }
    val menuOpen = remember(friend.id) { mutableStateOf(false) }
    // Closing the menu takes back a first tap on Block or Remove.
    LaunchedEffect(menuOpen.value) { if (!menuOpen.value) { confirmRemove = false; confirmBlock = false } }
    val tapAgain = androidx.compose.ui.res.stringResource(R.string.pcr_pw_tap_again)
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            Avatar(friend.handle)
            Column(Modifier.weight(1f)) {
                Text(friend.handle, color = c.text, style = com.pcremote.ui.theme.displayStyle(17), maxLines = 1, overflow = TextOverflow.Ellipsis)
                if (friend.accepted) {
                    val n = computers.size
                    if (n == 0) Text("Offline", color = c.textDim, style = MaterialTheme.typography.bodySmall, maxLines = 1)
                    else Text(if (n == 1) "1 computer ›" else "$n computers ›", color = c.accent, style = MaterialTheme.typography.bodySmall, maxLines = 1,
                        modifier = Modifier.clickable(role = androidx.compose.ui.semantics.Role.Button) { com.pcremote.home.HomeNav.show(computers.first().id) })
                }
            }
            when (label) {
                FriendLabel.ACCEPT, FriendLabel.FRIEND -> {}
                else -> Text(FriendsModel.labelText(label), color = c.textDim, style = MaterialTheme.typography.bodySmall)
            }
            if (friend.accepted) Box(Modifier.size(40.dp).clip(RoundedCornerShape(20.dp)).background(if (settingsOpen) c.surfaceHigh else Color.Transparent)
                .toggleable(value = settingsOpen, role = androidx.compose.ui.semantics.Role.Switch) { settingsOpen = it }
                .semantics { contentDescription = "What ${friend.handle} can do" }, contentAlignment = Alignment.Center) {
                Icon(painterResource(R.drawable.lucide_settings), null, tint = if (settingsOpen) c.accent else c.textDim, modifier = Modifier.size(18.dp))
            }
            AnchoredMenu(friend.handle, listOf(
                // Neither can be undone from here (they would have to accept a new request), so
                // both ask once more, as Forget does: the row turns into "Tap again".
                MenuItem(R.drawable.lucide_ban, if (confirmBlock) tapAgain else FriendsModel.BLOCK, keepOpen = !confirmBlock) {
                    if (confirmBlock) acts.friend(FriendAction.BLOCK, friend.id) else { confirmBlock = true; confirmRemove = false }
                },
                MenuItem(R.drawable.lucide_user_minus, if (confirmRemove) tapAgain else FriendsModel.removeText(friend),
                    destructive = friend.accepted, keepOpen = friend.accepted && !confirmRemove) {
                    if (!friend.accepted || confirmRemove) acts.friend(FriendAction.REMOVE, friend.id) else { confirmRemove = true; confirmBlock = false }
                },
            ), state = menuOpen)
        }
        // What this friend may do on your computers, behind the gear as on the desktop.
        if (friend.accepted && settingsOpen) Column(Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp)).background(c.bg).padding(12.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text("What they can do", color = c.textDim, style = MaterialTheme.typography.bodySmall)
            // The connect choice gets its own line: beside five toggles it shrank to one letter.
            FlatDropdown("", if (friend.connect == "always") "Any time" else "Ask first", listOf("Any time", "Ask first"), { i ->
                val value = if (i == 0) "always" else "ask"
                if (value != friend.connect) acts.friendSetting(friend.id, null, value)
            }, Modifier.fillMaxWidth())
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                PermissionToggle(R.drawable.lucide_keyboard, "Keyboard", friend.keyboard, Modifier.weight(1f)) { acts.friendInput(friend.id, !friend.keyboard, null) }
                PermissionToggle(R.drawable.lucide_mouse, "Mouse", friend.mouse, Modifier.weight(1f)) { acts.friendInput(friend.id, null, !friend.mouse) }
                PermissionToggle(R.drawable.lucide_folder, "Files", friend.browse, Modifier.weight(1f)) { acts.friendBrowse(friend.id, !friend.browse) }
                friend.mic?.let { mic -> PermissionToggle(R.drawable.lucide_mic, "Microphone", mic, Modifier.weight(1f)) { acts.friendMic(friend.id, !mic) } }
                friend.cam?.let { cam -> PermissionToggle(R.drawable.lucide_video, "Camera", cam, Modifier.weight(1f)) { acts.friendCam(friend.id, !cam) } }
            }
        }
    }
}

/** One permission as a glyph toggle, outlined in the accent colour when allowed. The word is for screen readers. */
@Composable
private fun PermissionToggle(@androidx.annotation.DrawableRes icon: Int, label: String, on: Boolean, modifier: Modifier, onClick: () -> Unit) {
    val c = LocalMidnight.current
    Box(modifier.height(32.dp).clip(com.pcremote.ui.theme.MidnightShapes.control).background(if (on) c.surfaceHigh else c.surface)
        .border(1.dp, if (on) c.accent else c.controlBorder, com.pcremote.ui.theme.MidnightShapes.control)
        .toggleable(value = on, role = androidx.compose.ui.semantics.Role.Switch) { onClick() }
        .semantics { contentDescription = label },
        contentAlignment = Alignment.Center) {
        Icon(painterResource(icon), null, tint = if (on) c.accent else c.textDim, modifier = Modifier.size(18.dp))
    }
}

@Composable
private fun BlockedList(blocked: List<AccountUser>, working: Boolean, acts: AccountActions) {
    val c = LocalMidnight.current
    var open by remember { mutableStateOf(false) }
    Row(Modifier.fillMaxWidth().heightIn(min = 48.dp).clickable { open = !open }, verticalAlignment = Alignment.CenterVertically) {
        Icon(painterResource(if (open) R.drawable.lucide_chevron_down else R.drawable.lucide_chevron_right), null, tint = c.textDim,
            modifier = Modifier.size(18.dp))
        Spacer(Modifier.width(6.dp))
        Text(FriendsModel.BLOCKED_HEADING, color = c.text, style = MaterialTheme.typography.titleSmall)
    }
    if (open) blocked.forEach { person ->
        Row(Modifier.fillMaxWidth().padding(start = 24.dp), verticalAlignment = Alignment.CenterVertically) {
            Text(person.handle, color = c.text, style = MaterialTheme.typography.bodyMedium, maxLines = 1, overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f))
            GhostButton(FriendsModel.UNBLOCK, { acts.friend(FriendAction.UNBLOCK, person.id) }, compact = true, enabled = !working)
        }
    }
}

/** Reads a picked picture, scaled down while decoding, upright, and makes the photo to upload. */
private fun loadPhoto(ctx: android.content.Context, uri: Uri): ByteArray? {
    if (android.os.Build.VERSION.SDK_INT >= 28) {
        // ImageDecoder applies the photo's EXIF turn, so a face taken sideways comes out upright.
        val source = android.graphics.ImageDecoder.createSource(ctx.contentResolver, uri)
        val bitmap = android.graphics.ImageDecoder.decodeBitmap(source) { decoder, info, _ ->
            val edge = minOf(info.size.width, info.size.height)
            var sample = 1
            while (edge / (sample * 2) >= Avatars.UPLOAD_SIDE) sample *= 2
            decoder.setTargetSampleSize(sample)
            decoder.allocator = android.graphics.ImageDecoder.ALLOCATOR_SOFTWARE
        }
        return Avatars.prepare(bitmap)
    }
    val bounds = android.graphics.BitmapFactory.Options().apply { inJustDecodeBounds = true }
    ctx.contentResolver.openInputStream(uri)?.use { android.graphics.BitmapFactory.decodeStream(it, null, bounds) }
    if (bounds.outWidth <= 0 || bounds.outHeight <= 0) return null
    var sample = 1
    while (minOf(bounds.outWidth, bounds.outHeight) / (sample * 2) >= Avatars.UPLOAD_SIDE) sample *= 2
    val opts = android.graphics.BitmapFactory.Options().apply { inSampleSize = sample }
    val bitmap = ctx.contentResolver.openInputStream(uri)?.use { android.graphics.BitmapFactory.decodeStream(it, null, opts) } ?: return null
    return Avatars.prepare(bitmap)
}
