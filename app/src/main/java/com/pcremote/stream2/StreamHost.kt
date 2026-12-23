package com.pcremote.stream2

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import com.pcremote.account.AccountRuntime
import com.pcremote.account.OwnedComputer
import com.pcremote.account.OwnedPcAccess
import com.pcremote.agent.PcStore
import com.pcremote.stream.OtherComputer
import com.pcremote.stream.ToolbarState
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withTimeoutOrNull

/** Switching to another of your computers from the stream bar. */
object ComputerSwitch {
    /** How long the account and the computer get to hand over a credential, and the next stream to show a picture. */
    const val CREDENTIAL_WAIT_MS = 30_000L
    const val PICTURE_WAIT_MS = 20_000L

    /** Your other computers that can be opened now, without the one on [route] and the one with [streamedFp]. */
    fun others(computers: List<OwnedComputer>, route: String, streamedFp: String?, ping: (OwnedComputer) -> Int?): List<OtherComputer> =
        computers.filter { it.online && it.linked && it.certificateFp != null &&
            OwnedPcAccess.routeFor(it.id) != route && it.certificateFp != streamedFp }
            .map { OtherComputer(it.id, it.name, ping(it)) }

    fun connecting(name: String) = "Connecting to $name…"
    fun failed(name: String) = "Could not connect to $name"
}

/** What the streams of one [StreamHost] share: the bar's list of computers and a switch on its way. */
class StreamSwitch(
    val others: List<OtherComputer>,
    /** The computer being connected to, while the stream on screen stays. */
    val connecting: String?,
    /** A switch that failed; shown once. */
    val failed: String?,
    val failedShown: () -> Unit,
    val pick: (String) -> Unit,
    /** The bar of the stream before, so the next one looks and sounds the same. */
    val before: ToolbarState?,
)

/**
 * The stream on screen, and during a switch the next one behind it. The next computer connects
 * unseen and muted in a corner; once it has a picture the same stream takes the whole screen and the
 * first one closes. If it fails, the first one was never left.
 */
@Composable
fun StreamHost(pcId: String, pings: Map<String, List<Int>>, onBack: () -> Unit) {
    val ctx = LocalContext.current
    val account = remember { AccountRuntime.get(ctx).controller }
    val state by account.state.collectAsState()
    val leave by rememberUpdatedState(onBack)
    var current by remember { mutableStateOf(pcId) }
    var next by remember { mutableStateOf<String?>(null) }
    var wanted by remember { mutableStateOf<OwnedComputer?>(null) }
    var failed by remember { mutableStateOf<String?>(null) }
    val bars = remember { mutableMapOf<String, ToolbarState>() }
    var before by remember { mutableStateOf<ToolbarState?>(null) }
    fun giveUp() {
        failed = wanted?.name
        wanted = null; next = null
    }
    Immersive()
    com.pcremote.modes.KeepScreenOn()
    com.pcremote.modes.LowLatencyWifi()
    // The list was last read on Computers, maybe a while ago.
    LaunchedEffect(current) { account.refresh() }
    LaunchedEffect(wanted) {
        val computer = wanted ?: return@LaunchedEffect
        account.cancelConnection() // a computer picked just before
        account.connect(computer) { route -> if (wanted?.id == computer.id) next = route }
        // connect() ends without a route when the computer or the account said no.
        withTimeoutOrNull(ComputerSwitch.CREDENTIAL_WAIT_MS) {
            account.state.first { it.connecting != computer.id }
        }
        if (next == null) { account.cancelConnection(); account.dismissError(); giveUp(); return@LaunchedEffect }
        val shown = withTimeoutOrNull(ComputerSwitch.PICTURE_WAIT_MS) { snapshotFlow { next }.first { it == null } }
        if (shown == null) giveUp()
    }
    val fp = remember(current, state.computers) { PcStore.get(ctx).find(current)?.fingerprint }
    val others = ComputerSwitch.others(state.computers, current, fp) { pc ->
        PcStore.get(ctx).all().firstOrNull { it.fingerprint == pc.certificateFp }?.let { pings[it.id]?.lastOrNull() }
    }
    val switch = StreamSwitch(others, wanted?.name, failed, { failed = null }, { id ->
        if (wanted?.id != id) { failed = null; next = null; wanted = state.computers.firstOrNull { it.id == id } }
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
                        current = id; next = null; wanted = null
                        bars.keys.retainAll(setOf(id))
                    }
                }, onBack = { if (id == current) leave() else if (id == next) giveUp() })
            }
        }
    }
}
