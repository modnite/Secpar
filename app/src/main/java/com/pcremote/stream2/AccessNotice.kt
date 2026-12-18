package com.pcremote.stream2

import com.pcremote.agent.Msg

/** A friend's line when the host owner changes their keyboard, mouse or microphone mid-session. Same words as the desktop. */
object AccessNotice {
    private fun names(items: List<String>) = items.mapNotNull { when (it) { "keyboard" -> "keyboard"; "mouse" -> "mouse"; "mic" -> "microphone"; else -> null } }
    private fun list(n: List<String>) = if (n.size == 1) n[0] else n.dropLast(1).joinToString(", ") + " and " + n.last()

    fun of(m: Msg.Access): String? {
        val who = m.by.takeIf { it.isNotEmpty() && it.length <= 64 && it.none(Char::isISOControl) }?.let { "@$it" } ?: "The owner"
        val off = names(m.off)
        val on = names(m.on)
        return when {
            off.isNotEmpty() -> "$who turned off your ${list(off)}"
            on.isNotEmpty() -> "$who turned your ${list(on)} back on"
            else -> null
        }
    }
}
