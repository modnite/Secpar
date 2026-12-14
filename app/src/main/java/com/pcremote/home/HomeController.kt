package com.pcremote.home

import android.content.Context
import android.os.Build
import androidx.compose.ui.graphics.ImageBitmap
import com.pcremote.agent.AgentConnection
import com.pcremote.agent.AgentState
import com.pcremote.agent.Msg
import com.pcremote.agent.PairedPc
import com.pcremote.agent.PcStore
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.launch

/**
 * Live data for Home: paired PCs, with agent connections that are
 * open only while Home is visible ([start]/[stop]), so nothing runs in the background.
 */
class HomeController(private val ctx: Context, private val scope: CoroutineScope) {
    val store = PcStore.get(ctx)
    /** Same-network discovery: a paired PC that turns up (or changes address) connects with no taps. */
    private val lan = com.pcremote.discovery.Lan(ctx) { found -> scope.launch { onLan(found) } }
    private val paired = MutableStateFlow<List<PairedPc>>(emptyList())
    private val live = MutableStateFlow<Map<String, AgentState>>(emptyMap())
    private val streaming = MutableStateFlow<Map<String, Boolean>>(emptyMap())
    private val locked = MutableStateFlow<Map<String, Boolean>>(emptyMap())
    private val _thumbs = MutableStateFlow<Map<String, ImageBitmap>>(emptyMap())
    val thumbs: StateFlow<Map<String, ImageBitmap>> = _thumbs
    private val _pings = MutableStateFlow<Map<String, List<Int>>>(emptyMap())
    /** Recent round trips per paired computer, for the ping bars on Computers (as on the desktop). */
    val pings: StateFlow<Map<String, List<Int>>> = _pings
    private val conns = mutableMapOf<String, AgentConnection>()
    private val jobs = mutableListOf<Job>()
    private var active = false
    private var generation = 0L

    val cards: StateFlow<List<PcCardUi>> = combine(paired, live, streaming, locked) { agents, l, s, lk ->
        HomeModel.cards(agents, l, s, lk)
    }.stateIn(scope, SharingStarted.Eagerly, emptyList())

    fun refreshStore() { scope.launch(kotlinx.coroutines.Dispatchers.IO) { paired.value = store.all() } }

    fun connection(id: String): AgentConnection? = conns[id]

