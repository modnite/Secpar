package com.pcremote.account

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString
import okio.ByteString.Companion.toByteString
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.ServerSocket
import java.net.Socket
import java.security.MessageDigest
import java.security.cert.CertificateException
import java.security.cert.X509Certificate
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLSocket
import javax.net.ssl.X509TrustManager
import kotlin.concurrent.thread

/**
 * Reaching an account server that runs inside somebody's desktop app. It has a name instead of an
 * address: this app talks to a port on the phone ([base]), and each connection there goes on,
 * inside TLS that ends at that server, to where it was last time or through Secpar's meeting
 * point. Same as crates/secpar-home on the desktop; docs/account-server.md.
 */
object HomeServer {
    private const val SUFFIX = ".home.secpar.win"
    private val NAME = Regex("[a-z0-9](?:[a-z0-9-]{1,28})[a-z0-9]")
    private val RESERVED = setOf("secpar", "admin", "account", "accounts", "support", "help", "official", "relay", "www", "api", "localhost")

    /** How long known addresses have before the meeting point is asked too. */
    private const val HEAD_START_MS = 1_000L
    private const val WAY_TIMEOUT_MS = 4_000
    private const val TIMEOUT_MS = 15_000L
    private const val FAR_MS = 600_000L
    private const val ASK_MS = 600_000L
    private const val MOST_WAYS = 12
    private const val CHUNK = 32 shl 10

    /** The meeting point; another one in tests. */
    @Volatile internal var meeting = "wss://relay.secpar.win"

    /** Saves what is known about servers; set by [AccountRuntime]. */
    @Volatile var persist: (String) -> Unit = {}

    /** The SHA-256 of a server's certificate, and where it was reachable. */
    @Serializable
    internal data class Known(val certificate: String, val ways: List<String> = emptyList())

    private val json = Json { ignoreUnknownKeys = true }
    private val known = ConcurrentHashMap<String, Known>()
    private val ports = ConcurrentHashMap<String, Int>()
    private val far = ConcurrentHashMap<String, Long>()
    private val asked = ConcurrentHashMap<String, Long>()

    fun nameOk(name: String) = NAME.matches(name) && "--" !in name && name !in RESERVED
    fun origin(name: String) = "https://$name$SUFFIX"
    /** The name of the server inside an app that [origin] stands for. */
    fun nameOf(origin: String): String? =
        origin.takeIf { it.startsWith("https://") && it.endsWith(SUFFIX) }?.removePrefix("https://")?.removeSuffix(SUFFIX)?.takeIf(::nameOk)

    /** At start-up, from what was saved. */
    fun restore(saved: String?) {
        val all = runCatching { json.decodeFromString<Map<String, Known>>(saved ?: return) }.getOrNull() ?: return
        for ((name, one) in all) if (nameOk(name)) known.putIfAbsent(name, one)
    }

    internal fun known(name: String): Known? = known[name]
    internal fun know(name: String, now: Known) {
        if (known.put(name, now) == now) return
        far.remove(name)
        save()
    }
    /** The person typed this name again: whoever has it now is the one they mean. */
    fun forget(origin: String) {
        val name = nameOf(origin) ?: return
        far.remove(name); asked.remove(name)
        if (known.remove(name) != null) save()
    }
    private fun save() = persist(json.encodeToString(known.toMap()))

    /** Where to send requests meant for [origin]: itself, or the port on this phone that leads there. */
    fun base(origin: String): String {
        val name = nameOf(origin) ?: return origin
        ports[name]?.let { return "http://127.0.0.1:$it" }
        synchronized(ports) {
            val port = ports[name] ?: open(name).also { ports[name] = it }
            return "http://127.0.0.1:$port"
        }
    }

    private fun open(name: String): Int {
        val server = ServerSocket(0, 50, InetAddress.getByAddress(byteArrayOf(127, 0, 0, 1)))
        thread(name = "home-$name", isDaemon = true) {
            while (true) {
                val app = try { server.accept() } catch (_: IOException) { Thread.sleep(50); continue }
                thread(name = "home-$name-one", isDaemon = true) {
                    try {
                        app.tcpNoDelay = true
                        val there = dial(name)
                        askWays(name)
                        join(app, there.socket)
                    } catch (_: Exception) { runCatching { app.close() } }
                }
            }
        }
        return server.localPort
    }

