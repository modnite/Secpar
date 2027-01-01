package com.pcremote.agent

import kotlinx.serialization.ExperimentalSerializationApi
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive

/** Messages from docs/protocol.md. The JSON field `t` carries the type. */
@Serializable
data class PcInfo(
    val id: String, val name: String, val user: String = "", val macs: List<String> = emptyList(),
    val os: String = "",
)

@Serializable
sealed interface Msg {
    @Serializable @SerialName("pair") data class Pair(val otp: String, val device: String, val pin: String) : Msg
    @Serializable @SerialName("hello") data class Hello(val v: Int, val token: String, val device: String) : Msg
    @Serializable @SerialName("ping") data object Ping : Msg
    @Serializable @SerialName("pong") data object Pong : Msg
    /** Asks for [Ways] now and whenever they change. */
    @Serializable @SerialName("ways.sub") data object WaysSub : Msg
    /** Where the computer can be reached without help, `ip:port`. [pass]: see [Met.Known.pass]. */
    @Serializable @SerialName("ways") data class Ways(val at: List<String>, val pass: String? = null) : Msg {
        override fun toString() = "Ways(redacted)"
    }
    /** Asks for a room where the computer introduces this device to [pc]; the answer has the rest. */
    @Serializable @SerialName("intro.room") data class IntroRoom(val pc: String, val dev: String? = null, val key: String? = null) : Msg {
        override fun toString() = "IntroRoom(redacted)"
    }
    /** Tells the computer to wait for this device at another one. */
    @Serializable @SerialName("intro.wait") data class IntroWait(val pc: String, val at: List<String>, val fp: String, val dev: String, val key: String) : Msg {
        override fun toString() = "IntroWait(redacted)"
    }
    @Serializable @SerialName("paired") data class Paired(val token: String, val pc: PcInfo) : Msg
    /** Asks a computer on the same network to trust this device, with no account (docs/protocol.md, Nearby). */
    @Serializable @SerialName("nearby") data class Nearby(val device: String) : Msg
    /** The computer asked its owner; the answer comes within two minutes. */
    @Serializable @SerialName("nearby.waiting") data object NearbyWaiting : Msg
    /** To trusted devices: one on the computer's network asks to connect. */
    @Serializable @SerialName("nearby.ask") data class NearbyAsk(val id: String, val device: String) : Msg
    /** That request was answered or ran out. */
    @Serializable @SerialName("nearby.done") data class NearbyDone(val id: String) : Msg
    @Serializable @SerialName("nearby.answer") data class NearbyAnswer(val id: String, val allow: Boolean) : Msg
    /**
     * First frame of a friend's socket: the one-time grant from the account service. [keep]: this app can
     * come back to a stream whose connection dropped. [back]: it does, with the word from its `welcome`.
     */
    @Serializable @SerialName("guest") data class Guest(val grant: String, val device: String? = null, val keep: Boolean? = null, val back: String? = null, val pass: String? = null) : Msg {
        override fun toString() = "Guest(redacted)"
    }
    @Serializable @SerialName("welcome") data class Welcome(val v: Int = 1, val pc: PcInfo, val caps: List<String>, val locked: Boolean = false, val back: String? = null) : Msg {
        override fun toString() = "Welcome($pc, $caps, locked=$locked)"
    }
    @Serializable @SerialName("error") data class Error(val code: String, val msg: String = "", val of: String? = null) : Msg
    @Serializable @SerialName("ok") data class Ok(val of: String? = null) : Msg

    @Serializable @SerialName("mouse.move") data class MouseMove(val dx: Int, val dy: Int) : Msg
    @Serializable @SerialName("mouse.button") data class MouseButton(val b: String, val down: Boolean) : Msg
    @Serializable @SerialName("mouse.scroll") data class MouseScroll(val dy: Int, val dx: Int = 0) : Msg
    @Serializable @SerialName("key") data class Key(val vk: Int, val down: Boolean) : Msg
    @Serializable @SerialName("text") data class Text(val s: String) : Msg

    @Serializable @SerialName("pad") data class Pad(
        val id: Int, val btn: Int, val lt: Int, val rt: Int, val lx: Int, val ly: Int, val rx: Int, val ry: Int,
    ) : Msg
    @Serializable @SerialName("pad.off") data class PadOff(val id: Int) : Msg
    /** What this connection's controllers appear as; sent only to hosts offering `pad.<kind>`. */
    @Serializable @SerialName("pad.kind") data class PadKind(val kind: String) : Msg
    @Serializable @SerialName("rumble") data class Rumble(val id: Int, val lo: Int, val hi: Int) : Msg
    /** The host owner changed this friend's keyboard, mouse or microphone mid-session. */
    @Serializable @SerialName("access") data class Access(val off: List<String> = emptyList(), val on: List<String> = emptyList(), val by: String = "") : Msg

