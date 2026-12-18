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


/** Friends use the same account and permissions; this page only arranges their controls. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun FriendsPage(state: AccountUi, acts: AccountActions, modifier: Modifier = Modifier, alertsOn: Boolean = false) {
    val c = LocalMidnight.current
    val ctx = LocalContext.current
    var query by remember { mutableStateOf("") }
    var findOpen by remember { mutableStateOf(false) }
    var preferencesOpen by remember { mutableStateOf(false) }
    val permission = androidx.activity.compose.rememberLauncherForActivityResult(
        androidx.activity.result.contract.ActivityResultContracts.RequestPermission()) { granted -> acts.setAlerts(granted) }
    LaunchedEffect(query, findOpen, state.user?.id) {
        if (findOpen && state.user != null) { kotlinx.coroutines.delay(300); acts.search(query) }
    }
    val user = state.user
    // In a wide window the page keeps a readable width in the middle; the wheel scrolls it anywhere.
    val wide = com.pcremote.home.LocalWide.current
    Box(modifier.fillMaxSize().verticalScroll(rememberScrollState()), contentAlignment = Alignment.TopCenter) {
    Column(Modifier.widthIn(max = if (wide) 680.dp else androidx.compose.ui.unit.Dp.Infinity).fillMaxWidth()
        .padding(horizontal = 20.dp, vertical = if (wide) 16.dp else 8.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp)) {
        if (user == null) {
            Text("Sign in on Computers.", color = c.textDim, style = MaterialTheme.typography.bodyMedium)
            return@Column
        }
        val accepted = state.friends.filter { it.accepted }
        val joinable = state.friendComputers.size
        Text("Friends", color = c.text, style = com.pcremote.ui.theme.displayStyle(28))
        Text("${accepted.size} ${if (accepted.size == 1) "friend" else "friends"} · $joinable ${if (joinable == 1) "computer" else "computers"} you can join",
            color = c.textDim, style = MaterialTheme.typography.bodyMedium)
        Row(Modifier.fillMaxWidth().padding(top = 4.dp), horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
            PrimaryButton(if (findOpen) "Close search" else FriendsModel.FIND_PEOPLE, { findOpen = !findOpen },
                // A wide window keeps the button its own size rather than a bar across the page.
                modifier = if (wide) Modifier else Modifier.weight(1f), compact = true, icon = if (findOpen) null else R.drawable.lucide_user_plus)
            GhostButton("Settings", { preferencesOpen = true }, compact = true, icon = R.drawable.lucide_settings)
        }
        if (findOpen) FriendSection {
            FlatField(query, { query = it }, FriendsModel.SEARCH_HINT, Modifier.fillMaxWidth())
            if (state.people.isEmpty()) Text(FriendsModel.NO_ONE, color = c.textDim, style = MaterialTheme.typography.bodyMedium)
            state.people.forEach { person ->
                Row(Modifier.fillMaxWidth().heightIn(min = 40.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text("@${person.handle}", color = c.text, style = MaterialTheme.typography.bodyMedium, maxLines = 1,
                        overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
                    val label = FriendsModel.personLabel(person)
                    if (label == null) PrimaryButton(FriendsModel.ADD, { acts.friend(FriendAction.INVITE, person.handle) }, compact = true, enabled = !state.working)
                    else Text(label, color = c.textDim, style = MaterialTheme.typography.bodySmall)
                }
            }
        }
        val waiting = FriendsModel.waiting(state.requests, user.id)
        if (waiting.isNotEmpty()) FriendSection {
            Text("Connection requests", color = c.text, style = com.pcremote.ui.theme.displayStyle(15))
            waiting.forEach { request ->
                Text(FriendsModel.requestText(request), color = c.text, style = MaterialTheme.typography.bodyMedium)
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    GhostButton(FriendsModel.DENY, { acts.answer(Answer.DENY_CONNECTION, request.id) }, modifier = Modifier.weight(1f), compact = true, enabled = !state.working)
                    PrimaryButton(FriendsModel.ALLOW, { acts.answer(Answer.ALLOW_CONNECTION, request.id) }, modifier = Modifier.weight(1f), compact = true, enabled = !state.working)
                }
            }
        }
        val requests = state.friends.filterNot { it.accepted }
        if (requests.isNotEmpty()) FriendSection {
            Text("Friend requests", color = c.text, style = com.pcremote.ui.theme.displayStyle(15))
            requests.forEach { FriendRow(it, user.id, state.working, acts) }
        }
        if (accepted.isEmpty()) Text(FriendsModel.EMPTY, color = c.textDim, style = MaterialTheme.typography.bodyMedium)
        accepted.forEach { friend ->
            FriendSection {
                FriendRow(friend, user.id, state.working, acts, state.friendComputers.filter { it.owner == friend.id || it.ownerHandle == friend.handle }.size)
                FriendComputersList(state, acts, state.friendComputers.filter { it.owner == friend.id || it.ownerHandle == friend.handle })
            }
        }
        // Computers whose owner is not in the list yet (an older service) still show.
        val loose = state.friendComputers.filter { fc -> accepted.none { it.id == fc.owner || it.handle == fc.ownerHandle } }
        if (loose.isNotEmpty()) FriendSection { FriendComputersList(state, acts, loose, heading = true) }
        if (state.blocked.isNotEmpty()) FriendSection { BlockedList(state.blocked, state.working, acts) }
        state.note?.let { Text(it, color = c.textDim, style = MaterialTheme.typography.bodySmall) }
    }
    }
    if (preferencesOpen && user != null) ModalBottomSheet(onDismissRequest = { preferencesOpen = false },
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true), containerColor = c.surface) {
        Column(Modifier.fillMaxWidth().padding(horizontal = 20.dp).padding(bottom = 24.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text("Friend settings", color = c.text, style = MaterialTheme.typography.titleMedium)
            FlatCheckbox(user.visible, FriendsModel.SHOW_ME, { acts.setVisible(it) })
            FlatCheckbox(alertsOn, FriendsModel.NOTIFY, { on ->
                if (!on) acts.setAlerts(false)
                else if (android.os.Build.VERSION.SDK_INT >= 33 &&
                    androidx.core.content.ContextCompat.checkSelfPermission(ctx, android.Manifest.permission.POST_NOTIFICATIONS) !=
                    android.content.pm.PackageManager.PERMISSION_GRANTED) permission.launch(android.Manifest.permission.POST_NOTIFICATIONS)
                else acts.setAlerts(true)
            })
            GhostButton("Done", { preferencesOpen = false }, modifier = Modifier.fillMaxWidth())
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

/** A friend's online computers as mint chips. Tapping one opens the permission choices to ask with. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun FriendComputersList(state: AccountUi, acts: AccountActions, computers: List<FriendComputer>, heading: Boolean = false) {
    if (computers.isEmpty()) return
    val c = LocalMidnight.current
    var picking by remember { mutableStateOf<String?>(null) }
    var choices by remember { mutableStateOf(GuestChoices()) }
    if (heading) Text(FriendsConnect.HEADING, color = c.text, style = com.pcremote.ui.theme.displayStyle(15))
    FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        computers.forEach { computer ->
            val chosen = picking == computer.id || state.guest?.computerId == computer.id
            Row(Modifier.heightIn(min = 40.dp).clip(RoundedCornerShape(20.dp))
                .background(if (chosen) c.accent.copy(alpha = 0.16f) else c.surfaceHigh)
                .clickable(enabled = state.guest == null) { choices = GuestChoices(); picking = if (picking == computer.id) null else computer.id }
                .padding(start = 14.dp, end = 6.dp),
                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                Text(if (heading) "${computer.name} · @${computer.ownerHandle}" else computer.name, color = c.text,
                    style = com.pcremote.ui.theme.displayStyle(14), maxLines = 1, overflow = TextOverflow.Ellipsis)
                Box(Modifier.size(28.dp).clip(RoundedCornerShape(14.dp)).background(c.accent), contentAlignment = Alignment.Center) {
                    Icon(painterResource(R.drawable.lucide_play), FriendsConnect.CONNECT, tint = c.onAccent, modifier = Modifier.size(14.dp))
                }
            }
        }
    }
    computers.forEach { computer ->
        val progress = state.guest?.takeIf { it.computerId == computer.id }
        if (progress != null) Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            Text(FriendsConnect.phaseText(progress), color = c.textDim, style = MaterialTheme.typography.bodyMedium, modifier = Modifier.weight(1f))
            GhostButton(FriendsConnect.CANCEL, acts.cancelFriendConnect, compact = true)
        }
        else if (picking == computer.id) {
            FlatCheckbox(choices.view, FriendsConnect.VIEW, { choices = choices.copy(view = it) })
            FlatCheckbox(choices.audio, FriendsConnect.AUDIO, { choices = choices.copy(audio = it) })
            FlatCheckbox(choices.input, FriendsConnect.INPUT, { choices = choices.copy(input = it) })
            FlatCheckbox(choices.controller, FriendsConnect.CONTROLLER, { choices = choices.copy(controller = it) })
            FlatCheckbox(choices.clipboard, FriendsConnect.CLIPBOARD, { choices = choices.copy(clipboard = it) })
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                PrimaryButton(FriendsConnect.ASK, { picking = null; acts.connectFriend(computer, choices.permissions(), com.pcremote.nav.Mode.SCREEN) },
                    enabled = choices.permissions().isNotEmpty(), icon = R.drawable.lucide_play)
                GhostButton(FriendsConnect.CANCEL, { picking = null })
            }
        }
    }
}

/** A round initial on the person's own colour, as on the desktop: a solid tint picked from the name, a dark letter. */
@Composable
private fun Avatar(handle: String, size: Int = 40) {
    val tint = Color(FriendsModel.avatarTint(handle))
    Box(Modifier.size(size.dp).clip(RoundedCornerShape((size / 2).dp)).background(tint), contentAlignment = Alignment.Center) {
        Text(FriendsModel.initial(handle), color = Color(0xFF04110C), style = com.pcremote.ui.theme.displayStyle(size * 2 / 5 + 2))
    }
}

