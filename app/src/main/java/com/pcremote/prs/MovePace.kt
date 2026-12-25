package com.pcremote.prs

import com.pcremote.agent.Msg

/**
 * Pointer movement at most every [gapUs]: events reach the app as the hardware reports them, and a
 * gaming mouse reports a thousand times a second. What is held back is merged and goes with the next
 * event or on [due]. Everything else goes at once, after the movement before it.
 */
class MovePace(private val gapUs: Long = 4_000) {
    private var held: Msg? = null
    private var sentUs = Long.MIN_VALUE / 2

    fun offer(m: Msg, nowUs: Long): List<Msg> {
        val before = held
        held = null
        val merged = when {
            m is Msg.MouseMove && before is Msg.MouseMove -> Msg.MouseMove(before.dx + m.dx, before.dy + m.dy)
            m is Msg.Pen && (before == null || before is Msg.Pen && before.like(m)) -> m
            m is Msg.MouseMove && before == null || m is Msg.MousePos && (before == null || before is Msg.MousePos) -> m
            else -> return listOfNotNull(before, m)
        }
        if (nowUs - sentUs >= gapUs) { sentUs = nowUs; return listOf(merged) }
        held = merged
        return emptyList()
    }

    /** Only the place, pressure or tilt differs. */
    private fun Msg.Pen.like(o: Msg.Pen) = on == o.on && down == o.down && b == o.b && e == o.e

    /** Movement held back that may go now. */
    fun due(nowUs: Long): Msg? = held?.takeIf { nowUs - sentUs >= gapUs }?.also { held = null; sentUs = nowUs }
}
