package com.pcremote.modes

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.pcremote.agent.AgentConnection
import com.pcremote.agent.Msg
import com.pcremote.ui.components.GhostButton
import com.pcremote.ui.components.PrimaryButton
import com.pcremote.ui.components.glass
import com.pcremote.ui.theme.LocalMidnight
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow

/** Devices on the connected computer's network asking to connect. Any trusted device may answer. */
object NearbyAsks {
    private val _asks = MutableStateFlow<List<Pair<String, String>>>(emptyList())
    /** (request id, device name), oldest first. */
    val asks: StateFlow<List<Pair<String, String>>> = _asks

    /** Takes `nearby.ask` and `nearby.done`; true when [m] was one of them. */
    fun take(m: Msg): Boolean = when (m) {
        is Msg.NearbyAsk -> {
            val device = m.device.filter { !it.isISOControl() }.take(64)
            if (_asks.value.none { it.first == m.id }) _asks.value = _asks.value + (m.id.take(64) to device)
            true
        }
        is Msg.NearbyDone -> { done(m.id); true }
        else -> false
    }

    fun done(id: String) { _asks.value = _asks.value.filter { it.first != id } }

    fun clear() { _asks.value = emptyList() }
}

/** The first waiting request, with Allow and Deny. */
@Composable
fun NearbyAskBanner(conn: AgentConnection?, modifier: Modifier = Modifier) {
    val asks by NearbyAsks.asks.collectAsState()
    val (id, device) = asks.firstOrNull() ?: return
    val c = LocalMidnight.current
    val ctx = androidx.compose.ui.platform.LocalContext.current
    fun answer(allow: Boolean) {
        conn?.sendIfOnline(Msg.NearbyAnswer(id, allow))
        NearbyAsks.done(id)
        com.pcremote.account.AlertService.nearbyDone(ctx, id)
    }
    Row(modifier.widthIn(max = 520.dp).glass(strong = true).padding(start = 16.dp, end = 6.dp, top = 6.dp, bottom = 6.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Text("${device.ifBlank { "A device" }} wants to connect", color = c.text, style = MaterialTheme.typography.bodyMedium,
            maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false))
        PrimaryButton("Allow", { answer(true) }, compact = true)
        GhostButton("Deny", { answer(false) }, compact = true)
    }
}