    /** Passes bytes both ways until either side is done. */
    private fun join(a: Socket, b: Socket) {
        val back = thread(isDaemon = true) { copy(b, a) }
        copy(a, b)
        back.join()
    }
    private fun copy(from: Socket, to: Socket) {
        try { pass(from.getInputStream(), to.getOutputStream()) } catch (_: IOException) {} finally { runCatching { from.close() }; runCatching { to.close() } }
    }
    private fun pass(from: InputStream, to: OutputStream) {
        val buffer = ByteArray(CHUNK)
        while (true) {
            val n = from.read(buffer)
            if (n < 0) return
            to.write(buffer, 0, n); to.flush()
        }
    }

    /** [direct]: straight to the server, not through the meeting point. */
    internal class Dialled(val socket: SSLSocket, val direct: Boolean)

    /** A connection to the server with this name, proven to be it. Blocks. */
    internal fun dial(name: String): Dialled {
        val now = known[name]
        // An address proves nothing by itself, so one counts only for a server that is known.
        val ways = now?.ways.orEmpty().mapNotNull(::address).take(MOST_WAYS)
        val done = LinkedBlockingQueue<Result<Dialled>>()
        var over = false
        val lock = Any()
        fun attempt(what: () -> Dialled) = thread(name = "home-dial", isDaemon = true) {
            val r = runCatching(what)
            // Too late to be used: nobody else would close it.
            synchronized(lock) { if (over) r.getOrNull()?.socket?.close() else done.add(r) }
        }
        var open = 0
        for (at in ways) {
            open++
            attempt {
                val tcp = Socket()
                try {
                    tcp.tcpNoDelay = true
                    tcp.connect(at, WAY_TIMEOUT_MS)
                    tcp.soTimeout = WAY_TIMEOUT_MS
                    Dialled(secure(tcp, name, now).also { it.soTimeout = 0 }, true)
                } catch (e: Exception) { runCatching { tcp.close() }; throw e }
            }
        }
        val started = System.nanoTime()
        fun spent() = (System.nanoTime() - started) / 1_000_000
        var wait = if (open == 0 || far[name]?.let { System.nanoTime() / 1_000_000 - it < FAR_MS } == true) 0 else HEAD_START_MS
        var through = false
        var last: Throwable = IOException("no answer")
        try {
            while (true) {
                if (!through && (open == 0 || spent() >= wait)) {
                    through = true; open++
                    attempt {
                        val tcp = through(name)
                        tcp.soTimeout = TIMEOUT_MS.toInt()
                        try { Dialled(secure(tcp, name, now).also { it.soTimeout = 0 }, false) } catch (e: Exception) { runCatching { tcp.close() }; throw e }
                    }
                }
                if (open == 0 || spent() >= TIMEOUT_MS) throw IOException(last)
                val until = if (through) TIMEOUT_MS else wait
                val r = done.poll((until - spent()).coerceAtLeast(1), TimeUnit.MILLISECONDS) ?: continue
                open--
                r.onFailure { last = it; wait = if (open == 0) 0 else wait }
                val there = r.getOrNull() ?: continue
                if (there.direct) far.remove(name) else if (ways.isNotEmpty()) far[name] = System.nanoTime() / 1_000_000
                if (now == null) met(name, there.socket)
                return there
            }
        } finally {
            synchronized(lock) { over = true; while (true) (done.poll() ?: break).getOrNull()?.socket?.close() }
        }
    }

    /** `1.2.3.4:5` or `[::1]:5`, never a name to look up. */
    private fun address(way: String): InetSocketAddress? {
        val port = way.substringAfterLast(':').toIntOrNull()?.takeIf { it in 1..65535 } ?: return null
        val host = way.substringBeforeLast(':').removeSurrounding("[", "]")
        if (host.isEmpty() || host.any { !(it in '0'..'9' || it in 'a'..'f' || it in 'A'..'F' || it == '.' || it == ':') } || (':' !in host && host.count { it == '.' } != 3)) return null
        return runCatching { InetSocketAddress(InetAddress.getByName(host), port) }.getOrNull()
    }

    private fun sha256(bytes: ByteArray) = MessageDigest.getInstance("SHA-256").digest(bytes).joinToString("") { "%02x".format(it) }

    private fun secure(over: Socket, name: String, known: Known?): SSLSocket {
        @Suppress("CustomX509TrustManager") // One certificate only, by its SHA-256: stricter than a public one.
        val pinned = object : X509TrustManager {
            override fun checkClientTrusted(chain: Array<out X509Certificate>?, type: String?) = throw CertificateException()
            override fun checkServerTrusted(chain: Array<out X509Certificate>, type: String?) {
                if (known != null && sha256(chain[0].encoded) != known.certificate) throw CertificateException("Another server")
            }
            override fun getAcceptedIssuers() = emptyArray<X509Certificate>()
        }
        val tls = SSLContext.getInstance("TLS").apply { init(null, arrayOf(pinned), null) }
        val socket = tls.socketFactory.createSocket(over, "$name$SUFFIX", 443, true) as SSLSocket
        socket.startHandshake()
        return socket
    }
    private fun met(name: String, socket: SSLSocket) {
        val certificate = sha256(socket.session.peerCertificates[0].encoded)
        if (known.putIfAbsent(name, Known(certificate)) == null) save()
    }

