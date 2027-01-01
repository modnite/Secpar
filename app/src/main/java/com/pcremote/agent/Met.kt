package com.pcremote.agent

import kotlinx.serialization.Serializable
import kotlinx.serialization.builtins.MapSerializer
import kotlinx.serialization.builtins.serializer
import kotlinx.serialization.json.Json
import java.net.InetAddress

/**
 * What this device remembers about computers it has met, by certificate: whether they take sealed
 * connections, where they were last, and which others can introduce it to them
 * (docs/remote-protocol.md, "Introductions"). The same as `secpar_client::met` on the desktop.
 */
object Met {
    @Serializable
    data class Known(
        /** It takes sealed connections, and never gets an open one again. False: it said no. */
        val sealed: Boolean? = null,
        val pc: String = "",
        /** This person's own, not a friend's. */
        val own: Boolean = false,
        val intro: Boolean = false,
        /** Where it said it can be reached, `ip:port`. */
        val at: List<String> = emptyList(),
        /** The rooms where it may be waiting, by the certificate of the computer that has the room. */
        val rooms: Map<String, Room> = emptyMap(),
        val seen: Long = 0,
        /** Nothing else worked last time, so the meeting point is asked right away. */
        val far: Boolean = false,
        val friend: Friend? = null,
        /** Lets this device back into a friend's computer while the account service is down. */
        val pass: String = "",
    )
    @Serializable data class Room(val dev: String, val key: String)
    /** How the account service led to a friend's computer. */
    @Serializable data class Friend(val computer: String, val relay: String, val permissions: Set<String>)
    /** A computer that can introduce this device, and the room there. */
    data class Introducer(val fingerprint: String, val at: String, val room: Room)

    private const val INTRODUCERS = 3
    private val json = Json { ignoreUnknownKeys = true }
    private val format = MapSerializer(String.serializer(), Known.serializer())
    private var kv: KeyValue? = null
    private var box: SecretBox? = null
    private var all: Map<String, Known>? = null
    private val saver = java.util.concurrent.Executors.newSingleThreadExecutor { Thread(it, "met").apply { isDaemon = true } }

    /** Call once at the start. Without it everything lasts until the app closes. */
    @Synchronized fun keepIn(kv: KeyValue, box: SecretBox) {
        this.kv = kv; this.box = box; all = null
    }

    @Synchronized private fun known(): Map<String, Known> = all ?: run {
        val text = kv?.get("met")?.let { runCatching { box!!.open(it) }.getOrNull() }
        (text?.let { runCatching { json.decodeFromString(format, it) }.getOrNull() } ?: emptyMap()).also { all = it }
    }

    fun get(fp: String): Known = known()[fp.lowercase()] ?: Known()

    @Synchronized private fun change(fp: String, f: (Known) -> Known) {
        if (fp.isBlank()) return
        val map = known()
        val was = map[fp.lowercase()]
        val now = f(was ?: Known())
        if (now != was) save(map + (fp.lowercase() to now))
    }
    private fun save(map: Map<String, Known>) {
        all = map
        val (kv, box) = (kv ?: return) to (box ?: return)
        saver.execute { runCatching { kv.put("met", box.seal(json.encodeToString(format, map))) } }
    }

    /** Signed out: whatever was known belongs to the account. */
    @Synchronized fun forgetAll() = save(emptyMap())

    /** `ip:port` or `[ip]:port` as an address, without ever asking a name server. */
    private fun address(at: String): Pair<InetAddress, Int>? {
        val port = at.substringAfterLast(':').toIntOrNull()?.takeIf { it in 1024..65535 } ?: return null
        val host = at.substringBeforeLast(':').removeSurrounding("[", "]")
        if (!host.matches(Regex("[0-9.]{7,15}|[0-9a-fA-F:.]*:[0-9a-fA-F:.]*"))) return null
        return runCatching { InetAddress.getByName(host) }.getOrNull()?.let { it to port }
    }

