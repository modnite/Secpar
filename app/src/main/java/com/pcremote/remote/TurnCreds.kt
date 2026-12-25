package com.pcremote.remote

import com.pcremote.agent.RelayInfo
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import java.util.concurrent.TimeUnit

/** A TURN server from the Worker's `/v1/turn` (Cloudflare Realtime ICE servers). `tlsPort` is
 * the same server over TLS, for networks that block UDP. [fallback]: Secpar's own relay behind a
 * community one, which can fill up or stop at any moment. */
data class TurnServer(val host: String, val port: Int, val user: String, val pass: String, val tlsHost: String? = null, val tlsPort: Int = 0, val fallback: TurnServer? = null,
    /** The community relays that answered, with their round trips in ms: one of them can be on a shorter way to the computer. */
    val near: List<Pair<TurnServer, Int>> = emptyList())

object TurnCreds {
    private val http = OkHttpClient.Builder().callTimeout(5, TimeUnit.SECONDS).build()

    /** Credentials last six hours and the service hands out ones up to four hours old. */
    private const val KEEP_MS = 60 * 60_000L
    private val kept = HashMap<String, Pair<Long, TurnServer>>()

    /** The ones kept for this computer, or fresh ones. Blocking; null when the relay isn't configured or unreachable. */
    @Synchronized
    fun fetch(r: RelayInfo, fresh: Boolean = false): TurnServer? {
        val key = "${r.url} ${r.pc} ${r.dev}"
        val now = android.os.SystemClock.elapsedRealtime()
        kept[key]?.takeIf { !fresh && now - it.first < KEEP_MS }?.let { return it.second }
        return ask(r)?.also { kept[key] = now to it }
    }

    private fun ask(r: RelayInfo): TurnServer? = runCatching {
        val url = r.phoneUrl(System.currentTimeMillis() / 1000, "turn").replaceFirst("wss://", "https://").replaceFirst("ws://", "http://")
        http.newCall(Request.Builder().url(url).post(ByteArray(0).toRequestBody()).build()).execute().use { resp ->
            if (!resp.isSuccessful) return null
            parse(resp.body.string())
        }
    }.getOrNull()

    /** The first `turn:` URL over UDP, plus a `turns:` one (port 443 preferred). Accepts
     * `iceServers` as an array or a single object. */
    fun parse(json: String): TurnServer? {
        val ice: JsonElement = Json.parseToJsonElement(json).jsonObject["iceServers"] ?: return null
        val servers = (ice as? JsonArray)?.map { it.jsonObject } ?: listOf(ice as? JsonObject ?: return null)
        for (s in servers) {
            val user = s["username"]?.jsonPrimitive?.content ?: continue
            val pass = s["credential"]?.jsonPrimitive?.content ?: continue
            val urls = when (val u = s["urls"]) { is JsonArray -> u.map { it.jsonPrimitive.content }; null -> emptyList(); else -> listOf(u.jsonPrimitive.content) }
            val tls = urls.filter { it.startsWith("turns:") }.map { it.removePrefix("turns:").substringBefore('?') }
                .map { it.substringBeforeLast(':') to (it.substringAfterLast(':', "5349").toIntOrNull() ?: 5349) }
                .minByOrNull { if (it.second == 443) 0 else 1 }
            for (u in urls) {
                if (!u.startsWith("turn:") || ("transport=" in u && "transport=udp" !in u)) continue
                val hp = u.removePrefix("turn:").substringBefore('?')
                val host = hp.substringBeforeLast(':'); val port = hp.substringAfterLast(':', "3478").toIntOrNull() ?: 3478
                return TurnServer(host, port, user, pass, tls?.first, tls?.second ?: 0)
            }
        }
        return null
    }
}
