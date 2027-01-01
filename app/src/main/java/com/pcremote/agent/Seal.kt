package com.pcremote.agent

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put
import java.io.ByteArrayOutputStream
import java.nio.ByteBuffer
import java.security.SecureRandom
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLEngine
import javax.net.ssl.SSLEngineResult.HandshakeStatus
import javax.net.ssl.SSLEngineResult.Status

/**
 * A connection sealed to the computer with [fingerprint], over one that somebody else passes along
 * (docs/remote-protocol.md, "Sealed connections"): TLS to the computer's own certificate, and the
 * agent's WebSocket frames inside it. Whoever is in between reads nothing. [oldHost] runs instead of a failure
 * when the computer doesn't know sealed connections.
 */
class SealedWs(
    fingerprint: String,
    private val listener: WsListener,
    private val oldHost: () -> Unit,
    openOuter: (WsListener) -> Ws,
) : Ws {
    private val engine: SSLEngine = SSLContext.getInstance("TLS")
        .apply { init(null, arrayOf(PinnedTrust.trustManager(fingerprint)), null) }
        .createSSLEngine("host", 443).apply { useClientMode = true; beginHandshake() }
    private val lock = Any()
    private var netIn = ByteArray(0)
    private val frames = Frames()
    private var asked = false
    private var answered = false
    private var open = false
    @Volatile private var over = false
    private val outer: Ws

    init {
        // Callbacks may come before the constructor returns; they wait for the socket below.
        val ready = java.util.concurrent.CountDownLatch(1)
        var socket: Ws? = null
        fun out(): Ws { ready.await(); return socket!! }
        socket = openOuter(object : WsListener {
            override fun onOpen() = step { synchronized(lock) { pump(::out) } }

            override fun onText(s: String) = step {
                if (answered) return@step
                val seal = runCatching {
                    Json.parseToJsonElement(s).jsonObject.takeIf { it["t"]?.jsonPrimitive?.contentOrNull == "welcome" }
                        ?.get("seal")?.jsonPrimitive?.contentOrNull?.let(RelayInfo::b64url)
                }.getOrNull()
                if (seal == null) {
                    over = true
                    out().close()
                    oldHost()
                } else {
                    answered = true
                    take(seal, ::out)
                }
            }

            override fun onBinary(b: ByteArray) = step { if (answered) take(b, ::out) }
            override fun onFailure(t: Throwable, certMismatch: Boolean) { if (!over) { over = true; listener.onFailure(t, false) } }
            override fun onClosed() { if (!over) { over = true; listener.onClosed() } }

            private fun step(work: () -> Unit) {
                if (over) return
                try { work() } catch (e: Exception) {
                    if (over) return
                    over = true
                    out().close()
                    listener.onFailure(e, PinnedTrust.isPinMismatch(e))
                }
            }
        })
        outer = socket
        ready.countDown()
    }

    /** What arrived from the computer: more of the handshake, or messages. */
    private fun take(bytes: ByteArray, out: () -> Ws) {
        val said = ArrayList<Frames.Said>()
        var opened = false
        synchronized(lock) {
            netIn += bytes
            pump(out)
            var app = ByteBuffer.allocate(engine.session.applicationBufferSize)
            val plain = ByteArrayOutputStream()
            val from = ByteBuffer.wrap(netIn)
            while (from.hasRemaining()) {
                app.clear()
                val r = engine.unwrap(from, app)
                when (r.status) {
                    Status.BUFFER_OVERFLOW -> { app = ByteBuffer.allocate(app.capacity() * 2); continue }
                    Status.BUFFER_UNDERFLOW -> break
                    Status.CLOSED -> { said += Frames.Said.Over; break }
                    else -> {}
                }
                plain.write(app.array(), 0, app.position())
                if (r.handshakeStatus != HandshakeStatus.NOT_HANDSHAKING) pump(out)
                if (r.bytesConsumed() == 0 && r.bytesProduced() == 0 && engine.handshakeStatus == HandshakeStatus.NEED_UNWRAP) break
            }
            netIn = netIn.copyOfRange(from.position(), netIn.size)
            if (!open && done()) { open = true; opened = true }
            frames.take(plain.toByteArray(), said)
        }
        // Outside the lock: a listener may answer from another thread.
        if (opened) listener.onOpen()
        for (s in said) when (s) {
            is Frames.Said.Text -> listener.onText(s.text)
            is Frames.Said.Binary -> listener.onBinary(s.bytes)
            is Frames.Said.Ping -> write(Frames.pack(0xA, s.bytes), out)
            Frames.Said.Over -> if (!over) { over = true; out().close(); listener.onClosed() }
        }
    }

    private fun done() = engine.handshakeStatus == HandshakeStatus.NOT_HANDSHAKING && engine.session.cipherSuite != "SSL_NULL_WITH_NULL_NULL"

    /** Does what the handshake waits for on this side. */
    private fun pump(out: () -> Ws) {
        val made = ByteArrayOutputStream()
        while (true) {
            when (engine.handshakeStatus) {
                HandshakeStatus.NEED_TASK -> while (true) (engine.delegatedTask ?: break).run()
                HandshakeStatus.NEED_WRAP -> wrap(ByteBuffer.allocate(0), made)
                else -> break
            }
        }
        if (made.size() > 0) post(made.toByteArray(), out)
    }

    private fun wrap(from: ByteBuffer, to: ByteArrayOutputStream): Boolean {
        val net = ByteBuffer.allocate(engine.session.packetBufferSize)
        val r = engine.wrap(from, net)
        to.write(net.array(), 0, net.position())
        return r.status == Status.OK
    }

    private fun post(bytes: ByteArray, out: () -> Ws): Boolean {
        if (!asked) {
            asked = true
            return out().send(buildJsonObject { put("t", "guest"); put("grant", ""); put("seal", RelayInfo.b64url(bytes)) }.toString())
        }
        for (at in bytes.indices step CHUNK) if (!out().send(bytes.copyOfRange(at, minOf(at + CHUNK, bytes.size)))) return false
        return true
    }

    private fun write(frame: ByteArray, out: () -> Ws = { outer }): Boolean = synchronized(lock) {
        if (!open || over) return false
        val from = ByteBuffer.wrap(frame)
        val made = ByteArrayOutputStream(frame.size + 256)
        while (from.hasRemaining()) if (!wrap(from, made)) return false
        post(made.toByteArray(), out)
    }

    override fun send(text: String) = write(Frames.pack(1, text.toByteArray()))
    override fun send(bytes: ByteArray) = write(Frames.pack(2, bytes))
    override fun queueSize() = outer.queueSize()
    override fun close() {
        write(Frames.pack(8, byteArrayOf(0x03, 0xE8.toByte())))
        outer.close()
    }

    companion object {
        /** The most in one message: what the meeting point passes along. */
        private const val CHUNK = 64 * 1024

        /**
         * Opens a connection somebody passes along, sealed to [fingerprint] unless the host is too
         * old for it. One that was sealed once never opens any other way.
         */
        fun open(fingerprint: String, listener: WsListener, openOuter: (WsListener) -> Ws): Ws {
            val known = Met.get(fingerprint).sealed
            if (fingerprint.isBlank() || known == false) return openOuter(listener)
            val now = java.util.concurrent.atomic.AtomicReference<Ws>()
            now.set(SealedWs(fingerprint, listener, oldHost = {
                if (known == null) now.set(openOuter(listener)) else listener.onFailure(java.io.IOException("no sealed connection"), false)
            }, openOuter))
            return object : Ws {
                override fun send(text: String) = now.get().send(text)
                override fun send(bytes: ByteArray) = now.get().send(bytes)
                override fun close() = now.get().close()
                override fun queueSize() = now.get().queueSize()
            }
        }
    }
}