    @Serializable @SerialName("media.sub") data class MediaSub(val on: Boolean) : Msg
    @Serializable @SerialName("media") data class Media(
        val title: String = "", val artist: String = "", val app: String = "",
        val playing: Boolean = false, val vol: Int = 0, val muted: Boolean = false,
    ) : Msg
    @Serializable @SerialName("media.cmd") data class MediaCmd(val c: String, val v: Int? = null) : Msg

    @Serializable @SerialName("clip.sub") data class ClipSub(val on: Boolean) : Msg
    @Serializable @SerialName("clip") data class Clip(val mime: String, val data: String) : Msg

    @Serializable @SerialName("file.begin") data class FileBegin(val id: String, val name: String, val size: Long,
        /** The computer's folder to put it in (cap `fsedit`); null = its received-files folder. */
        val dir: String? = null) : Msg
    @Serializable @SerialName("file.ready") data class FileReady(val id: String, val offset: Long) : Msg
    @Serializable @SerialName("file.end") data class FileEnd(val id: String, val sha256: String) : Msg
    @Serializable @SerialName("file.done") data class FileDone(val id: String, val path: String) : Msg
    @Serializable @SerialName("file.error") data class FileError(val id: String, val code: String) : Msg
    @Serializable @SerialName("file.offer") data class FileOffer(val id: String, val name: String, val size: Long) : Msg
    @Serializable @SerialName("file.accept") data class FileAccept(val id: String, val offset: Long) : Msg
    @Serializable @SerialName("file.reject") data class FileReject(val id: String) : Msg
    @Serializable @SerialName("file.cancel") data class FileCancel(val id: String) : Msg
    /** Request (`entries` empty) and reply share the type. `path` "" = the PC's folders and drives. */
    @Serializable @SerialName("fs.list") data class FsList(val path: String, val entries: List<FsEntry> = emptyList()) : Msg
    @Serializable @SerialName("fs.get") data class FsGet(val path: String) : Msg
    /** Folder edits (cap `fsedit`), answered with [FsDone] or an [Error] whose `of` names the request. */
    @Serializable @SerialName("fs.mkdir") data class FsMkdir(val path: String, val name: String) : Msg
    @Serializable @SerialName("fs.rename") data class FsRename(val path: String, val name: String) : Msg
    @Serializable @SerialName("fs.move") data class FsMove(val paths: List<String>, val to: String) : Msg
    @Serializable @SerialName("fs.delete") data class FsDelete(val paths: List<String>) : Msg
    /** An edit worked; [path] is the folder to list again. */
    @Serializable @SerialName("fs.done") data class FsDone(val of: String, val path: String = "") : Msg

    /** This device's microphone on the host (cap `mic`; docs/stream-protocol.md, Microphone). */
    @Serializable @SerialName("dev.start") data class DevStart(val kind: String, val h: Int? = null) : Msg
    @Serializable @SerialName("dev.ready") data class DevReady(val kind: String, val h: Int? = null) : Msg
    /** The host missed a camera picture that the next ones need: send a full one. */
    @Serializable @SerialName("dev.key") data class DevKey(val kind: String) : Msg
    /** From the client: remove the device. From the host: it stopped or was refused, `msg` says why. */
    @Serializable @SerialName("dev.stop") data class DevStop(val kind: String, val code: String? = null, val msg: String? = null) : Msg

    @Serializable @SerialName("unlock") data class Unlock(val secret: String) : Msg
    @Serializable @SerialName("unlock.result") data class UnlockResult(val ok: Boolean) : Msg
    @Serializable @SerialName("lock") data class Lock(val locked: Boolean) : Msg

    @Serializable @SerialName("power") data class Power(val a: String) : Msg
    /** [hd]: this app decodes the sharp WebP preview. Older hosts ignore it and send the 320 px JPEG. */
    @Serializable @SerialName("thumb.sub") data class ThumbSub(val on: Boolean, val hd: Boolean = true) : Msg
    @Serializable @SerialName("status") data class Status(val streaming: Boolean, val to: String? = null) : Msg

