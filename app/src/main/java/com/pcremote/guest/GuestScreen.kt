package com.pcremote.guest

import android.widget.Toast
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.platform.LocalContext
import com.pcremote.agent.AgentState
import com.pcremote.agent.HostEndedNotice
import com.pcremote.agent.Msg
import com.pcremote.modes.AgentSession

/**
 * Reports errors and disconnections when streaming a friend's computer.
 */
@Composable
fun GuestSessionEffects(session: AgentSession, front: Boolean, onEnded: () -> Unit) {
    if (!GuestSessions.isGuest(session.pc.id)) return
    val ctx = LocalContext.current
    val end by rememberUpdatedState(onEnded)
    // A stream still waiting behind another says nothing: the one on screen names the computer that failed.
    val shownNow by rememberUpdatedState(front)
    // Set once the owner ended the session on purpose: its notice is enough, no "connection ended".
    val kicked = remember(session) { java.util.concurrent.atomic.AtomicBoolean(false) }
    LaunchedEffect(session) {
        val shown = HashSet<String>()
        session.conn.incoming.collect { m ->
            if (m is Msg.Error) {
                if (HostEndedNotice.ownerEnded(m.code, m.msg)) {
                    kicked.set(true)
                    if (shownNow) HostEndedNotice.show(session.pc.name)
                    end()
                    return@collect
                }
                if (shownNow && shown.add(m.code) || shownNow && GuestMessages.ends(m.code)) Toast.makeText(ctx, GuestMessages.forCode(m.code, m.msg), Toast.LENGTH_LONG).show()
                if (GuestMessages.ends(m.code)) end()
            }
        }
    }
    val state by session.conn.state.collectAsState()
    LaunchedEffect(state) {
        if ((state is AgentState.Closed || state is AgentState.Failed) && !kicked.get()) {
            if (shownNow) Toast.makeText(ctx, "The connection ended.", Toast.LENGTH_LONG).show()
            end()
        }
    }
}