@Composable
private fun FriendRow(friend: Friend, ownId: String, working: Boolean, acts: AccountActions, online: Int = 0) {
    val c = LocalMidnight.current
    val label = FriendsModel.label(friend, ownId)
    var settingsOpen by remember(friend.id) { mutableStateOf(false) }
    var confirmRemove by remember(friend.id) { mutableStateOf(false) }
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            Avatar(friend.handle)
            Column(Modifier.weight(1f)) {
                Text(friend.handle, color = c.text, style = com.pcremote.ui.theme.displayStyle(17), maxLines = 1, overflow = TextOverflow.Ellipsis)
                if (friend.accepted) Text(when (online) { 0 -> "No computers online"; 1 -> "1 computer online"; else -> "$online computers online" },
                    color = if (online > 0) c.accent else c.textDim, style = MaterialTheme.typography.bodySmall, maxLines = 1)
            }
            when (label) {
                FriendLabel.ACCEPT -> PrimaryButton(FriendsModel.ACCEPT, { acts.friend(FriendAction.ACCEPT, friend.id) }, compact = true, enabled = !working)
                FriendLabel.FRIEND -> {}
                else -> Text(FriendsModel.labelText(label), color = c.textDim, style = MaterialTheme.typography.bodySmall)
            }
            if (friend.accepted) Box(Modifier.size(40.dp).clip(RoundedCornerShape(20.dp)).background(if (settingsOpen) c.surfaceHigh else Color.Transparent)
                .toggleable(value = settingsOpen, role = androidx.compose.ui.semantics.Role.Switch) { settingsOpen = it }
                .semantics { contentDescription = "What ${friend.handle} can do" }, contentAlignment = Alignment.Center) {
                Icon(painterResource(R.drawable.lucide_settings), null, tint = if (settingsOpen) c.accent else c.textDim, modifier = Modifier.size(18.dp))
            }
            AnchoredMenu(friend.handle, listOf(
                MenuItem(R.drawable.lucide_ban, FriendsModel.BLOCK) { acts.friend(FriendAction.BLOCK, friend.id) },
                // Removing a friend can't be undone from here (they would have to accept a new
                // request), so it asks once more, as Forget does: the row turns into "Tap again".
                MenuItem(R.drawable.lucide_user_minus, if (confirmRemove) androidx.compose.ui.res.stringResource(R.string.pcr_pw_tap_again) else FriendsModel.removeText(friend),
                    destructive = friend.accepted, keepOpen = friend.accepted && !confirmRemove) {
                    if (!friend.accepted || confirmRemove) acts.friend(FriendAction.REMOVE, friend.id) else confirmRemove = true
                },
            ))
        }
        // What this friend may do on your computers, behind the gear as on the desktop.
        if (friend.accepted && settingsOpen) Column(Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp)).background(c.bg).padding(12.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text("What they can do on your computers", color = c.textDim, style = MaterialTheme.typography.bodySmall)
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                FlatDropdown("", if (friend.connect == "always") "Any time" else "Ask first", listOf("Any time", "Ask first"), { i ->
                    val value = if (i == 0) "always" else "ask"
                    if (value != friend.connect) acts.friendSetting(friend.id, null, value)
                }, Modifier.weight(1f))
                PermissionToggle(R.drawable.lucide_keyboard, "Keyboard", friend.keyboard, Modifier) { acts.friendInput(friend.id, !friend.keyboard, null) }
                PermissionToggle(R.drawable.lucide_mouse, "Mouse", friend.mouse, Modifier) { acts.friendInput(friend.id, null, !friend.mouse) }
                PermissionToggle(R.drawable.lucide_folder, "Files", friend.browse, Modifier) { acts.friendBrowse(friend.id, !friend.browse) }
                friend.mic?.let { mic -> PermissionToggle(R.drawable.lucide_mic, "Microphone", mic, Modifier) { acts.friendMic(friend.id, !mic) } }
            }
        }
    }
}

/** One permission as a glyph toggle, outlined in the accent colour when allowed. The word is for screen readers. */
@Composable
private fun PermissionToggle(@androidx.annotation.DrawableRes icon: Int, label: String, on: Boolean, modifier: Modifier, onClick: () -> Unit) {
    val c = LocalMidnight.current
    Box(modifier.size(width = 44.dp, height = 32.dp).clip(com.pcremote.ui.theme.MidnightShapes.control).background(if (on) c.surfaceHigh else c.surface)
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
