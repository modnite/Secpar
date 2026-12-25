package com.pcremote.stream2

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import com.pcremote.account.AccountRuntime
import com.pcremote.account.FriendComputer
import com.pcremote.account.FriendsConnect
import com.pcremote.account.GuestPhase
import com.pcremote.account.OwnedComputer
import com.pcremote.account.OwnedPcAccess
import com.pcremote.agent.PcStore
import com.pcremote.guest.GuestSessions
import com.pcremote.home.ComputerList
import com.pcremote.stream.OtherComputer
import com.pcremote.stream.ToolbarState
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withTimeoutOrNull

/** Switching to another of your computers, or a friend's, from the stream bar. */
object ComputerSwitch {
    /** How long the account and the computer get to hand over a credential, and the next stream to show a picture. */
    const val CREDENTIAL_WAIT_MS = 30_000L
    const val PICTURE_WAIT_MS = 20_000L

    /** Your other computers that can be opened now, without the one on [route] and the one with [streamedFp]. */
    fun others(computers: List<OwnedComputer>, route: String, streamedFp: String?, ping: (OwnedComputer) -> Int?): List<OtherComputer> =
        computers.filter { it.online && it.linked && it.certificateFp != null &&
            OwnedPcAccess.routeFor(it.id) != route && it.certificateFp != streamedFp }
            .map { OtherComputer(it.id, it.name, ping(it)) }

    /** Friends' computers that can be opened now, without the one with [streamed] as its id. */
    fun friends(computers: List<FriendComputer>, streamed: String?): List<OtherComputer> =
        computers.filter { it.id != streamed }.sortedBy { it.ownerHandle.lowercase() }
            .map { OtherComputer(it.id, it.name, null, it.ownerHandle) }

    /** The line under the bar: a friend who is asked first may take a while to answer. */
    fun line(name: String, friend: FriendComputer?, answered: Boolean) =
        if (friend != null && friend.connect != "always" && !answered) FriendsConnect.waiting(friend.ownerHandle) else connecting(name)

    fun connecting(name: String) = "Connecting to $name…"
    fun failed(name: String) = "Could not connect to $name"
}

/** What the streams of one [StreamHost] share: the bar's list of computers and a switch on its way. */
class StreamSwitch(
    val others: List<OtherComputer>,
    /** What the bar says while a computer is being connected to; the stream on screen stays. */
    val connecting: String?,
    /** Why a switch failed; shown once. */
    val failed: String?,
    val failedShown: () -> Unit,
    val pick: (String) -> Unit,
    /** The bar of the stream before, so the next one looks and sounds the same. */
    val before: ToolbarState?,
)

/** The computer picked in the bar: one of yours, or a friend's. */
private class Wanted(val id: String, val name: String, val own: OwnedComputer?, val friend: FriendComputer?)

/**
 * The stream on screen, and during a switch the next one behind it. The next computer connects
 * unseen and muted in a corner; once it has a picture the same stream takes the whole screen and the
 * first one closes. If it fails, the first one was never left.
 */
