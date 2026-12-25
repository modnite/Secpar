package com.pcremote.prs

import com.pcremote.agent.Msg
import com.pcremote.agent.Wire
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import java.nio.ByteBuffer

/**
 * Builds INPUT plaintexts, as crates/secpar-client/src/input_log.rs: the newest event plus the previous
 * two, each tagged with an increasing `i`. Presses and releases stay in for 300 ms, and longer until a host
 * that says which event it saw last has them. The last packet repeats
 * when nothing follows it, and until the host has it when the host says which event it saw last (bytes
 * 24-31 of its PROBE answer): a lost release would leave the key down.
 */
class InputSender {
    private class Sent(val id: Long, val event: JsonObject, val atUs: Long, val held: Boolean)
    private var next = 1L
    /** The newest event the host has said it saw; null from hosts that don't say. */
    private var seen: Long? = null
    private val recent = ArrayDeque<Sent>()
    private var packet = ByteArray(0)
    private var repeatingSinceUs = NONE
    private var repeats = 0

    fun payload(m: Msg, nowUs: Long): ByteArray = payload(Json.parseToJsonElement(Wire.encode(m)).jsonObject, nowUs)

    @Synchronized
    fun payload(event: JsonObject, nowUs: Long): ByteArray {
        val kind = event["t"]?.jsonPrimitive?.contentOrNull
        recent.addLast(Sent(next, JsonObject(mapOf("i" to JsonPrimitive(next)) + event), nowUs, kind in HELD_KINDS))
        next++
        var left = recent.size
        recent.removeAll { left--; left >= 3 && !stays(it, nowUs) }
        while (recent.size > HELD + 3) recent.removeFirst()
        // redundancy goes first if the packet would be too big; a single oversized event is the caller's bug
        while (true) {
            packet = JsonArray(recent.map { it.event }).toString().toByteArray()
            if (packet.size <= Prs.MAX_PLAIN) break
            require(recent.size > 1) { "input event too large: split it" }
            recent.removeFirst()
        }
        repeatingSinceUs = if (kind == "pad" || recent.any { stays(it, nowUs) }) nowUs else NONE
        repeats = 0
        return packet
    }

    /** A press or release that must still travel in every packet. */
    private fun stays(s: Sent, nowUs: Long) = s.held && (nowUs - s.atUs < HOLD_US ||
        seen?.let { s.id > it } == true && nowUs - s.atUs < GIVE_UP_US)

    /** The last packet, when it is time to send it again. */
    @Synchronized
    fun due(nowUs: Long): ByteArray? {
        if (repeatingSinceUs == NONE || repeats == REPEAT_US.size || nowUs - repeatingSinceUs < REPEAT_US[repeats]) return null
        repeats++
        return packet
    }

    /** [plain] is the whole PROBE answer. The last packet, when the host still misses its newest event after the timed repeats. */
    @Synchronized
    fun onAnswer(plain: ByteArray, nowUs: Long): ByteArray? {
        if (plain.size < 32) return null
        val newest = maxOf(seen ?: 0, ByteBuffer.wrap(plain).getLong(24))
        seen = newest
        if (repeatingSinceUs == NONE) return null
        if (newest >= next - 1 || nowUs - repeatingSinceUs > GIVE_UP_US) { repeatingSinceUs = NONE; return null }
        return packet.takeIf { repeats == REPEAT_US.size }
    }

    private companion object {
        const val NONE = Long.MIN_VALUE
        const val HOLD_US = 300_000L
        const val HELD = 8
        const val GIVE_UP_US = 10_000_000L
        val REPEAT_US = longArrayOf(20_000, 60_000, 140_000, 300_000)
        val HELD_KINDS = setOf("key", "mouse.button", "text", "pad.off")
    }
}
