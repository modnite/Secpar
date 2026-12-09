package com.pcremote.stream2

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import com.pcremote.agent.Msg
import com.pcremote.prs.Cursor

/**
 * The trackpad's pointer, moved here as the finger moves. While the PC shows its pointer,
 * trackpad moves go out as positions on the picture, so the PC's pointer lands where this one
 * is drawn and the drawn pointer never waits a round trip. A hidden pointer (a game holding
 * the mouse) keeps relative moves. The PC's reports take over again once the finger rests.
 */
class LocalPointer(private val settleMs: Long = SETTLE_MS) {
    private var x = 0f
    private var y = 0f
    private var known = false
    private var lastLocal = Long.MIN_VALUE / 2
    /** Drawn position in stream pixels while local moves lead; null when the PC's report is drawn. */
    var shown by mutableStateOf<Cursor?>(null)
        private set

    fun host(c: Cursor, now: Long) {
        if (!c.visible) { known = false; shown = null; return }
        if (now - lastLocal < settleMs) return
        x = c.x.toFloat(); y = c.y.toFloat(); known = true; shown = null
    }

    /** Relative moves become positions on a `w`×`h` picture while the PC's pointer is known. */
    fun map(ms: List<Msg>, w: Int, h: Int, now: Long): List<Msg> {
        if (!known || w <= 0 || h <= 0) return ms
        return ms.map { m ->
            if (m !is Msg.MouseMove) return@map m
            x = (x + m.dx).coerceIn(0f, w - 1f); y = (y + m.dy).coerceIn(0f, h - 1f)
            lastLocal = now
            shown = Cursor(x.toInt(), y.toInt(), true)
            Msg.MousePos(x / w, y / h)
        }
    }

    fun reset() { known = false; shown = null; lastLocal = Long.MIN_VALUE / 2 }

    companion object { const val SETTLE_MS = 600L }
}