    private suspend fun onLan(found: com.pcremote.discovery.LanPc) {
        val pc = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) { store.all() }.firstOrNull { it.id == found.id } ?: return
        val hosts = com.pcremote.discovery.Lan.prefer(found.host, pc.hosts) ?: return
        val updated = pc.copy(hosts = hosts)
        kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) { store.upsert(updated) }
        paired.value = paired.value.map { if (it.id == pc.id) updated else it }
        // reconnect at the new address unless already connected
        if (live.value[pc.id] !is AgentState.Online && jobs.isNotEmpty() && AgentConnection.endedByHost(pc.id) == null) { conns.remove(pc.id)?.close(); open(updated) }
    }

    fun start() {
        if (active) return
        active = true
        val epoch = ++generation
        lan.start()
        // Keystore decryption happens off the main thread
        scope.launch {
            val pcs = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) { store.all() }
            if (!active || generation != epoch) return@launch
            paired.value = pcs
            for (pc in pcs) if (pc.id !in conns) {
                // Disconnected on that computer by its owner: shown as before, but not connected
                // again until the person opens it (owner's report, 2026-12-14).
                val ended = AgentConnection.endedByHost(pc.id)
                if (ended != null) { live.value = live.value + (pc.id to ended); streaming.value = streaming.value + (pc.id to false) }
                else open(pc)
            }
        }
    }

    private fun open(pc: PairedPc) {
        val c = AgentConnection.forPc(pc, scope)
        conns[pc.id] = c
        jobs += scope.launch {
            c.state.collect { st ->
                // Ended on purpose by the host: keep the card as it was, quietly, until it is opened.
                if (st is AgentState.Failed && st.reason == com.pcremote.agent.FailReason.DISCONNECTED) {
                    AgentConnection.endedByHost(pc.id)?.let { live.value = live.value + (pc.id to it) }
                    streaming.value = streaming.value + (pc.id to false)
                    return@collect
                }
                live.value = live.value + (pc.id to st)
                if (st is AgentState.Online && "thumb" in st.caps) c.send(Msg.ThumbSub(true))
                if (st is AgentState.Online && "net" in st.caps) c.send(Msg.NetReq)
                // Keep the computer's network addresses for Wake: pairing may have had none (older Linux hosts).
                if (st is AgentState.Online && st.pc.macs.isNotEmpty()) launch(kotlinx.coroutines.Dispatchers.IO) {
                    store.all().firstOrNull { it.id == pc.id }?.takeIf { it.macs.toSet() != st.pc.macs.toSet() }?.let {
                        store.upsert(it.copy(macs = st.pc.macs)); refreshStore()
                    }
                }
            }
        }
        jobs += scope.launch {
            c.incoming.collect { m ->
                if (m is Msg.Status) streaming.value = streaming.value + (pc.id to m.streaming)
                if (m is Msg.FileOffer) com.pcremote.modes.TransferHub.get(ctx, pc.id).offer(m) // received in the background
                if (m is Msg.Remote) com.pcremote.agent.RelayInfo.b64url(m.ticket)?.let { t ->
                    val relay = com.pcremote.agent.RelayInfo(m.url, pc.id, m.dev, t)
                    val cur = store.all().firstOrNull { it.id == pc.id }
                    val same = cur?.relay?.let { it.url == relay.url && it.dev == relay.dev && it.ticket contentEquals t } == true
                    if (cur != null && !same) store.upsert(cur.copy(relay = relay))
                }
                if (m is Msg.Net) {
                    val pub = m.public?.takeIf { m.anywhere } // only remember it while access from anywhere is on
                    store.all().firstOrNull { it.id == pc.id }?.takeIf { it.publicHost != pub }?.let { store.upsert(it.copy(publicHost = pub)) }
                }
            }
        }
        jobs += scope.launch { c.locked.collect { locked.value = locked.value + (pc.id to it) } }
        // Ping every two seconds while Home shows, as the desktop does for its list.
        jobs += scope.launch { while (true) { kotlinx.coroutines.delay(2_000); c.probe() } }
        jobs += scope.launch { c.rtt.collect { if (it.isNotEmpty()) _pings.value = _pings.value + (pc.id to it) } }
        jobs += scope.launch {
            c.binary.collect { b ->
                Thumbs.decode(b)?.let { _thumbs.value = _thumbs.value + (pc.id to it) }
            }
        }
        scope.launch { c.hello(pc.token, Build.MODEL) }
    }

    fun stop() {
        active = false
        generation++
        lan.stop()
        jobs.forEach { it.cancel() }; jobs.clear()
        conns.values.forEach { it.close() }; conns.clear()
        live.value = emptyMap()
    }

    fun remove(card: PcCardUi) {
        conns.remove(card.id)?.close(); store.remove(card.id); refreshStore()
    }

    fun rename(id: String, name: String) {
        store.all().firstOrNull { it.id == id }?.let { store.upsert(it.copy(name = name)); refreshStore() }
    }

    /**
     * Sends a power action to the computer the account lists as [computerId], using this phone's
     * credential for it. True when sent, false when the computer cannot take power actions, null when
     * it does not answer.
     */
    suspend fun sendPower(computerId: String, m: Msg): Boolean? {
        val pc = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) { store.all() }
            .firstOrNull { it.accountComputer == computerId } ?: return null
        (conns[pc.id]?.state?.value as? AgentState.Online)?.let { st -> return "power" in st.caps && conns[pc.id]?.send(m) == true }
        val c = AgentConnection.forPc(pc, scope)
        try {
            scope.launch { c.hello(pc.token, Build.MODEL) }
            val st = kotlinx.coroutines.withTimeoutOrNull(15_000) {
                c.state.first { it is AgentState.Online || it is AgentState.Failed }
            } as? AgentState.Online ?: return null
            if ("power" !in st.caps) return false
            val sent = c.send(m)
            kotlinx.coroutines.delay(1000) // let the frame leave before closing
            return sent
        } finally { c.close() }
    }

    /**
     * Wakes the card's PC: magic packets on this network, and through Home Assistant (from anywhere)
     * when it is set up. Blocking; null when the PC's MAC is unknown.
     */
    fun wake(card: PcCardUi): Boolean? {
        val pc = paired.value.firstOrNull { it.id == card.id }?.takeIf { it.macs.isNotEmpty() } ?: return null
        val lan = WakeOnLan.send(pc.macs, pc.hosts)
        val remote = RemoteWake.get(ctx)
        return if (remote.method == WakeMethod.LOCAL) lan else remote.wake(pc.macs).isSuccess
    }

}