    private val client by lazy {
        OkHttpClient.Builder().connectTimeout(8, TimeUnit.SECONDS).readTimeout(0, TimeUnit.MILLISECONDS).build()
    }

    /** A socket whose other end is the meeting point's connection to the server. */
    private fun through(name: String): Socket {
        val near: Socket
        val end: Socket
        ServerSocket(0, 1, InetAddress.getByAddress(byteArrayOf(127, 0, 0, 1))).use { s ->
            near = Socket(s.inetAddress, s.localPort)
            end = s.accept()
            if (end.port != near.localPort) { near.close(); end.close(); throw IOException("not us") }
        }
        near.tcpNoDelay = true; end.tcpNoDelay = true
        val opened = LinkedBlockingQueue<Boolean>()
        // Written from a thread of its own: a slow reader here must not stop OkHttp's.
        val arrived = LinkedBlockingQueue<ByteString>()
        fun close() { opened.offer(false); arrived.add(ByteString.EMPTY); runCatching { end.close() } }
        val ws = client.newWebSocket(Request.Builder().url("$meeting/v1/join?name=$name").build(), object : WebSocketListener() {
            override fun onOpen(webSocket: WebSocket, response: Response) { opened.offer(true) }
            override fun onMessage(webSocket: WebSocket, bytes: ByteString) { if (bytes.size > 0) arrived.add(bytes) }
            override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { webSocket.close(1000, null); finish() }
            override fun onClosed(webSocket: WebSocket, code: Int, reason: String) = finish()
            override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) = finish()
            private fun finish() { opened.offer(false); arrived.add(ByteString.EMPTY) }
        })
        if (opened.poll(TIMEOUT_MS, TimeUnit.MILLISECONDS) != true) { ws.cancel(); close(); near.close(); throw IOException("The meeting point didn't answer") }
        thread(name = "home-in", isDaemon = true) {
            try {
                val out = end.getOutputStream()
                while (true) { val b = arrived.take(); if (b.size == 0) break; b.write(out); out.flush() }
            } catch (_: IOException) {} finally { runCatching { end.close() } }
        }
        thread(name = "home-out", isDaemon = true) {
            try {
                end.soTimeout = 25_000
                val input = end.getInputStream()
                val buffer = ByteArray(CHUNK)
                while (true) {
                    val n = try { input.read(buffer) } catch (_: java.net.SocketTimeoutException) {
                        // Quiet connections are closed on the way there. The meeting point answers this itself.
                        if (!ws.send("ping")) break
                        continue
                    }
                    if (n < 0) break
                    // OkHttp gives up at 16 MB waiting, and a photo is far less.
                    if (n > 0 && !ws.send(buffer.toByteString(0, n))) break
                }
            } catch (_: IOException) {} finally { ws.close(1000, null); close() }
        }
        return near
    }

    /** Asks a server where it is, every now and then, for the next time. */
    private fun askWays(name: String) {
        val now = System.nanoTime() / 1_000_000
        synchronized(asked) {
            if (asked[name]?.let { now - it < ASK_MS } == true) return
            asked[name] = now
        }
        thread(name = "home-ways", isDaemon = true) {
            runCatching {
                dial(name).socket.use { s ->
                    s.soTimeout = TIMEOUT_MS.toInt()
                    s.outputStream.write("GET /.secpar/ways HTTP/1.1\r\nhost: home\r\nconnection: close\r\n\r\n".toByteArray())
                    s.outputStream.flush()
                    val said = java.io.ByteArrayOutputStream()
                    val buffer = ByteArray(1024)
                    while (said.size() < 8192) { val n = try { s.inputStream.read(buffer) } catch (_: IOException) { -1 }; if (n < 0) break; said.write(buffer, 0, n) }
                    val ways = json.decodeFromString<List<String>>(said.toString("UTF-8").substringAfter("\r\n\r\n"))
                    val good = ways.filter { address(it) != null }.take(MOST_WAYS)
                    known[name]?.let { know(name, it.copy(ways = good)) }
                }
            }
        }
    }

    /** As on a fresh start, for tests. */
    internal fun reset() { known.clear(); far.clear(); asked.clear() }
}