@Composable
fun StreamHost(pcId: String, pings: Map<String, List<Int>>, onBack: () -> Unit) {
    val ctx = LocalContext.current
    DisposableEffect(Unit) {
        com.pcremote.update.Updater.streamOpened()
        onDispose { com.pcremote.update.Updater.streamClosed() }
    }
    val account = remember { AccountRuntime.get(ctx).controller }
    val state by account.state.collectAsState()
    val leave by rememberUpdatedState(onBack)
    // Saved, so a rebuilt page comes back to the computer switched to.
    var current by rememberSaveable { mutableStateOf(pcId) }
    var next by remember { mutableStateOf<String?>(null) }
    var wanted by remember { mutableStateOf<Wanted?>(null) }
    var failed by remember { mutableStateOf<String?>(null) }
    val bars = remember { mutableMapOf<String, ToolbarState>() }
    var before by remember { mutableStateOf<ToolbarState?>(null) }
    // A device with a single decoder: the stream on screen lends its own to the next one.
    var lending by remember { mutableStateOf(false) }
    fun giveUp(why: String? = null) {
        failed = why ?: wanted?.let { ComputerSwitch.failed(it.name) }
        wanted = null; next = null; lending = false
    }
    Immersive()
    // The failure page lets the screen sleep: a forgotten phone must not stay lit.
    var failure by remember { mutableStateOf(false) }
    com.pcremote.modes.KeepScreenOn(!failure)
    com.pcremote.modes.LowLatencyWifi()
    // The list was last read on Computers, maybe a while ago.
    LaunchedEffect(current) { account.refresh() }
    LaunchedEffect(wanted) {
        val computer = wanted ?: return@LaunchedEffect
        fun ready(route: String) { if (wanted === computer) next = route }
        var why: String? = null
        try {
            if (computer.friend != null) {
                account.cancelFriendConnection() // a computer picked just before
                account.dismissError()
                account.connectFriend(computer.friend, ComputerList.connectPermissions(computer.friend), ::ready)
                // The account ends the wait for an answer itself, and says why.
                why = account.state.first { it.guest?.computerId != computer.id }.error
            } else if (computer.own != null) {
                account.cancelConnection()
                account.connect(computer.own, ::ready)
                // connect() ends without a route when the computer or the account said no.
                withTimeoutOrNull(ComputerSwitch.CREDENTIAL_WAIT_MS) {
                    account.state.first { it.connecting != computer.id }
                }
            }
        } finally {
            // Also when another one was picked or the stream was left: a late answer opens nothing.
            if (next == null) { if (computer.friend != null) account.cancelFriendConnection() else account.cancelConnection() }
        }
        if (next == null) { account.dismissError(); giveUp(why); return@LaunchedEffect }
        val shown = withTimeoutOrNull(ComputerSwitch.PICTURE_WAIT_MS) { snapshotFlow { next }.first { it == null } }
        if (shown == null) giveUp()
    }
    val fp = remember(current, state.computers) { PcStore.get(ctx).find(current)?.fingerprint }
    val others = ComputerSwitch.others(state.computers, current, fp) { pc ->
        PcStore.get(ctx).all().firstOrNull { it.fingerprint == pc.certificateFp }?.let { pings[it.id]?.lastOrNull() }
    }
    val streamed = remember(current) { GuestSessions.find(current)?.computerId }
    val all = (others + ComputerSwitch.friends(state.friendComputers, streamed)).map { if (it.id == wanted?.id) it.copy(connecting = true) else it }
    val line = wanted?.let { ComputerSwitch.line(it.name, it.friend, answered = next != null || state.guest?.phase == GuestPhase.OPENING) }
    val switch = StreamSwitch(all, line, failed, { failed = null }, { id ->
        val again = wanted?.id == id
        failed = null; next = null; lending = false
        wanted = if (again) null else state.computers.firstOrNull { it.id == id }?.let { Wanted(id, it.name, it, null) }
            ?: state.friendComputers.firstOrNull { it.id == id }?.let { Wanted(id, it.name, null, it) }
    }, before)
    Box(Modifier.fillMaxSize()) {
        for (id in listOfNotNull(current, next)) key(id) {
            val front = id == current
            // Its surface must be on screen to decode into: a few pixels in the corner.
            Box(if (front) Modifier.fillMaxSize() else Modifier.align(Alignment.BottomEnd).size(4.dp)) {
                StreamScreen(id, front, switch, onBar = { bars[id] = it }, onPicture = {
                    if (id == next) {
                        android.util.Log.i("PcrSwitch", "switched")
                        before = bars[current]
                        current = id; next = null; wanted = null; lending = false
                        bars.keys.retainAll(setOf(id))
                    }
                }, onBack = { if (id == current) leave() else if (id == next) giveUp() },
                    onFailure = { if (id == current) failure = it }, lend = front && lending,
                    borrow = { if (id == next && !lending) { lending = true; true } else false })
            }
        }
    }
}
