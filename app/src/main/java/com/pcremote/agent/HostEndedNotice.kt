package com.pcremote.agent

import kotlinx.coroutines.flow.MutableStateFlow

/**
 * The host ended a session on purpose: its owner disconnected this device, or ended a friend's
 * session. Nothing failed, so Computers shows a short notice that clears itself, with no Retry.
 * An accidental drop still shows its error with Retry.
 */
object HostEndedNotice {
    val text = MutableStateFlow<String?>(null)

    fun show(computer: String?) { text.value = message(computer) }

    fun message(computer: String?) = "Disconnected by ${computer?.trim()?.takeIf { it.isNotEmpty() } ?: "the host"}"

    /** The host's own words when its owner ends a friend's session (secpar-host-core agent/session.rs). */
    fun ownerEnded(code: String?, msg: String?) =
        code == "guest_ended" && msg?.trim()?.let { it.startsWith("The owner ended this session") || it.startsWith("The owner ended the session") } == true
}
