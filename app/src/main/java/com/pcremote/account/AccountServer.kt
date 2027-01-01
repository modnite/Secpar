package com.pcremote.account

import java.net.URI

/**
 * Which account server this app talks to: Secpar's own unless the person set up their own
 * (docs/self-hosting.md). Same rules as `secpar_network::server` on the desktop.
 */
object AccountServer {
    const val DEFAULT = "https://accounts.secpar.win"

    /** The server in use. Set once from preferences at start-up and when the person picks another. */
    @Volatile var origin: String = DEFAULT
        private set

    /** Saves the choice; set by [AccountRuntime]. */
    @Volatile var persist: (String?) -> Unit = {}

    /** Where to reach [origin]: for a server inside an app, the port on this phone that leads to it. */
    val base: String get() = HomeServer.base(origin)

    /** The server runs in somebody's app, where people have a username and no email. */
    val home: Boolean get() = HomeServer.nameOf(origin) != null

    /** How people know [origin]: the name of a server inside an app, otherwise its address. */
    fun shown(origin: String): String = HomeServer.nameOf(origin) ?: origin.substringAfter("://")

    /** A self-hosted server is in use. */
    val custom: Boolean get() = origin != DEFAULT

    /** Uses [server] (null: Secpar's) from now on. */
    fun use(server: String?) {
        origin = server?.takeIf { validOrigin(it) } ?: DEFAULT
        persist(server?.takeIf { it != DEFAULT })
    }

    /** At start-up, from what was saved. Never saves. */
    fun restore(saved: String?) {
        origin = saved?.takeIf { validOrigin(it) } ?: DEFAULT
    }

    /** `scheme://host[:port]` of [base], for the transport check. */
    fun authority(): String = URI(base).rawAuthority

    fun scheme(): String = URI(base).scheme

    /** `wss://<server>/v1/events`, `ws://` for a server on the local network. */
    fun eventsUrl(): String = (if (scheme() == "http") "ws://" else "wss://") + authority() + "/v1/events"

    /**
     * What the person typed as a server: trimmed, `https://` added when no scheme was typed. One
     * word is the name of a server inside an app.
     * Blank or Secpar's own means null (the default). Throws [IllegalArgumentException] when it
     * isn't a server address.
     */
    fun normalize(typed: String): String? {
        val t = typed.trim().trimEnd('/')
        if (t.isEmpty()) return null
        t.lowercase(java.util.Locale.ROOT).let { if (HomeServer.nameOk(it)) return HomeServer.origin(it) }
        val full = (if ("://" in t) t else "https://$t").lowercase(java.util.Locale.ROOT)
        if (full == DEFAULT) return null
        require(validOrigin(full)) { "Not a server address." }
        return full
    }

    /** `https://host[:port]` with nothing after it, or `http://` only for an address that can't leave the local network. */
    fun validOrigin(origin: String): Boolean {
        val secure = origin.startsWith("https://")
        val rest = when {
            secure -> origin.removePrefix("https://")
            origin.startsWith("http://") -> origin.removePrefix("http://")
            else -> return false
        }
        if (rest.isEmpty() || rest.length > 253 || rest.any { it in "/?#@ \\" || it.isISOControl() }) return false
        val host: String
        val port: String?
        if (rest.startsWith("[")) {
            val end = rest.indexOf(']')
            if (end < 0) return false
            val after = rest.substring(end + 1)
            if (after.isNotEmpty() && !after.startsWith(":")) return false
            host = rest.substring(0, end + 1)
            port = after.removePrefix(":").takeIf { after.isNotEmpty() }
        } else {
            val colon = rest.indexOf(':')
            host = if (colon < 0) rest else rest.substring(0, colon)
            port = if (colon < 0) null else rest.substring(colon + 1)
        }
        if (port != null && (port.toIntOrNull() ?: 0) !in 1..65535) return false
        if (host.isEmpty() || !host.all { it.isLetterOrDigit() && it.code < 128 || it in ".-[]:" }) return false
        return secure || localHost(host.lowercase(java.util.Locale.ROOT))
    }

    /** Loopback, private ranges and local names: where a self-hosted server may use plain http. */
    fun localHost(host: String): Boolean {
        if (host == "localhost" || host == "[::1]" || listOf(".local", ".lan", ".home.arpa", ".internal").any { host.endsWith(it) }) return true
        val parts = host.split('.')
        if (parts.size != 4) return false
        val o = parts.map { p -> p.toIntOrNull()?.takeIf { it in 0..255 && p == it.toString() } ?: return false }
        return o[0] == 127 || o[0] == 10 || (o[0] == 172 && o[1] in 16..31) || (o[0] == 192 && o[1] == 168) || (o[0] == 100 && o[1] in 64..127)
    }
}

/** True when [origin] answers `/health` like a Secpar account server. Blocking; call off the main thread. */
internal fun serverAnswers(origin: String): Boolean = runCatching {
    val client = okhttp3.OkHttpClient.Builder().followRedirects(false).followSslRedirects(false)
        .connectTimeout(8, java.util.concurrent.TimeUnit.SECONDS).readTimeout(if (origin.startsWith("http://127.")) 20 else 8, java.util.concurrent.TimeUnit.SECONDS).build()
    client.newCall(okhttp3.Request.Builder().url("$origin/health").build()).execute().use { r ->
        r.isSuccessful && kotlinx.serialization.json.Json.parseToJsonElement(r.body.string().take(4096))
            .let { (it as? kotlinx.serialization.json.JsonObject)?.get("service")?.toString() == "\"secpar-accounts\"" }
    }
}.getOrDefault(false)
