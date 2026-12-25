package com.pcremote.home

import android.os.Build
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.pcremote.account.AccountRuntime
import com.pcremote.agent.AgentConnection
import com.pcremote.agent.AgentPairException
import com.pcremote.agent.AgentState
import com.pcremote.agent.FailReason
import com.pcremote.agent.OkHttpWs
import com.pcremote.agent.PairedPc
import com.pcremote.agent.PcInfo
import com.pcremote.agent.PcStore
import com.pcremote.agent.WsFactory
import com.pcremote.discovery.Lan
import com.pcremote.discovery.LanPc
import com.pcremote.ui.components.PrimaryButton
import com.pcremote.ui.components.glass
import com.pcremote.ui.theme.LocalMidnight
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch

/** What to do with a computer found nearby (docs/protocol.md, Nearby). */
sealed interface NearbyPick {
    /** Trusted before: connect with what it gave, at its address now. */
    data class Saved(val pc: PairedPc) : NearbyPick
    /** Not trusted yet: ask it. */
    data class Ask(val lan: LanPc) : NearbyPick
}

object NearbyPicks {
    /** A saved computer counts only while it shows the same certificate. Hosts too old to announce one are left out. */
    fun pick(found: LanPc, saved: List<PairedPc>): NearbyPick? {
        val fp = found.fp ?: return null
        if (found.port == 0) return null
        saved.firstOrNull { it.id == found.id && it.fingerprint == fp }?.let { pc ->
            return NearbyPick.Saved(pc.copy(hosts = listOf(found.host) + pc.hosts.filter { it != found.host }, port = found.port))
        }
        return NearbyPick.Ask(found)
    }

    fun failure(reason: FailReason?): String = when (reason) {
        FailReason.DENIED -> "Not allowed on that computer"
        FailReason.NO_ANSWER -> "No answer from that computer"
        FailReason.CERT_MISMATCH -> "That computer isn't the one it says it is"
        else -> "Couldn't reach that computer"
    }
}

/** Asks [lan] to trust this device and returns what to keep. The connection is closed afterwards. */
suspend fun nearbyPair(scope: CoroutineScope, lan: LanPc, device: String, factory: WsFactory = WsFactory { host, port, fp, listener -> OkHttpWs.open(host, port, fp, listener) }): Result<PairedPc> {
    val fp = lan.fp ?: return Result.failure(AgentPairException(FailReason.CERT_MISMATCH))
    val c = AgentConnection(listOf(lan.host), lan.port, fp, scope, factory)
    try {
        val token = c.nearby(device).getOrElse {
            return Result.failure(AgentPairException((c.state.value as? AgentState.Failed)?.reason ?: FailReason.UNREACHABLE))
        }
        val pc = (c.state.value as? AgentState.Online)?.pc ?: PcInfo(lan.id, lan.name)
        if (pc.id != lan.id) return Result.failure(AgentPairException(FailReason.CERT_MISMATCH))
        return Result.success(PairedPc(pc.id, pc.name, listOf(lan.host), lan.port, fp, token, pc.macs))
    } finally {
        c.close()
    }
}

/** Computers on this network, from the sign-in screen: streaming here needs no account. */
@Composable
fun NearbyPage(onBack: () -> Unit, open: (String) -> Unit) {
    androidx.activity.compose.BackHandler(onBack = onBack)
    val ctx = LocalContext.current
    val scope = rememberCoroutineScope()
    val found = remember { mutableStateListOf<LanPc>() }
    var waiting by remember { mutableStateOf<String?>(null) }
    var error by remember { mutableStateOf("") }
    DisposableEffect(Unit) {
        val lan = Lan(ctx) { pc -> scope.launch { found.removeAll { it.id == pc.id }; found.add(pc) } }
        lan.start()
        onDispose { lan.stop() }
    }
    val store = AccountRuntime.get(ctx).store
    val saved = remember(found.size, waiting) { store.nearby() }
    val rows = found.sortedBy { it.name.lowercase() }.mapNotNull { lan -> NearbyPicks.pick(lan, saved)?.let { lan to it } }
    NearbyList(rows, waiting, error, onBack) { lan, pick ->
        error = ""
        when (pick) {
            is NearbyPick.Saved -> { store.saveNearby(pick.pc); open(PcStore.NEARBY_PREFIX + pick.pc.id) }
            is NearbyPick.Ask -> {
                waiting = lan.id
                scope.launch {
                    nearbyPair(scope, pick.lan, Build.MODEL).onSuccess { pc ->
                        store.saveNearby(pc)
                        open(PcStore.NEARBY_PREFIX + pc.id)
                    }.onFailure { e -> error = NearbyPicks.failure((e as? AgentPairException)?.reason) }
                    waiting = null
                }
            }
        }
    }
}

/** The list itself: each computer with Connect, the one being asked shows Waiting. */
@Composable
fun NearbyList(rows: List<Pair<LanPc, NearbyPick>>, waiting: String?, error: String, onBack: () -> Unit, connect: (LanPc, NearbyPick) -> Unit) {
    val c = LocalMidnight.current
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Text("Computers nearby", color = c.text, style = MaterialTheme.typography.headlineSmall)
        if (rows.isEmpty()) Text("Looking…", color = c.textDim, style = MaterialTheme.typography.bodyMedium)
        rows.forEach { (lan, pick) ->
            Row(Modifier.fillMaxWidth().glass().padding(start = 16.dp, end = 8.dp, top = 8.dp, bottom = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                Text(lan.name.ifBlank { "PC" }, color = c.text, style = MaterialTheme.typography.bodyLarge, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
                PrimaryButton(if (waiting == lan.id) "Waiting…" else "Connect", enabled = waiting == null, compact = true, onClick = { connect(lan, pick) })
            }
        }
        if (error.isNotEmpty()) Text(error, color = c.bad, style = MaterialTheme.typography.bodySmall)
        Spacer(Modifier.heightIn(min = 4.dp))
        Text("Back", color = c.accent, style = MaterialTheme.typography.bodyMedium,
            modifier = Modifier.heightIn(min = 48.dp).wrapContentHeight(Alignment.CenterVertically).clickable(onClick = onBack))
    }
}
