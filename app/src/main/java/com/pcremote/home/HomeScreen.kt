package com.pcremote.home

import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.layout.*
import android.content.res.Configuration
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.input.pointer.pointerHoverIcon
import androidx.compose.ui.input.key.isCtrlPressed
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.pcremote.R
import com.pcremote.account.AccountActions
import com.pcremote.account.AccountUi
import com.pcremote.account.FriendComputer
import com.pcremote.account.FriendsConnect
import com.pcremote.account.GuestChoices
import com.pcremote.account.OwnedComputer
import com.pcremote.agent.AgentConnection
import com.pcremote.modes.rememberUnlocker
import com.pcremote.nav.Mode
import com.pcremote.ui.components.*
import com.pcremote.ui.theme.LocalMidnight
import com.pcremote.ui.theme.MidnightShapes
import kotlinx.coroutines.launch

@androidx.annotation.DrawableRes
fun Mode.iconRes(): Int = when (this) {
    Mode.SCREEN -> R.drawable.lucide_monitor
    Mode.REMOTE -> R.drawable.lucide_touchpad
    Mode.MEDIA -> R.drawable.lucide_music
    Mode.SLIDES -> R.drawable.lucide_presentation
    Mode.PAD -> R.drawable.lucide_gamepad_2
    Mode.FILES -> R.drawable.lucide_folder
}

fun Mode.label(): Int = when (this) {
    Mode.SCREEN -> R.string.pcr_mode_screen
    Mode.REMOTE -> R.string.pcr_mode_remote
    Mode.MEDIA -> R.string.pcr_mode_media
    Mode.SLIDES -> R.string.pcr_mode_slides
    Mode.PAD -> R.string.pcr_mode_pad
    Mode.FILES -> R.string.pcr_mode_files
}

enum class HomeTab(val label: Int, @androidx.annotation.DrawableRes val icon: Int) {
    COMPUTERS(R.string.pcr_tab_computers, R.drawable.lucide_monitor),
    FRIENDS(R.string.pcr_tab_friends, R.drawable.lucide_users),
    SETTINGS(R.string.pcr_tab_settings, R.drawable.lucide_settings),
}

class HomeActions(
    val open: (PcCardUi, Mode) -> Unit,
    val primary: (PcCardUi) -> Unit,
    val refresh: () -> Unit,
    val rename: (PcCardUi, String) -> Unit,
    val remove: (PcCardUi) -> Unit,
    val send: (PcCardUi, com.pcremote.agent.Msg) -> Unit = { _, _ -> },
    val connection: (PcCardUi) -> AgentConnection? = { null },
    val updates: () -> Unit = {},
    /** Opens a computer's stream by its route, such as a computer nearby. */
    val openRoute: (String) -> Unit = {},
)

private val PageMargin = 20.dp

/**
 * Home: logo bar, tab strip, and the page of the selected tab. The Friends and Settings pages come
 * in as slots so this file only knows about computers.
 */
@Composable
fun HomeScreen(
    cards: List<PcCardUi>, thumbs: Map<String, ImageBitmap>, implemented: Set<Mode>, a: HomeActions,
    account: AccountUi = AccountUi(), acts: AccountActions = AccountActions(),
    update: com.pcremote.update.UpdateState = com.pcremote.update.UpdateState(), initialTab: HomeTab = HomeTab.COMPUTERS,
    friends: @Composable () -> Unit = {}, settings: @Composable () -> Unit = {},
    pings: Map<String, List<Int>> = emptyMap(),
    notice: String? = null, dismissNotice: () -> Unit = {},
    noticeIcon: Int = R.drawable.lucide_check,
) {
    val c = LocalMidnight.current
    var tab by rememberSaveable(initialTab) { mutableStateOf(initialTab) }
    // Friends only means something with an account, as on the desktop: signed out, no Friends tab.
    val tabs = if (account.user != null) HomeTab.entries else HomeTab.entries - HomeTab.FRIENDS
    // While the saved login still loads, a tab restored after the system closed the app stays chosen.
    if (account.ready && tab !in tabs) tab = HomeTab.COMPUTERS
    // Back goes to Computers first, then out of the app.
    androidx.activity.compose.BackHandler(tab != HomeTab.COMPUTERS) { tab = HomeTab.COMPUTERS }
    LaunchedEffect(HomeNav.tab) { HomeNav.tab?.let { if (it in tabs) tab = it; HomeNav.tab = null } }
    // Requests waiting for an answer: the Friends tab shows how many.
    val waiting = account.user?.let { u ->
        com.pcremote.account.FriendsModel.waiting(account.requests, u.id).size +
            account.friends.count { com.pcremote.account.FriendsModel.label(it, u.id) == com.pcremote.account.FriendLabel.ACCEPT }
    } ?: 0
    val counts = mapOf(HomeTab.FRIENDS to waiting)
    // DeX, desktop windowing or a tablet on a monitor: the desktop app's layout, tabs in the header.
    val wide = com.pcremote.ui.components.rememberWideWindow()
    // A phone on its side is too short for a bottom tab bar as well: the tabs move into the header,
    // as on DeX, so the chosen computer's Connect stays on screen.
    val conf = androidx.compose.ui.platform.LocalConfiguration.current
    val headerTabs = wide || (conf.screenWidthDp > conf.screenHeightDp && conf.screenHeightDp < 480)
    // An upright phone has the header to spare, so the logo comes back there; on its side, DeX and the desktop it stays in About.
    val headerLogo = !wide && !headerTabs && conf.screenHeightDp > conf.screenWidthDp
    Column(Modifier.fillMaxSize().background(c.bg).safeDrawingPadding()
        .onPreviewKeyEvent { e ->
            // Ctrl+1, 2 and 3 switch tabs from a keyboard, as on the desktop.
            if (e.type != androidx.compose.ui.input.key.KeyEventType.KeyDown || !e.isCtrlPressed) return@onPreviewKeyEvent false
            val to = when (e.key) {
                androidx.compose.ui.input.key.Key.One -> HomeTab.COMPUTERS
                androidx.compose.ui.input.key.Key.Two -> HomeTab.FRIENDS
                androidx.compose.ui.input.key.Key.Three -> HomeTab.SETTINGS
                else -> null
            }?.takeIf { it in tabs } ?: return@onPreviewKeyEvent false
            tab = to; true
        }) {
        Header(update, a.updates, account, { com.pcremote.settings.SettingsNav.section = 1; tab = HomeTab.SETTINGS },
            tabs = if (headerTabs) ({ HeaderTabs(tab, tabs, counts) { tab = it } }) else null, logo = headerLogo)
        BrandLine()
        if (tab != HomeTab.SETTINGS) account.error?.let {
            // Signed out, the banner only says why: there is nothing to retry but the sign-out itself.
            ErrorBar(it, if (account.user != null) acts.retry else if (it == com.pcremote.account.AccountText.SIGN_OUT_FAILED) acts.signOut else null, acts.dismissError)
        }
        // Fades in and out; the text stays while it fades out.
        var lastNotice by remember { mutableStateOf(notice) }
        if (notice != null) lastNotice = notice
        androidx.compose.animation.AnimatedVisibility(notice != null) { lastNotice?.let { NoticeBar(it, noticeIcon, dismissNotice) } }
        Box(Modifier.fillMaxWidth().weight(1f), contentAlignment = Alignment.TopCenter) {
            Box(Modifier.widthIn(max = if (wide) 1280.dp else 760.dp).fillMaxSize()) {
                CompositionLocalProvider(LocalWide provides wide) {
                    when (tab) {
                        HomeTab.COMPUTERS -> {
                            // Account computers reach the same round trips through this phone's pairing of them.
                            val all = remember(pings, cards, account.computers) {
                                pings + account.computers.mapNotNull { pc ->
                                    cards.firstOrNull { it.fingerprint.isNotEmpty() && it.fingerprint == pc.certificateFp }?.let { card -> pings[card.id]?.let { pc.id to it } }
                                }
                            }
                            CompositionLocalProvider(LocalPings provides all) {
                                if (wide) WideComputersPage(cards, thumbs, implemented, a, account, acts)
                                else ComputersPage(cards, thumbs, implemented, a, account, acts)
                            }
                        }
                        HomeTab.FRIENDS -> friends()
                        HomeTab.SETTINGS -> settings()
                    }
                }
            }
        }
        if (!headerTabs) TabBar(tab, tabs, counts) { tab = it }
    }
}

