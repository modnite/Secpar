package com.pcremote.agent

import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString
import okio.ByteString.Companion.toByteString
import java.util.concurrent.TimeUnit
import javax.crypto.Mac
import javax.crypto.spec.SecretKeySpec

/** What the host's `remote` message gave this phone: the rendezvous Worker and its ticket (docs/remote-protocol.md). */
data class RelayInfo(val url: String, val pc: String, val dev: String, val ticket: ByteArray) {
    /** `wss://…/v1/phone?…` signed for `tsS`. */
    fun phoneUrl(tsS: Long, path: String = "phone"): String {
        val sig = hex(hmac(ticket, "phone:$pc:$dev:$tsS"))
        return "${relayNow(url)}/v1/$path?pc=${enc(pc)}&dev=${enc(dev)}&ts=$tsS&sig=$sig"
    }

    companion object {
        /** The relay of the project Secpar started from. Computers met their owner's devices there up to 4.4.4. */
        private const val OLD = "wss://pcr-rendezvous.sadikhossain747.workers.dev"
        /** Computers have been on Secpar's own relay with the same key all along, so a saved ticket works there. */
        fun relayNow(url: String) = url.trimEnd('/').let { if (it == OLD) "wss://relay.secpar.win" else it }
        fun hmac(key: ByteArray, msg: String): ByteArray =
            Mac.getInstance("HmacSHA256").apply { init(SecretKeySpec(key, "HmacSHA256")) }.doFinal(msg.toByteArray())
        fun hex(b: ByteArray) = b.joinToString("") { "%02x".format(it) }
        private fun enc(s: String) = java.net.URLEncoder.encode(s, "UTF-8")
        fun b64url(s: String): ByteArray? = runCatching { java.util.Base64.getUrlDecoder().decode(s) }.getOrNull()
        fun b64url(b: ByteArray): String = java.util.Base64.getUrlEncoder().withoutPadding().encodeToString(b)
    }
}

/** The pseudo-host that means "through the rendezvous Worker"; always tried last. */
const val RELAY_HOST = "@relay"

/** Starts of the pseudo-hosts for what [Met] remembers: an address the computer gave, and a computer that introduces. */
private const val KNOWN_HOST = "@known "
private const val INTRO_HOST = "@intro "

/** Ways beyond the local network that need no meeting point. They all start at once. */
fun farHosts(fingerprint: String): List<String> =
    Met.get(fingerprint).at.filter(Met::isPublic).map { KNOWN_HOST + it } + introHosts(fingerprint)
fun introHosts(fingerprint: String): List<String> = Met.introducers(fingerprint).map { INTRO_HOST + it.fingerprint }
fun isFar(host: String) = host.startsWith(KNOWN_HOST) || host.startsWith(INTRO_HOST)

/** Opens every kind of host. [relay] opens the meeting point, [pc] is the computer's id there. */
class RoutingWs(private val pc: String, private val relay: ((WsListener) -> Ws)?, private val direct: WsFactory = OkHttpWs) : WsFactory {
    constructor(pc: PairedPc) : this(pc.relay?.pc ?: pc.id, pc.relay?.let { r -> { l -> RelayWs.open(r, l) } })

    override fun open(host: String, port: Int, fingerprint: String, listener: WsListener): Ws = when {
        host == RELAY_HOST && relay != null -> SealedWs.open(fingerprint, listener, relay)
        host.startsWith(KNOWN_HOST) -> host.removePrefix(KNOWN_HOST).let { direct.open(it.substringBeforeLast(':'), it.substringAfterLast(':').toInt(), fingerprint, listener) }
        host.startsWith(INTRO_HOST) -> introduced(host.removePrefix(INTRO_HOST), fingerprint, listener)
        else -> direct.open(host, port, fingerprint, listener)
    }

    private fun introduced(by: String, fingerprint: String, listener: WsListener): Ws {
        val i = Met.introducers(fingerprint).firstOrNull { it.fingerprint == by }
        val key = i?.let { RelayInfo.b64url(it.room.key) }
        if (i == null || key == null) { listener.onFailure(java.io.IOException("no introducer"), false); return Gone }
        val url = RelayInfo("wss://${i.at}", pc, i.room.dev, key).phoneUrl(System.currentTimeMillis() / 1000)
        // Never open: an introducer is only a go-between.
        return SealedWs(fingerprint, listener, oldHost = { listener.onFailure(java.io.IOException("no sealed connection"), false) }) { OkHttpWs.openUrl(url, by, it) }
    }

    private object Gone : Ws {
        override fun send(text: String) = false
        override fun send(bytes: ByteArray) = false
        override fun close() {}
    }
}

object RelayWs {
    private val client = OkHttpClient.Builder().socketFactory(NoDelaySockets).connectTimeout(6, TimeUnit.SECONDS).readTimeout(0, TimeUnit.MILLISECONDS).build()

    fun open(r: RelayInfo, listener: WsListener): Ws {
        return openUrl(r.phoneUrl(System.currentTimeMillis() / 1000), listener)
    }

    /** A fixed, signed bootstrap URL; contains no reusable device ticket. */
    fun openUrl(url: String, listener: WsListener): Ws {
        val ws = client.newWebSocket(Request.Builder().url(url).build(), object : WebSocketListener() {
            override fun onOpen(webSocket: WebSocket, response: Response) = listener.onOpen()
            override fun onMessage(webSocket: WebSocket, text: String) = listener.onText(text)
            override fun onMessage(webSocket: WebSocket, bytes: ByteString) = listener.onBinary(bytes.toByteArray())
            override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { webSocket.close(1000, null) }
            override fun onClosed(webSocket: WebSocket, code: Int, reason: String) = listener.onClosed()
            override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) = listener.onFailure(t, false)
        })
        return object : Ws {
            override fun send(text: String) = ws.send(text)
            override fun send(bytes: ByteArray) = ws.send(bytes.toByteString())
            override fun close() { ws.close(1000, null) }
            override fun queueSize() = ws.queueSize()
        }
    }
}