    /** Reachable from anywhere, by its looks. Tests let this computer's own address count. */
    internal var loopbackCounts = false
    fun isPublic(at: String): Boolean {
        val ip = address(at)?.first ?: return false
        if (ip.isLoopbackAddress) return loopbackCounts
        if (ip.isAnyLocalAddress || ip.isLinkLocalAddress || ip.isSiteLocalAddress || ip.isMulticastAddress) return false
        val b = ip.address.map { it.toInt() and 0xFF }
        return if (b.size == 4) !(b[0] == 0 || b[0] >= 240 || (b[0] == 100 && b[1] and 0xC0 == 64) || (b[0] == 198 && b[1] and 0xFE == 18))
        else b[0] and 0xE0 == 0x20 && !(b[0] == 0x20 && b[1] == 0x02) && !(b[0] == 0x20 && b[1] == 0x01 && b[2] == 0 && b[3] == 0)
    }

    /** The computers that may introduce this device to [fp], latest seen first. */
    fun introducers(fp: String): List<Introducer> {
        val map = known()
        return (map[fp.lowercase()] ?: return emptyList()).rooms.entries
            .mapNotNull { (k, room) -> map[k]?.let { Triple(k, it, room) } }
            .sortedByDescending { it.second.seen }
            .mapNotNull { (k, by, room) -> by.at.firstOrNull(::isPublic)?.let { Introducer(k, it, room) } }
            .take(INTRODUCERS)
    }

    /** The host listed its capabilities. Returns what to say to it, so it can be found without the meeting point next time. */
    fun greet(fp: String, pc: String, own: Boolean, caps: Set<String>, nowS: Long = System.currentTimeMillis() / 1000): List<Msg> {
        if (fp.isBlank()) return emptyList()
        val seals = "seal" in caps
        change(fp) { if (seals || it.sealed != true) it.copy(sealed = seals) else it }
        if ("intro" !in caps) {
            if (own) change(fp) { it.copy(intro = false) }
            return emptyList()
        }
        change(fp) { it.copy(pc = pc, own = own, intro = true, seen = if (it.seen + 60 < nowS) nowS else it.seen) }
        val map = known()
        val me = fp.lowercase()
        // Two friends' computers never hear of each other.
        val others = map.entries.filter { (k, m) -> k != me && m.intro && m.pc.isNotEmpty() && (m.own || own) }.sortedByDescending { it.value.seen }
        val rooms = others.filter { me !in it.value.rooms }.take(8).map { Msg.IntroRoom(it.value.pc) }
        val waits = others.mapNotNull { (k, by) ->
            val room = map[me]?.rooms?.get(k)?.takeIf { by.at.any(::isPublic) } ?: return@mapNotNull null
            Msg.IntroWait(by.pc, by.at, k, room.dev, room.key)
        }.take(INTRODUCERS)
        return listOf<Msg>(Msg.WaysSub) + rooms + waits
    }

    /** Takes what a computer said about introductions. */
    fun heard(fp: String, m: Msg) {
        when (m) {
            is Msg.Ways -> {
                m.pass?.takeIf { it.length <= 1024 }?.let { pass -> change(fp) { it.copy(pass = pass) } }
                val at = m.at.filter { a -> address(a)?.first?.let { !it.isAnyLocalAddress && (!it.isLoopbackAddress || loopbackCounts) } == true }.take(12)
                // An empty list only means it can't tell right now. The old one may still be right.
                if (at.isEmpty()) return
                // An IPv6 address changes every day and often leads nowhere: no news by itself.
                fun four(l: List<String>) = l.filter { isPublic(it) && !it.startsWith("[") }
                change(fp) { it.copy(at = at, far = it.far && (four(at).isEmpty() || four(it.at) == four(at))) }
            }
            is Msg.IntroRoom -> {
                val room = Room(m.dev ?: return, m.key ?: return)
                known().filter { it.value.pc == m.pc }.keys.forEach { other ->
                    change(other) { it.copy(rooms = it.rooms + (fp.lowercase() to room)) }
                }
            }
            else -> {}
        }
    }

    /** Which way worked: the meeting point, or something better. */
    fun came(fp: String, byRelay: Boolean) = change(fp) { it.copy(far = byRelay) }

    fun ledTo(fp: String, pc: String, friend: Friend) = change(fp) { it.copy(pc = pc, friend = friend) }
    /** A friend's computer this device can join while the account service is down. */
    fun withoutAccounts(computer: String): Pair<String, Known>? =
        known().entries.firstOrNull { it.value.pass.isNotEmpty() && it.value.friend?.computer == computer }?.toPair()
}
