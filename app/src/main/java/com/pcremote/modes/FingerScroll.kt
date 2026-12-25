package com.pcremote.modes

import com.pcremote.agent.Msg
import kotlin.math.abs
import kotlin.math.hypot

/**
 * Two fingers moving over the glass into wheel messages, up and down or sideways. [fine] sends the parts
 * of a wheel step a touchpad does; otherwise only whole steps go out, for programs that count messages.
 */
class FingerScroll(private val fine: Boolean, private val slop: Float) {
    private var x = 0f
    private var y = 0f
    /** The direction this gesture keeps, once it is clear: a scroll down must not drift sideways. */
    private var sideways: Boolean? = null

    fun start() { x = 0f; y = 0f; sideways = null }

    /** The middle of the fingers moved by this many pixels. Positive is right and down in the answer too. */
    fun move(dx: Float, dy: Float): Msg.MouseScroll? {
        x += dx; y += dy
        val across = sideways ?: run {
            if (hypot(x, y) < slop) return null
            // Up and down unless it is clearly the other.
            (abs(x) > abs(y) * 1.5f).also { sideways = it }
        }
        if (across) y = 0f else x = 0f
        val px = if (across) x else y
        val units = (px * NOTCH / STEP_PX).toInt().let { if (fine) it else it / NOTCH * NOTCH }
        if (units == 0) return null
        val used = units * STEP_PX / NOTCH
        if (across) x -= used else y -= used
        return if (across) Msg.MouseScroll(0, units) else Msg.MouseScroll(units, 0)
    }

    companion object {
        /** Finger travel for one step of a wheel. */
        const val STEP_PX = 30f
        const val NOTCH = 120
        /** The movement Android itself allows in a tap. */
        const val SLOP_DP = 8
    }
}
