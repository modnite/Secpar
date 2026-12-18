package com.pcremote.stream2

import com.pcremote.agent.Msg

/** A friend's line when the host owner changes their keyboard, mouse or microphone mid-session. Same words as the desktop. */
object AccessNotice {
    private fun names(items: List<String>) = items.mapNotNull { when (it) { "keyboard" -> "keyboard"; "mouse" -> "mouse"; "mic" -> "microphone"; "cam" -> "camera"; else -> null } }

    private fun line(n: List<String>, state: String): String? {
        if (n.isEmpty()) return null
        val list = if (n.size == 1) n[0] else n.dropLast(1).joinToString(", ") + " and " + n.last()
        return list.replaceFirstChar { it.uppercase() } + " access " + state
    }

    fun of(m: Msg.Access): String? {
        val off = names(m.off)
        return if (off.isNotEmpty()) line(off, "off") else line(names(m.on), "on")
    }
}