    @Serializable @SerialName("mouse.pos") data class MousePos(val x: Float, val y: Float) : Msg
    /** A stylus, for computers that list `pen`: pressure [p] to 1024, how it leans in degrees, its button [b] and eraser [e]. */
    @Serializable @SerialName("pen") data class Pen(val x: Float, val y: Float, val p: Int = 0, val tx: Int = 0, val ty: Int = 0,
        val on: Boolean = false, val down: Boolean = false, val b: Boolean = false, val e: Boolean = false) : Msg
    @Serializable @SerialName("stream.start") data class StreamStart(
        val w: Int, val h: Int, val fps: Int, val codecs: List<String>, val maxKbps: Int, val audio: Boolean = true,
        val cands: List<String> = emptyList(),
        /** A display id from [StreamDisplays]; empty = the one set on the PC. */
        val display: String = "",
        /** The public address follows in [StreamCand], and so may the computer's (hosts that list `latecand`). */
        val lateCands: Boolean = false,
        /** "444": this device can show full colour packed into a double-height frame. */
        val chroma: String = "",
        /** Rather a smaller picture than fewer frames, when the host's encoder is too slow for both. */
        val smooth: Boolean = false,
    ) : Msg
    /** Switch the running stream to another display. */
    @Serializable @SerialName("stream.display") data class StreamDisplay(val id: String) : Msg
    /** Resize the running stream; 0 x 0 is the display's own size. Older hosts ignore it. */
    @Serializable @SerialName("stream.size") data class StreamSize(val w: Int, val h: Int) : Msg
    /** Another frame rate, bitrate ceiling and colour on the running stream, for hosts listing `liverate`. */
    @Serializable @SerialName("stream.rate") data class StreamRate(val fps: Int, val maxKbps: Int, val chroma: String = "", val smooth: Boolean = false) : Msg
    @Serializable @SerialName("stream.displays") data class StreamDisplays(val list: List<DisplayInfo>, val current: String) : Msg
    @Serializable @SerialName("stream.ready") data class StreamReady(
        val codec: String, val w: Int, val h: Int, val fps: Int, val port: Int, val session: Long, val key: String,
        val cands: List<String> = emptyList(),
        /** "444" when frames carry full colour packed into twice [h]; null for normal colour. */
        val chroma: String? = null,
        /** Why full colour is off when it was asked for: "bitrate", "encoder" or "size". */
        val colour: String? = null,
        /** What holds the picture back: "slow" (the host's encoder can't keep up) or "software" (its processor encodes). */
        val encoder: String? = null,
    ) : Msg
    @Serializable @SerialName("stream.cand") data class StreamCand(
        val c: String,
        /** Only an address to punch to, found after the stream was asked for. Otherwise [c] is a relay's. */
        val public: Boolean = false,
        /** The stream it belongs to, from the computer: it may arrive before that stream's [StreamReady]. */
        val session: Long? = null,
        /** With the computer's relay: `[ip:port, ms]` for the community relays near it. */
        val relays: List<kotlinx.serialization.json.JsonArray> = emptyList(),
    ) : Msg
    @Serializable @SerialName("remote") data class Remote(val url: String, val dev: String, val ticket: String) : Msg
    @Serializable @SerialName("stream.stop") data object StreamStop : Msg
    @Serializable @SerialName("stream.error") data class StreamError(val code: String, val msg: String = "") : Msg
    @Serializable @SerialName("cursor.shape") data class CursorShape(val png: String, val hx: Int, val hy: Int, val name: String? = null) : Msg

    /** Client request `{"t":"net"}`; shares its type name with the [Net] reply, so [Wire] handles it. */
    data object NetReq : Msg
    @Serializable @SerialName("net") data class Net(
        val lan: List<String>, val public: String? = null, val anywhere: Boolean = false, val upnp: Boolean = false,
    ) : Msg
}

@Serializable data class FsEntry(val name: String, val path: String, val dir: Boolean, val size: Long = 0, val mtime: Long = 0)

@Serializable data class DisplayInfo(val id: String, val name: String, val primary: Boolean = false)

object Wire {
    @OptIn(ExperimentalSerializationApi::class)
    private val json = Json {
        classDiscriminator = "t"
        ignoreUnknownKeys = true
        encodeDefaults = true
        explicitNulls = false
    }

    fun encode(m: Msg): String = when (m) {
        is Msg.NetReq -> """{"t":"net"}"""
        else -> json.encodeToString(Msg.serializer(), m)
    }

    fun decode(s: String): Msg? = try {
        val obj: JsonObject = json.parseToJsonElement(s).jsonObject
        if (obj["t"]?.jsonPrimitive?.content == "net" && "lan" !in obj) Msg.NetReq
        else json.decodeFromJsonElement(Msg.serializer(), obj)
    } catch (e: Exception) {
        null
    }
}