/** Other pages asking Home to show a computer: a friend's count on Friends opens it on Computers. */
object HomeNav {
    var tab by mutableStateOf<HomeTab?>(null)
    var chosen by mutableStateOf<String?>(null)
    fun show(computerId: String) { chosen = computerId; tab = HomeTab.COMPUTERS }
}

/** Selects the computer another page asked for, once its row is there. */
@Composable
private fun TakeChosen(rows: List<ComputerRow>, choose: (ComputerRow) -> Unit) {
    val wanted = HomeNav.chosen
    LaunchedEffect(wanted, rows) {
        if (wanted != null) rows.firstOrNull { it.key.substringAfter(':') == wanted }?.let { choose(it); HomeNav.chosen = null }
    }
}

/** Whether Home has the desktop layout: Friends and Settings read it to lay out their pages. */
val LocalWide = compositionLocalOf { false }

/** The desktop's header tabs: glyph and label in a pill, the chosen one filled mint. */
@Composable
private fun HeaderTabs(selected: HomeTab, tabs: List<HomeTab>, counts: Map<HomeTab, Int>, onSelect: (HomeTab) -> Unit) {
    val c = LocalMidnight.current
    Row(horizontalArrangement = Arrangement.spacedBy(4.dp), verticalAlignment = Alignment.CenterVertically) {
        tabs.forEach { t ->
            val on = t == selected
            Row(Modifier.height(38.dp).focusRing(MidnightShapes.pill).clip(MidnightShapes.pill)
                .background(if (on) c.accent else Color.Transparent)
                .hoverSurface(MidnightShapes.pill, enabled = !on)
                .clickable(role = androidx.compose.ui.semantics.Role.Tab) { onSelect(t) }
                .padding(horizontal = 14.dp), verticalAlignment = Alignment.CenterVertically) {
                Icon(painterResource(t.icon), null, tint = if (on) c.onAccent else c.textDim, modifier = Modifier.size(17.dp))
                Spacer(Modifier.width(8.dp))
                Text(stringResource(t.label), color = if (on) c.onAccent else c.textDim, maxLines = 1,
                    style = if (on) com.pcremote.ui.theme.chosenStyle(14) else MaterialTheme.typography.bodyMedium)
                counts[t]?.takeIf { it > 0 }?.let { n ->
                    Spacer(Modifier.width(6.dp))
                    Text("$n", color = if (on) c.onAccent else c.accent, style = com.pcremote.ui.theme.chosenStyle(13), maxLines = 1)
                }
            }
        }
    }
}

/** Under the header: the logo's mint across, ending in a run of its orange. As on the desktop. */
@Composable
private fun BrandLine() {
    val c = LocalMidnight.current
    Row(Modifier.fillMaxWidth().height(3.dp).background(c.accent)) {
        Spacer(Modifier.weight(1f))
        Box(Modifier.width(70.dp).fillMaxHeight().background(c.accent2))
    }
}

@Composable
private fun Header(update: com.pcremote.update.UpdateState, onUpdates: () -> Unit, account: AccountUi, openAccount: () -> Unit,
    tabs: (@Composable () -> Unit)? = null, logo: Boolean = false) {
    val c = LocalMidnight.current
    Row(Modifier.fillMaxWidth().padding(horizontal = PageMargin, vertical = 8.dp), verticalAlignment = Alignment.CenterVertically) {
        // The version lives in Settings, General, About. Upright phones also carry the logo here.
        if (logo) SecparWordmark(Modifier.width(104.dp).height(25.dp))
        if (tabs != null) tabs()
        Spacer(Modifier.weight(1f))
        UpdatesPill(update, onUpdates)
        Spacer(Modifier.width(4.dp))
        // Signed in, the account is one round initial that opens Settings, General, as on the desktop.
        account.user?.let { user -> AvatarButton(user.handle, "Account", openAccount) }
    }
}

