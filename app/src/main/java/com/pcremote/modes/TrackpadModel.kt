package com.pcremote.modes

import com.pcremote.agent.Msg
import kotlin.math.hypot

/**
 * Turns raw touches into mouse messages, laptop-trackpad style:
 * tap = left, 2-finger tap = right, 3-finger tap = middle, 2-finger drag = scroll,
 * long-press then move = drag. Pointer speed with gentle acceleration for fast flicks.
 */
class TrackpadModel(private val speed: Float = 1f, private val natural: Boolean = false,
    /** How far a tap may move, in pixels: a size on the glass, so every screen takes taps alike. */
    private val slop: Float = 12f, fine: Boolean = false) {
    private class P(var x: Float, var y: Float, val x0: Float, val y0: Float)

    private val pointers = mutableMapOf<Int, P>()
    private var maxPointers = 0
    private var gestureStart = 0L
    private var lastMove = 0L
    private var moved = false
    private var dragging = false
    private var fx = 0f
    private var fy = 0f
    private val scroll = FingerScroll(fine, slop)
    private var vel = 0f

    fun down(id: Int, x: Float, y: Float, t: Long): List<Msg> {
        if (pointers.isEmpty()) {
            gestureStart = t; lastMove = t; moved = false; maxPointers = 0; scroll.start(); vel = 0f
        }
        pointers[id] = P(x, y, x, y)
        maxPointers = maxOf(maxPointers, pointers.size)
        return emptyList()
    }

    fun move(id: Int, x: Float, y: Float, t: Long): List<Msg> {
        val p = pointers[id] ?: return emptyList()
        val dx = x - p.x; val dy = y - p.y
        p.x = x; p.y = y
        if (hypot(x - p.x0, y - p.y0) > slop) moved = true
        val dt = (t - lastMove).coerceAtLeast(1)
        lastMove = t
        return when (pointers.size) {
            1 -> {
                if (maxPointers > 1) return emptyList() // leftover finger of a scroll/right-click
                // smoothed px/s: frame-to-frame timing jitter would otherwise make the gain (and the pointer) wobble
                vel += (hypot(dx, dy) / (dt / 1000f) - vel) * 0.35f
                val gain = speed * (1f + ((vel - ACCEL_START) / ACCEL_RANGE).coerceIn(0f, ACCEL_MAX))
                fx += dx * gain; fy += dy * gain
                val ix = fx.toInt(); val iy = fy.toInt()
                fx -= ix; fy -= iy
                if (ix == 0 && iy == 0) emptyList() else listOf(Msg.MouseMove(ix, iy))
            }
            2 -> {
                val by = scroll.move(dx / 2f, dy / 2f) ?: return emptyList() // centroid movement
                // Fingers down = page down (Windows default), fingers right = page right.
                listOf(if (natural) by.copy(dx = -by.dx) else by.copy(dy = -by.dy))
            }
            else -> emptyList()
        }
    }

    /** Called when one finger has rested without moving long enough: start a drag. */
    fun hold(id: Int, t: Long): List<Msg> {
        if (pointers.size != 1 || id !in pointers || moved || dragging) return emptyList()
        dragging = true
        return listOf(Msg.MouseButton("left", true))
    }

    fun up(id: Int, t: Long): List<Msg> {
        pointers.remove(id) ?: return emptyList()
        if (pointers.isNotEmpty()) return emptyList()
        if (dragging) { dragging = false; return listOf(Msg.MouseButton("left", false)) }
        if (moved || t - gestureStart > TAP_MS) return emptyList()
        val b = when (maxPointers) { 1 -> "left"; 2 -> "right"; else -> "middle" }
        return listOf(Msg.MouseButton(b, true), Msg.MouseButton(b, false))
    }

    /** All fingers lifted unexpectedly (gesture cancelled): release anything held. */
    fun cancel(): List<Msg> {
        pointers.clear()
        return if (dragging) { dragging = false; listOf(Msg.MouseButton("left", false)) } else emptyList()
    }

    companion object {
        const val TAP_MS = 250L
        const val HOLD_MS = 450L
        private const val ACCEL_START = 300f
        private const val ACCEL_RANGE = 1500f
        private const val ACCEL_MAX = 1.5f
    }
}