/** WebSocket frames (RFC 6455) without the HTTP part, from the connecting side. */
internal class Frames {
    sealed interface Said {
        class Text(val text: String) : Said
        class Binary(val bytes: ByteArray) : Said
        class Ping(val bytes: ByteArray) : Said
        data object Over : Said
    }

    private var pending = ByteArray(0)
    private var parts: ByteArrayOutputStream? = null
    private var kind = 0

    fun take(bytes: ByteArray, said: MutableList<Said>) {
        if (bytes.isEmpty()) return
        val b = if (pending.isEmpty()) bytes else pending + bytes
        var at = 0
        while (b.size - at >= 2) {
            val op = b[at].toInt() and 0x0F
            val last = b[at].toInt() and 0x80 != 0
            val masked = b[at + 1].toInt() and 0x80 != 0
            val short = b[at + 1].toInt() and 0x7F
            val extra = when (short) { 126 -> 2; 127 -> 8; else -> 0 }
            val head = 2 + extra + if (masked) 4 else 0
            if (b.size - at < head) break
            var size = if (extra == 0) short.toLong() else 0L
            for (i in 0 until extra) size = (size shl 8) or (b[at + 2 + i].toLong() and 0xFF)
            if (size !in 0..MAX) { said += Said.Over; return }
            if (b.size - at < head + size) break
            val body = b.copyOfRange(at + head, at + head + size.toInt())
            if (masked) for (i in body.indices) body[i] = (body[i].toInt() xor b[at + head - 4 + i % 4].toInt()).toByte()
            at += head + size.toInt()
            when (op) {
                0, 1, 2 -> {
                    if (op != 0) { kind = op; parts = null }
                    if (last && parts == null) said += whole(body) else {
                        val all = parts ?: ByteArrayOutputStream().also { parts = it }
                        all.write(body)
                        if (all.size() > MAX) { said += Said.Over; return }
                        if (last) { said += whole(all.toByteArray()); parts = null }
                    }
                }
                8 -> { said += Said.Over; return }
                9 -> said += Said.Ping(body)
            }
        }
        pending = b.copyOfRange(at, b.size)
    }

    private fun whole(body: ByteArray) = if (kind == 1) Said.Text(String(body)) else Said.Binary(body)

    companion object {
        private const val MAX = 16L * 1024 * 1024
        private val random = SecureRandom()

        fun pack(op: Int, body: ByteArray): ByteArray {
            val head = ByteArrayOutputStream(14 + body.size)
            head.write(0x80 or op)
            when {
                body.size < 126 -> head.write(0x80 or body.size)
                body.size <= 0xFFFF -> { head.write(0x80 or 126); head.write(body.size shr 8); head.write(body.size and 0xFF) }
                else -> { head.write(0x80 or 127); for (i in 7 downTo 0) head.write((body.size.toLong() shr (8 * i)).toInt() and 0xFF) }
            }
            val mask = ByteArray(4).also(random::nextBytes)
            head.write(mask)
            head.write(ByteArray(body.size) { (body[it].toInt() xor mask[it % 4].toInt()).toByte() })
            return head.toByteArray()
        }
    }
}