/** The three sections along the bottom, in thumb reach: glyph over label, the chosen one in the accent. */
@Composable
private fun TabBar(selected: HomeTab, tabs: List<HomeTab>, counts: Map<HomeTab, Int>, onSelect: (HomeTab) -> Unit) {
    val c = LocalMidnight.current
    Column(Modifier.fillMaxWidth()) {
        Box(Modifier.fillMaxWidth().height(1.dp).background(c.border))
        Row(Modifier.fillMaxWidth().height(68.dp).background(c.bg)) {
            tabs.forEach { t ->
                val on = t == selected
                val tint = if (on) c.accent else c.textDim
                Column(Modifier.weight(1f).fillMaxHeight().focusRing().hoverSurface()
                    .clickable(role = androidx.compose.ui.semantics.Role.Tab) { onSelect(t) },
                    horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.Center) {
                    // The chosen tab's glyph sits on a dark mint pill.
                    Box(Modifier.width(56.dp).height(30.dp).clip(MidnightShapes.pill).background(if (on) c.accent.copy(alpha = 0.16f) else Color.Transparent),
                        contentAlignment = Alignment.Center) {
                        Icon(painterResource(t.icon), null, tint = tint, modifier = Modifier.size(22.dp))
                    }
                    Spacer(Modifier.height(4.dp))
                    val n = counts[t]?.takeIf { it > 0 }
                    Text(stringResource(t.label) + (n?.let { " $it" } ?: ""), color = tint, style = MaterialTheme.typography.bodySmall,
                        fontSize = cappedSp(12f, 1.3f),
                        fontWeight = if (on || n != null) FontWeight.Bold else FontWeight.Normal, maxLines = 1)
                }
            }
        }
    }
}

/** The error text, Copy error and Dismiss. */
/** A notice under the header, paired with its system notice (crash reports): OK clears both. */
@Composable
private fun NoticeBar(message: String, icon: Int, dismiss: () -> Unit) {
    val c = LocalMidnight.current
    // Clears itself after a while, as OK would (Ché, 2026-12-19).
    LaunchedEffect(message) { kotlinx.coroutines.delay(com.pcremote.account.NOTICE_MS); dismiss() }
    Row(Modifier.fillMaxWidth().padding(horizontal = PageMargin), verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Icon(painterResource(icon), null, tint = c.accent, modifier = Modifier.size(16.dp))
        Text(message, color = c.text, style = MaterialTheme.typography.bodySmall, modifier = Modifier.weight(1f).padding(vertical = 8.dp))
        GhostButton("OK", dismiss, compact = true)
    }
}

/** The account's error as a banner: what failed, Retry, and a close glyph. */
@Composable
private fun ErrorBar(message: String, retry: (() -> Unit)?, dismiss: () -> Unit) {
    val c = LocalMidnight.current
    Row(Modifier.fillMaxWidth().padding(horizontal = PageMargin, vertical = 4.dp).clip(MidnightShapes.control).background(c.surface)
        .padding(start = 12.dp, end = 4.dp), verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(message, color = if (retry != null) c.bad else c.text, style = MaterialTheme.typography.bodySmall, modifier = Modifier.weight(1f).padding(vertical = 8.dp))
        if (retry != null) GhostButton("Retry", retry, compact = true)
        androidx.compose.material3.IconButton(onClick = dismiss, modifier = Modifier.size(44.dp)) {
            Icon(painterResource(R.drawable.lucide_x), stringResource(R.string.pcr_dismiss), tint = c.textDim, modifier = Modifier.size(16.dp))
        }
    }
}

/** Signed out: the sign-in form alone, or the computers on this network from its link. */
@Composable
private fun SignedOut(acts: AccountActions, busy: Boolean, a: HomeActions) {
    var nearby by rememberSaveable { mutableStateOf(false) }
    if (nearby) NearbyPage(onBack = { nearby = false }, open = a.openRoute)
    else com.pcremote.account.SignInForm(acts, busy, nearby = { nearby = true })
}

