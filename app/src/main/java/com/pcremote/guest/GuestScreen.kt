package com.pcremote.guest

import android.widget.Toast
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.platform.LocalContext
import com.pcremote.agent.AgentState
import com.pcremote.agent.Msg
import com.pcremote.modes.AgentSession

/**
 * Reports errors and disconnections when streaming a friend's computer.
 */
@Composable
fun GuestSessionEffects(session: AgentSession, onEnded: () -> Unit) {
    if (!GuestSessions.isGuest(session.pc.id)) return
    val ctx = LocalContext.current
    val end by rememberUpdatedState(onEnded)
    LaunchedEffect(session) {
        val shown = HashSet<String>()
        session.conn.incoming.collect { m ->
            if (m is Msg.Error) {
                if (shown.add(m.code) || GuestMessages.ends(m.code)) Toast.makeText(ctx, GuestMessages.forCode(m.code, m.msg), Toast.LENGTH_LONG).show()
                if (GuestMessages.ends(m.code)) end()
            }
        }
    }
    val state by session.conn.state.collectAsState()
    LaunchedEffect(state) {
        if (state is AgentState.Closed || state is AgentState.Failed) {
            Toast.makeText(ctx, "The connection ended.", Toast.LENGTH_LONG).show()
            end()
        }
    }
}
