package com.pcremote.agent

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first

class AgentPairException(val reason: FailReason) : Exception(reason.name)

/** A successful agent pairing: device token, PC info, and the LAN address that answered. */
data class AgentPaired(val token: String, val pc: PcInfo, val host: String, val relay: RelayInfo? = null)

/** Pairs this device with a computer the account owns. The connection is closed afterwards. */
suspend fun agentPair(scope: CoroutineScope, uri: PairUri, device: String, pin: String, preferLan: Boolean = false): Result<AgentPaired> {
    val factory = WsFactory { host, port, fp, listener ->
        if (host == RELAY_HOST && uri.relayUrl != null) SealedWs.open(fp, listener) { RelayWs.openUrl(uri.relayUrl, it) }
        else OkHttpWs.open(host, port, fp, listener)
    }
    // Links with a relay try it first unless the caller prefers the LAN.
    val relay = listOfNotNull(uri.relayUrl?.let { RELAY_HOST })
    val hosts = if (preferLan) uri.hosts + relay else relay + uri.hosts
    val c = AgentConnection(hosts, uri.port, uri.fingerprint, scope, factory, continueAfterPinMismatch = preferLan)
    try {
        val token = c.pair(uri.otp, device, pin).getOrElse {
            val reason = (c.state.value as? AgentState.Failed)?.reason ?: FailReason.UNREACHABLE
            return Result.failure(AgentPairException(reason))
        }
        val pc = (c.state.value as? AgentState.Online)?.pc ?: PcInfo(uri.name, uri.name)
        if (uri.pcId != null && uri.pcId != pc.id)
            return Result.failure(AgentPairException(FailReason.CERT_MISMATCH))
        val remote = withTimeoutOrNull(2_000) { c.remote.filterNotNull().first() }
        val relay = remote?.let { m -> RelayInfo.b64url(m.ticket)?.takeIf { it.size == 32 }?.let { RelayInfo(m.url, pc.id, m.dev, it) } }
        if (c.connectedHost == RELAY_HOST && relay == null)
            return Result.failure(AgentPairException(FailReason.UNREACHABLE))
        return Result.success(AgentPaired(token, pc, c.connectedHost ?: uri.hosts.firstOrNull().orEmpty(), relay))
    } finally {
        c.close()
    }
}