@Composable
private fun ComputersPage(
    cards: List<PcCardUi>, thumbs: Map<String, ImageBitmap>, implemented: Set<Mode>, a: HomeActions,
    account: AccountUi, acts: AccountActions,
) {
    val c = LocalMidnight.current
    val rows = remember(cards, account.computers, account.friendComputers) { ComputerList.rows(cards, account.computers, account.friendComputers) }
    val landscape=LocalConfiguration.current.orientation == Configuration.ORIENTATION_LANDSCAPE
    // The chosen computer large at the top, with its full card; the others as small tiles under it.
    // Tapping a tile makes it the chosen one, as the list does on the desktop.
    var chosenKey by rememberSaveable { mutableStateOf<String?>(null) }
    var chosenName by rememberSaveable { mutableStateOf<String?>(null) }
    val grid = androidx.compose.foundation.lazy.grid.rememberLazyGridState()
    val scope = rememberCoroutineScope()
    // The chosen card is at the top: go there, or a tap on a tile further down seems to do nothing.
    fun choose(row: ComputerRow) { chosenKey = row.key; chosenName = ComputerList.rowName(row); scope.launch { grid.animateScrollToItem(0) } }
    TakeChosen(rows, ::choose)
    val hero = ComputerList.chosen(rows, chosenKey, chosenName) ?: rows.firstOrNull()
    val others = rows.filter { it.key != hero?.key }
    LazyVerticalGrid(state = grid, columns = GridCells.Fixed(if (landscape) 3 else 2), modifier = Modifier.fillMaxSize(), contentPadding = PaddingValues(start = PageMargin, end = PageMargin, top = 12.dp, bottom = 24.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        if (account.ready && account.user == null) item("sign-in", span = { GridItemSpan(maxLineSpan) }) { SignedOut(acts, account.busy, a) }
        // Computers come from the account: signed out, the sign-in form is the whole page.
        if (rows.isEmpty() && account.user != null && !account.loading) item("empty", span = { GridItemSpan(maxLineSpan) }) { EmptyState() }
        if (hero != null && account.user != null) item(hero.key, span = { GridItemSpan(maxLineSpan) }) {
            CompositionLocalProvider(LocalHero provides true) { FullCard(hero, cards, thumbs, implemented, a, account, acts) }
        }
        if (account.user != null) items(others, key = { it.key }) { row ->
            MiniTile(row, thumbs, account) { choose(row) }
        }
    }
}

/**
 * The desktop's Computers in a wide window: the list at the left (a filter once it is long, Yours and
 * Friends headings when both are there), the chosen computer large at the right. Double-click a row
 * to connect, as on the desktop.
 */
@OptIn(androidx.compose.foundation.ExperimentalFoundationApi::class)
@Composable
private fun WideComputersPage(
    cards: List<PcCardUi>, thumbs: Map<String, ImageBitmap>, implemented: Set<Mode>, a: HomeActions,
    account: AccountUi, acts: AccountActions,
) {
    val c = LocalMidnight.current
    val rows = remember(cards, account.computers, account.friendComputers) { ComputerList.rows(cards, account.computers, account.friendComputers) }
    if (account.user == null) {
        if (!account.ready) return
        // Signed out, the sign-in form alone, centred as on the desktop.
        Box(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(top = 96.dp), contentAlignment = Alignment.TopCenter) {
            Box(Modifier.widthIn(max = 420.dp).fillMaxWidth().padding(horizontal = PageMargin)) { SignedOut(acts, account.busy, a) }
        }
        return
    }
    if (rows.isEmpty()) { if (!account.loading) Box(Modifier.padding(PageMargin)) { EmptyState() }; return }
    var chosenKey by rememberSaveable { mutableStateOf<String?>(null) }
    var chosenName by rememberSaveable { mutableStateOf<String?>(null) }
    fun choose(row: ComputerRow) { chosenKey = row.key; chosenName = ComputerList.rowName(row) }
    TakeChosen(rows, ::choose)
    var filter by rememberSaveable { mutableStateOf("") }
    val hero = ComputerList.chosen(rows, chosenKey, chosenName) ?: rows.firstOrNull { rowStatus(it) != ComputerStatus.OFFLINE } ?: rows.first()
    val long = rows.size >= 5
    val grouped = rows.filter { it !is ComputerRow.Friends } + rows.filterIsInstance<ComputerRow.Friends>().sortedBy { it.computer.ownerHandle.lowercase() }
    val shown = if (long && filter.isNotBlank()) grouped.filter { ComputerList.rowName(it).contains(filter.trim(), ignoreCase = true) } else grouped
    val both = rows.any { it is ComputerRow.Friends }
    // The list and the chosen computer side by side, centred together. The card is as big as the
    // window allows while its Connect stays in view.
    BoxWithConstraints(Modifier.fillMaxSize().padding(start = PageMargin, end = PageMargin, top = 16.dp), contentAlignment = Alignment.TopCenter) {
        val listW = 300.dp
        val gap = 20.dp
        val cardW = ((maxHeight - 270.dp) * (16f / 9f)).coerceIn(360.dp, 960.dp).coerceAtMost(maxWidth - listW - gap)
        Row(Modifier.fillMaxHeight()) {
            androidx.compose.foundation.lazy.LazyColumn(Modifier.width(listW).fillMaxHeight(), contentPadding = PaddingValues(bottom = 24.dp),
                verticalArrangement = Arrangement.spacedBy(2.dp)) {
                if (long) item("filter") {
                    FlatField(filter, { filter = it }, "Find a computer", Modifier.fillMaxWidth().padding(bottom = 6.dp))
                }
                var heading: String? = null
                shown.forEach { row ->
                    val part = if (row is ComputerRow.Friends) "@" + row.computer.ownerHandle.trimStart('@') else "Yours"
                    if (both && heading != part) {
                        heading = part
                        val owner = (row as? ComputerRow.Friends)?.computer?.ownerHandle
                        item("h:$part") {
                            Row(Modifier.padding(start = 12.dp, top = 10.dp, bottom = 4.dp), verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                if (owner != null) com.pcremote.account.Avatar(owner, 16)
                                Text(part.uppercase(), color = c.textDim, style = MaterialTheme.typography.labelSmall, maxLines = 1, overflow = TextOverflow.Ellipsis)
                            }
                        }
                    }
                    item(row.key) { ListRow(row, thumbs, row.key == hero.key, { choose(row) }) { connectRow(row, cards, a, acts) } }
                }
            }
            Spacer(Modifier.width(gap))
            Column(Modifier.width(cardW).fillMaxHeight().verticalScroll(rememberScrollState()).padding(bottom = 24.dp)) {
                // Keyed, so another computer's card never starts with this one's Remove already tapped once.
                CompositionLocalProvider(LocalHero provides true) { key(hero.key) { FullCard(hero, cards, thumbs, implemented, a, account, acts) } }
            }
        }
    }
}

private fun rowStatus(row: ComputerRow) = when (row) {
    is ComputerRow.Saved -> ComputerList.status(row.card)
    is ComputerRow.FromAccount -> ComputerList.status(row.computer)
    is ComputerRow.Friends -> ComputerStatus.ONLINE
}

/** What a double-click on a list row does: the same as the chosen card's Connect. */
private fun connectRow(row: ComputerRow, cards: List<PcCardUi>, a: HomeActions, acts: AccountActions) {
    when (row) {
        is ComputerRow.Saved -> if (row.card.online || row.card.primary == PrimaryAction.WAKE) a.primary(row.card)
        is ComputerRow.FromAccount -> if (row.computer.online && row.computer.linked) acts.connect(row.computer)
        is ComputerRow.Friends -> acts.connectFriend(row.computer, ComputerList.connectPermissions(row.computer), Mode.SCREEN)
    }
}

/** One row of the wide list: a small screen, name, status and ping. The chosen one has a mint edge. */
@OptIn(androidx.compose.foundation.ExperimentalFoundationApi::class)
@Composable
private fun ListRow(row: ComputerRow, thumbs: Map<String, ImageBitmap>, chosen: Boolean, choose: () -> Unit, connect: () -> Unit) {
    val c = LocalMidnight.current
    val (id, name, line, status) = when (row) {
        is ComputerRow.Saved -> Quad(row.card.id, row.card.name, ComputerList.platform(row.card.os.substringBefore(' ')), ComputerList.status(row.card))
        is ComputerRow.FromAccount -> Quad(row.computer.id, row.computer.name, ComputerList.platform(row.computer.platform), ComputerList.status(row.computer))
        is ComputerRow.Friends -> Quad(row.computer.id, row.computer.name, ComputerList.platform(row.computer.platform), ComputerStatus.ONLINE)
    }
    val online = status != ComputerStatus.OFFLINE
    Row(Modifier.fillMaxWidth().height(60.dp).focusRing(MidnightShapes.control).clip(MidnightShapes.control)
        .background(if (chosen) c.surface else Color.Transparent)
        .hoverSurface(MidnightShapes.control, enabled = !chosen)
        .combinedClickable(role = androidx.compose.ui.semantics.Role.Button, onClickLabel = name, onClick = choose, onDoubleClick = connect),
        verticalAlignment = Alignment.CenterVertically) {
        Spacer(Modifier.width(5.dp))
        Box(Modifier.width(3.dp).height(28.dp).clip(MidnightShapes.pill).background(if (chosen) c.accent else Color.Transparent))
        Spacer(Modifier.width(8.dp))
        Box(Modifier.width(64.dp).height(36.dp).clip(RoundedCornerShape(6.dp)).background(c.bg), contentAlignment = Alignment.Center) {
            val thumb = thumbs[id]?.takeIf { online }
            if (thumb != null) Image(thumb, null, Modifier.fillMaxSize(), contentScale = ContentScale.Crop)
            else Icon(painterResource(R.drawable.lucide_monitor), null, tint = if (online) c.textDim else c.border, modifier = Modifier.size(16.dp))
        }
        Spacer(Modifier.width(12.dp))
        Column(Modifier.weight(1f)) {
            Text(name, color = if (online) c.text else c.textDim, style = com.pcremote.ui.theme.displayStyle(14), maxLines = 1, overflow = TextOverflow.Ellipsis)
            Text(subline(status, line), color = c.textDim,
                style = MaterialTheme.typography.bodySmall, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        val ms = LocalPings.current[id]?.lastOrNull()?.takeIf { online }
        if (ms != null) com.pcremote.ui.components.SignalGlyph(ms, Modifier.size(width = 14.dp, height = 11.dp))
        else StatusDot(statusColor(status), 7.dp)
        Spacer(Modifier.width(12.dp))
    }
}

/** Recent round trips per computer id, for the ping bars. */
private val LocalPings = compositionLocalOf<Map<String, List<Int>>> { emptyMap() }

/** On the chosen computer: the ping bars and the latest round trip large in mint, as on the desktop. */
@Composable
private fun HeroPing(id: String) {
    if (!LocalHero.current) return
    val samples = LocalPings.current[id].orEmpty()
    if (samples.isEmpty()) return
    Row(verticalAlignment = Alignment.CenterVertically) {
        com.pcremote.ui.components.PingBars(samples, Modifier.width(96.dp).height(22.dp))
        Spacer(Modifier.width(10.dp))
        Text("${samples.last()} ms", color = LocalMidnight.current.accent, style = com.pcremote.ui.theme.displayStyle(20), maxLines = 1)
    }
}

/** Whether a card is the chosen computer at the top of Computers: it gets the accent ring and a Connect pill. */
private val LocalHero = compositionLocalOf { false }

@Composable
private fun FullCard(row: ComputerRow, cards: List<PcCardUi>, thumbs: Map<String, ImageBitmap>, implemented: Set<Mode>, a: HomeActions,
    account: AccountUi, acts: AccountActions) {
            when (row) {
                is ComputerRow.Saved -> SavedCard(row.card, thumbs[row.card.id], implemented, a, ComputerList.viewers(row.card, account.computers))
                // The account may still call a computer online for 90 s after it went to sleep; Wake
                // comes from this phone's own pairing of it.
                is ComputerRow.FromAccount -> AccountCard(row.computer, thumbs[row.computer.id], account.connecting, acts,
                    cards.firstOrNull { (it.fingerprint.isNotEmpty() && it.fingerprint == row.computer.certificateFp) || it.name.equals(row.computer.name, ignoreCase = true) }
                        ?.takeIf { it.primary == PrimaryAction.WAKE }?.let { card -> { a.primary(card) } })
                is ComputerRow.Friends -> FriendCard(row.computer, thumbs[row.computer.id], account, acts)
            }
}

/** A computer that is not the chosen one: its screen, a dot, its name and one line. Tapping chooses it. */
@Composable
private fun MiniTile(row: ComputerRow, thumbs: Map<String, ImageBitmap>, account: AccountUi, choose: () -> Unit) {
    val c = LocalMidnight.current
    val (id, name, line, status) = when (row) {
        is ComputerRow.Saved -> Quad(row.card.id, row.card.name, ComputerList.platform(row.card.os.substringBefore(' ')), ComputerList.status(row.card))
        is ComputerRow.FromAccount -> Quad(row.computer.id, row.computer.name, ComputerList.platform(row.computer.platform), ComputerList.status(row.computer))
        is ComputerRow.Friends -> Quad(row.computer.id, row.computer.name, FriendsConnect.owner(row.computer.ownerHandle), ComputerStatus.ONLINE)
    }
    val online = status != ComputerStatus.OFFLINE
    val label = name
    Column(Modifier.fillMaxWidth().focusRing(MidnightShapes.card).clip(MidnightShapes.card).background(c.surface)
        .hoverSurface(MidnightShapes.card)
        .clickable(role = androidx.compose.ui.semantics.Role.Button, onClickLabel = label, onClick = choose)) {
        // Inset in the tile's surface like the chosen card's screen. Flush at the top, its page-coloured
        // well read as part of the page and the glyph seemed to float above the card.
        Box(Modifier.padding(start = 6.dp, top = 6.dp, end = 6.dp).fillMaxWidth().aspectRatio(16f / 9f)
            .clip(RoundedCornerShape(8.dp)).background(c.bg), contentAlignment = Alignment.Center) {
            val thumb = thumbs[id]?.takeIf { online }
            if (thumb != null) Image(thumb, null, Modifier.fillMaxSize(), contentScale = ContentScale.Crop)
            else Icon(painterResource(R.drawable.lucide_monitor), null, tint = if (online) c.textDim else c.border, modifier = Modifier.size(24.dp))
        }
        Column(Modifier.padding(horizontal = 10.dp, vertical = 8.dp)) {
            // The name may take two lines; the system or the state goes under it.
            Row(verticalAlignment = Alignment.Top) {
                Text(name, color = if (online) c.text else c.textDim, style = com.pcremote.ui.theme.displayStyle(14), maxLines = 2, overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f))
                val ms = LocalPings.current[id]?.lastOrNull()?.takeIf { online }
                Box(Modifier.padding(start = 6.dp, top = 4.dp)) {
                    if (ms != null) com.pcremote.ui.components.SignalGlyph(ms, Modifier.size(width = 14.dp, height = 11.dp))
                    else StatusDot(statusColor(status), 7.dp)
                }
            }
            Text(subline(status, line), color = c.textDim,
                style = MaterialTheme.typography.bodySmall, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
    }
}

private data class Quad(val id: String, val name: String, val line: String, val status: ComputerStatus)

/** Under a computer's name: its system while it is online, otherwise its state. */
@Composable
private fun subline(status: ComputerStatus, platform: String) =
    if (status == ComputerStatus.ONLINE) platform else statusText(status)

@Composable
private fun EmptyState() {
    val c = LocalMidnight.current
    val ctx = androidx.compose.ui.platform.LocalContext.current
    Column(Modifier.fillMaxWidth().padding(top = 8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(stringResource(R.string.pcr_no_pcs_title), color = c.text, style = com.pcremote.ui.theme.displayStyle(17))
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            Text("Install Secpar on a PC and sign in there", color = c.textDim, style = MaterialTheme.typography.bodyMedium, modifier = Modifier.weight(1f, fill = false))
            GhostButton("Download", { ctx.startActivity(android.content.Intent(android.content.Intent.ACTION_VIEW, android.net.Uri.parse("https://secpar.win/#downloads"))) }, compact = true)
        }
    }
}

@Composable
private fun statusColor(s: ComputerStatus): Color {
    val c = LocalMidnight.current
    return when (s) {
        ComputerStatus.ONLINE -> c.ok
        ComputerStatus.STREAMING -> c.accent
        ComputerStatus.LOCKED, ComputerStatus.CHECKING, ComputerStatus.HOST_UPDATE_REQUIRED -> c.warn
        ComputerStatus.OFFLINE -> c.textDim
    }
}

@Composable
private fun statusText(s: ComputerStatus) = stringResource(when (s) {
    ComputerStatus.ONLINE -> R.string.pcr_status_online
    ComputerStatus.OFFLINE -> R.string.pcr_status_offline
    ComputerStatus.STREAMING -> R.string.pcr_status_streaming
    ComputerStatus.LOCKED -> R.string.pcr_status_locked
    ComputerStatus.CHECKING -> R.string.pcr_checking
    ComputerStatus.HOST_UPDATE_REQUIRED -> R.string.pcr_host_update_required
})

/** Dot, name 14 bold, status 12 muted, platform at the right, then the card's "…" menu on the name line. */
@Composable
private fun CardTitle(name: String, platform: String, status: ComputerStatus, menu: (@Composable (Modifier) -> Unit)? = null) {
    val c = LocalMidnight.current
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.Top) {
        Box(Modifier.padding(top = if (LocalHero.current) 14.dp else 6.dp)) { StatusDot(statusColor(status)) }
        Spacer(Modifier.width(8.dp))
        Column(Modifier.weight(1f)) {
            Text(name, color = c.text, // A small phone takes the hero name a size down so a two-word name stays on one line.
                style = if (LocalHero.current) com.pcremote.ui.theme.displayStyle(
                    if (androidx.compose.ui.platform.LocalConfiguration.current.screenWidthDp < 360) 24 else 30) else MaterialTheme.typography.titleSmall,
                maxLines = 2, overflow = TextOverflow.Ellipsis)
            subline(status, platform).takeIf { it.isNotEmpty() }?.let { Text(it, color = c.textDim, style = MaterialTheme.typography.bodySmall, maxLines = 1) }
        }
        // The 48dp touch target overhangs a 36dp slot centred on the name line, so the row keeps its height.
        if (menu != null) Box(Modifier.width(36.dp).height(20.dp), contentAlignment = Alignment.Center) { menu(Modifier.requiredSize(48.dp)) }
    }
}

@Composable
private fun CardFrame(screen: @Composable () -> Unit, content: @Composable ColumnScope.() -> Unit) {
    val c = LocalMidnight.current
    var selected by remember { mutableStateOf(false) }
    // A TV remote or keyboard on anything in the card: the whole card gets the accent border.
    val hero = LocalHero.current
    val frame = Modifier.fillMaxWidth().onFocusChanged { selected = it.hasFocus }.clip(MidnightShapes.card).background(c.surface)
        .border(2.dp, if (selected || hero) c.accent else Color.Transparent, MidnightShapes.card).padding(12.dp)
    // A phone on its side has no height for a screen above the name and Connect: it goes beside them, at full 16:9.
    val config = LocalConfiguration.current
    val side = hero && config.orientation == Configuration.ORIENTATION_LANDSCAPE && config.screenHeightDp < 600
    if (side) Row(frame, horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
        Box(Modifier.weight(1f)) { CompositionLocalProvider(LocalSideScreen provides true) { screen() } }
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(8.dp), content = content)
    } else Column(frame, verticalArrangement = Arrangement.spacedBy(8.dp)) { screen(); content() }
}

/** True for the screen of a card laid out beside its details: it keeps its full 16:9. */
private val LocalSideScreen = androidx.compose.runtime.staticCompositionLocalOf { false }

@Composable
private fun AccountCard(computer: OwnedComputer, thumb: ImageBitmap?, connecting: String?, acts: AccountActions, wake: (() -> Unit)? = null) {
    val status = ComputerList.status(computer)
    val ready = computer.linked && connecting == null
    val wakeLabel = stringResource(R.string.pcr_wake)
    val powerLabel = stringResource(R.string.pcr_power)
    var power by remember { mutableStateOf(false) }
    // Screenshots open this card's menu, and its Remove at "Tap again", by the computer's name.
    val review = com.pcremote.ui.components.ReviewHint.open
    val menuOpen = remember { mutableStateOf(review == "menu:" + computer.name || review == "remove:" + computer.name) }
    var confirmRemove by remember { mutableStateOf(review == "remove:" + computer.name) }
    // Closing the menu takes back a first tap on Remove.
    LaunchedEffect(menuOpen.value) { if (!menuOpen.value) confirmRemove = false }
    if (power) com.pcremote.modes.PowerSheet(computer.name, { acts.power(computer, it) }) { power = false }
    // Power for your own Windows and Linux computers; the host still checks it is you.
    val canPower = computer.online && computer.linked && connecting == null &&
        computer.platform.lowercase().let { it.startsWith("windows") || it.startsWith("linux") }
    val items = buildList {
        if (canPower) add(MenuItem(R.drawable.lucide_power, powerLabel) { power = true })
        wake?.let { add(MenuItem(R.drawable.lucide_zap, wakeLabel, onClick = it)) }
        // A computer that is gone (uninstalled, wiped, sold) comes off the account. Asks once more first.
        if (!computer.online && connecting == null) add(MenuItem(R.drawable.lucide_trash_2,
            stringResource(if (confirmRemove) R.string.pcr_pw_tap_again else R.string.pcr_remove_computer),
            destructive = true, keepOpen = !confirmRemove) {
            if (confirmRemove) acts.removeComputer(computer) else confirmRemove = true
        })
    }
    CardFrame({ Screen(thumb, ready, stringResource(R.string.pcr_connect) + " " + computer.name) { acts.connect(computer) } }) {
        CardTitle(computer.name, ComputerList.platform(computer.platform), status, menu = items.takeIf { it.isNotEmpty() }?.let { list -> { m: Modifier ->
            AnchoredMenu(stringResource(R.string.pcr_more), list, m, menuOpen)
        } })
        if (computer.online) HeroPing(computer.id)
        // Who is on it now.
        if (computer.online && computer.viewers.isNotEmpty()) Text(computer.viewers.joinToString(", "), color = LocalMidnight.current.textDim,
            style = MaterialTheme.typography.bodySmall, maxLines = 1, overflow = TextOverflow.Ellipsis)
        if (connecting == computer.id) GhostButton(stringResource(R.string.pcr_cancel), acts.cancelConnect)
        else if (LocalHero.current) PrimaryButton(stringResource(R.string.pcr_connect), { acts.connect(computer) }, Modifier.fillMaxWidth().height(52.dp), enabled = ready && computer.online, icon = R.drawable.lucide_play)
    }
}

/** A computer a friend shares. Connect asks with the usual choices. The owner's settings trim what they allow. */
@Composable
private fun FriendCard(computer: FriendComputer, thumb: ImageBitmap?, account: AccountUi, acts: AccountActions) {
    val c = LocalMidnight.current
    val progress = account.guest?.takeIf { it.computerId == computer.id }
    val ready = account.guest == null
    CardFrame({ Screen(thumb, ready && progress == null, stringResource(R.string.pcr_connect) + " " + computer.name) {
            // Everything the owner allows; permissions are chosen in the Friends tab only.
            acts.connectFriend(computer, ComputerList.connectPermissions(computer), Mode.SCREEN)
        } }) {
        CardTitle(computer.name, ComputerList.platform(computer.platform), ComputerStatus.ONLINE)
        HeroPing(computer.id)
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            com.pcremote.account.Avatar(computer.ownerHandle, 16)
            Text(FriendsConnect.owner(computer.ownerHandle), color = c.textDim,
                style = MaterialTheme.typography.bodySmall, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        if (progress == null && LocalHero.current) PrimaryButton(stringResource(R.string.pcr_connect),
            { acts.connectFriend(computer, ComputerList.connectPermissions(computer), Mode.SCREEN) }, Modifier.fillMaxWidth().height(52.dp), enabled = ready, icon = R.drawable.lucide_play)
        if (progress != null) {
            Text(FriendsConnect.phaseText(progress), color = c.textDim, style = MaterialTheme.typography.bodyMedium)
            GhostButton(FriendsConnect.CANCEL, acts.cancelFriendConnect)
        } else if (ComputerList.friendTiles(computer).isNotEmpty()) {
            // What else the owner's settings allow, each a glyph.
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                ComputerList.friendTiles(computer).forEach { tile ->
                    GlyphTile(tile.mode.iconRes(), stringResource(tile.mode.label()), Modifier.weight(1f)) {
                        if (ready) acts.connectFriend(computer, tile.permissions, tile.mode)
                    }
                }
            }
        }
    }
}

@Composable
private fun SavedCard(card: PcCardUi, thumb: ImageBitmap?, implemented: Set<Mode>, a: HomeActions, viewers: List<String> = emptyList()) {
    val conn = a.connection(card)
    val unlock = rememberUnlocker(card.id, { m -> conn?.sendIfOnline(m) == true }, conn?.incoming)
    val modes = card.modes.filter { it in implemented && it != Mode.SCREEN }
    var renaming by remember { mutableStateOf(false) }
    var confirmForget by remember { mutableStateOf(false) }
    val menuOpen = remember { mutableStateOf(false) }
    LaunchedEffect(menuOpen.value) { if (!menuOpen.value) confirmForget = false }
    var power by remember { mutableStateOf(false) }
    if (power) com.pcremote.modes.PowerSheet(card.name, { a.send(card, it) }) { power = false }
    if (renaming) RenameDialog(card.name, { renaming = false }) { a.rename(card, it) }
    val items = buildList {
        if (card.canPower) add(MenuItem(R.drawable.lucide_power, stringResource(R.string.pcr_power)) { power = true })
        if (card.primary != PrimaryAction.OPEN) add(MenuItem(R.drawable.lucide_zap, stringResource(R.string.pcr_wake)) { a.primary(card.copy(primary = PrimaryAction.WAKE)) })
        add(MenuItem(R.drawable.lucide_pencil, stringResource(R.string.pcr_rename)) { renaming = true })
        add(MenuItem(R.drawable.lucide_trash_2, stringResource(if (confirmForget) R.string.pcr_pw_tap_again else R.string.pcr_forget_device),
            destructive = true, keepOpen = !confirmForget) {
            if (confirmForget) a.remove(card) else confirmForget = true
        })
    }
    // The screen is the Connect button; an offline computer that can be woken wakes instead.
    val tapToWake = !card.online && card.primary == PrimaryAction.WAKE
    val screenLabel = stringResource(if (tapToWake) R.string.pcr_wake else R.string.pcr_connect) + " " + card.name
    CardFrame({ Screen(thumb.takeIf { card.online }, card.online || tapToWake, screenLabel) { a.primary(card) } }) {
        CardTitle(card.name, ComputerList.platform(card.os.substringBefore(' ')), ComputerList.status(card)) { m ->
            AnchoredMenu(stringResource(R.string.pcr_more), items, m, menuOpen)
        }
        if (card.online) HeroPing(card.id)
        // Who is on it now, as the account last heard from the computer.
        if (viewers.isNotEmpty()) Text(viewers.joinToString(", "), color = LocalMidnight.current.textDim,
            style = MaterialTheme.typography.bodySmall, maxLines = 1, overflow = TextOverflow.Ellipsis)
        if (LocalHero.current && (card.online || tapToWake)) PrimaryButton(stringResource(if (tapToWake) R.string.pcr_wake else R.string.pcr_connect),
            { a.primary(card) }, Modifier.fillMaxWidth().height(52.dp), icon = if (tapToWake) null else R.drawable.lucide_play)
        if (card.online && (modes.isNotEmpty() || (card.locked && card.canUnlock))) Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            modes.forEach { m -> GlyphTile(m.iconRes(), stringResource(m.label()), Modifier.weight(1f)) { a.open(card, m) } }
            if (card.locked && card.canUnlock) GlyphTile(R.drawable.lucide_fingerprint, stringResource(R.string.pcr_unlock), Modifier.weight(1f), onClick = unlock)
        }
    }
}

/**
 * The computer's screen, 16:9, as on the desktop tiles: its latest picture, or the monitor glyph until
 * one arrives. Tapping it connects.
 */
@Composable
private fun Screen(thumb: ImageBitmap?, enabled: Boolean, label: String, onClick: () -> Unit) {
    val c = LocalMidnight.current
    val haptics = com.pcremote.ui.theme.rememberHaptics()
    // A phone on its side (about 390dp tall): the header and the card's name, ping and Connect take
    // about 300dp, so the screen gives up height instead of pushing Connect off screen.
    val cap = if (LocalSideScreen.current) androidx.compose.ui.unit.Dp.Infinity
        else (androidx.compose.ui.platform.LocalConfiguration.current.screenHeightDp - 300).coerceAtLeast(96).dp
    BoxWithConstraints(Modifier.fillMaxWidth()) {
    Box(Modifier.fillMaxWidth().height(minOf(maxWidth * 9f / 16f, cap)).clip(RoundedCornerShape(12.dp)).background(c.bg)
        .then(if (enabled) Modifier.pointerHoverIcon(androidx.compose.ui.input.pointer.PointerIcon.Hand).clickable(remember { androidx.compose.foundation.interaction.MutableInteractionSource() },
            androidx.compose.material3.ripple(), role = androidx.compose.ui.semantics.Role.Button, onClickLabel = label) { haptics.tick(); onClick() } else Modifier)
        .semantics { contentDescription = label }, contentAlignment = Alignment.Center) {
        if (thumb != null) Image(thumb, null, Modifier.fillMaxSize(), contentScale = ContentScale.Crop)
        else Icon(painterResource(R.drawable.lucide_monitor), null, tint = if (enabled) c.textDim else c.border, modifier = Modifier.size(32.dp))
    }
}
}

/** The computer's screen as a 16:9 preview. Shown only while a thumbnail exists. */
@Composable
private fun Preview(thumb: ImageBitmap, modifier: Modifier) {
    val c = LocalMidnight.current
    Image(thumb, null, modifier.aspectRatio(16f / 9f).clip(MidnightShapes.control)
        .border(1.dp, c.border, MidnightShapes.control), contentScale = ContentScale.Crop)
}

/** A mode chip: its glyph over its name. */
@Composable
private fun GlyphTile(@androidx.annotation.DrawableRes icon: Int, label: String, modifier: Modifier, primary: Boolean = false, onClick: () -> Unit) {
    val c = LocalMidnight.current
    val haptics = com.pcremote.ui.theme.rememberHaptics()
    BoxWithConstraints(modifier) {
    // A 320 dp phone leaves each of five chips under 60 dp: the name gets a smaller size there.
    val small = maxWidth < 64.dp
    // A full pill is nearly a circle at these sizes and the name meets its edge, so chips are squared off a little everywhere.
    val shape = RoundedCornerShape(14.dp)
    Column(Modifier.fillMaxWidth().height(54.dp).clip(shape).background(if (primary) c.accent else c.surfaceHigh)
        .then(if (primary) Modifier else Modifier.border(1.dp, c.controlBorder, shape))
        .hoverSurface(shape)
        .clickable(role = androidx.compose.ui.semantics.Role.Button, onClickLabel = label) { haptics.tick(); onClick() }
        .semantics { contentDescription = label }, horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.Center) {
        Icon(painterResource(icon), null, tint = if (primary) c.onAccent else c.text, modifier = Modifier.size(20.dp))
        Spacer(Modifier.height(3.dp))
        Text(label, color = if (primary) c.onAccent else c.text, maxLines = 1, overflow = TextOverflow.Clip, softWrap = false,
            style = MaterialTheme.typography.labelSmall.let { if (small) it.copy(fontSize = cappedSp(9.5f, 1.05f), letterSpacing = 0.sp) else it.copy(fontSize = cappedSp(11f, 1.05f)) })
    }
    }
}

@Composable
private fun RenameDialog(current: String, onDismiss: () -> Unit, onSave: (String) -> Unit) {
    var name by remember { mutableStateOf(current) }
    val save = { onSave(name.trim().ifEmpty { current }); onDismiss() }
    FlatDialog(stringResource(R.string.pcr_rename), onDismiss, actions = {
        GhostButton(stringResource(R.string.pcr_cancel), onDismiss, compact = true)
        PrimaryButton(stringResource(R.string.pcr_save), save, compact = true)
    }) {
        FlatField(name, { name = it }, current, Modifier.fillMaxWidth(), onGo = save)
    }
}

@OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)
/** The header's Updates pill, as on the desktop: one width in every state, a spinner in place of the
 *  glyph while checking, amber after a failed check, mint with an outline while an update waits. */
@Composable
private fun UpdatesPill(update: com.pcremote.update.UpdateState, onClick: () -> Unit) {
    val c = LocalMidnight.current
    val ready = update.release != null
    val tint = when { ready -> c.accent; update.failed -> c.warn; else -> c.textDim }
    val label = if (ready) "Update" else "Updates"
    Row(Modifier.height(36.dp).clip(MidnightShapes.pill)
        .border(1.dp, if (ready) c.accent else c.border, MidnightShapes.pill)
        .focusRing(MidnightShapes.pill).hoverSurface(MidnightShapes.pill)
        .clickable(role = androidx.compose.ui.semantics.Role.Button, onClickLabel = label, onClick = onClick)
        .padding(start = 11.dp, end = 13.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(7.dp)) {
        Box(Modifier.size(16.dp), contentAlignment = Alignment.Center) {
            if (update.busy) androidx.compose.material3.CircularProgressIndicator(Modifier.size(13.dp), color = c.textDim, strokeWidth = 1.5.dp)
            else Icon(painterResource(R.drawable.lucide_download), null, tint = tint, modifier = Modifier.size(16.dp))
        }
        Text(label, color = tint, style = MaterialTheme.typography.bodySmall, fontWeight = FontWeight.Medium, maxLines = 1)
    }
}

