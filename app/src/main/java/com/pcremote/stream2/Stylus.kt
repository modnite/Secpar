package com.pcremote.stream2

import android.view.InputDevice
import android.view.MotionEvent
import com.pcremote.agent.Msg
import kotlin.math.atan2
import kotlin.math.cos
import kotlin.math.roundToInt
import kotlin.math.sin

/**
 * A stylus points where it is, near the screen and on it, whatever the fingers do. The computer gets it
 * as a [pen] with pressure and tilt, or as the mouse: the tip presses left, with the stylus button held
 * right, and the button on its own clicks right.
 */
class StylusModel(private val pen: Boolean) {
    private var held: String? = null
    private var on = false
    private var buttonOnly = false

    fun at(x: Float, y: Float, down: Boolean, button: Boolean = false, eraser: Boolean = false,
        pressure: Float = 0f, tilt: Pair<Int, Int> = 0 to 0): List<Msg> {
        on = true
        val fx = x.coerceIn(0f, 1f); val fy = y.coerceIn(0f, 1f)
        if (pen) return listOf(Msg.Pen(fx, fy, if (down) (pressure * FULL).roundToInt().coerceIn(1, FULL) else 0,
            tilt.first, tilt.second, true, down, button, eraser))
        val out = mutableListOf<Msg>(Msg.MousePos(fx, fy))
        if (down && held == null) {
            held = if (button) "right" else "left"
            out += Msg.MouseButton(held!!, true)
        } else if (!down) {
            out += release()
            if (buttonOnly && !button) { out += Msg.MouseButton("right", true); out += Msg.MouseButton("right", false) }
        }
        buttonOnly = button && !down && (buttonOnly || held == null)
        return out
    }

    /** It is out of reach of the screen, or the stream lost the touch. */
    fun leave(): List<Msg> {
        val was = on
        on = false; buttonOnly = false
        return if (pen) { if (was) listOf(Msg.Pen(0f, 0f)) else emptyList() } else release()
    }

    private fun release() = held?.let { held = null; listOf(Msg.MouseButton(it, false)) } ?: emptyList()

    companion object {
        const val FULL = 1024

        /** Android's angle from upright and direction as how far it leans right and towards the user, in degrees. */
        fun lean(tilt: Float, orientation: Float): Pair<Int, Int> {
            val r = sin(tilt); val z = cos(tilt)
            fun degrees(v: Float) = Math.toDegrees(atan2(v, z).toDouble()).roundToInt()
            return degrees(sin(-orientation) * r) to degrees(cos(-orientation) * r)
        }

        /** This device has a stylus. */
        fun present() = InputDevice.getDeviceIds().any { InputDevice.getDevice(it)?.supportsSource(InputDevice.SOURCE_STYLUS) == true }
    }
}

/** Reads the stylus from the stream view's events. */
internal class StylusWatch(private val model: StylusModel, private val send: (Msg) -> Unit,
    /** Place on the view to fractions of the picture. */
    private val place: (Float, Float) -> Pair<Float, Float>) {
    /** Near or on the screen now, or a moment ago: a hand rests next to it. */
    fun near(now: Long) = down || now - last < if (holding) STILL_MS else PALM_MS
    private var holding = false
    private var down = false
    private var last = Long.MIN_VALUE / 2

    /** True when it may have gone: [leave] after [GONE_MS] unless [seen] changed. */
    fun see(e: MotionEvent): Boolean {
        val i = (0 until e.pointerCount).firstOrNull { e.getToolType(it) == MotionEvent.TOOL_TYPE_STYLUS || e.getToolType(it) == MotionEvent.TOOL_TYPE_ERASER } ?: return false
        seen++; last = e.eventTime; holding = true
        val mine = e.actionIndex == i
        // With its button held, some Samsung devices number a touch 211 to 214.
        when (e.actionMasked) {
            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN, 211 -> if (mine) down = true
            MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP, 212 -> if (mine) down = false
            MotionEvent.ACTION_CANCEL, 214 -> { down = false; holding = false; model.leave().forEach(send); return false }
        }
        val button = e.isButtonPressed(MotionEvent.BUTTON_STYLUS_PRIMARY) || e.actionMasked in 211..213
        val eraser = e.getToolType(i) == MotionEvent.TOOL_TYPE_ERASER
        fun tell(x: Float, y: Float, pressure: Float, tilt: Float, orientation: Float) {
            val (fx, fy) = place(x, y)
            model.at(fx, fy, down, button, eraser, pressure, StylusModel.lean(tilt, orientation)).forEach(send)
        }
        // What came between two frames, so a quick stroke stays round.
        if (down) for (h in 0 until e.historySize) tell(e.getHistoricalX(i, h), e.getHistoricalY(i, h), e.getHistoricalPressure(i, h),
            e.getHistoricalAxisValue(MotionEvent.AXIS_TILT, i, h), e.getHistoricalOrientation(i, h))
        tell(e.getX(i), e.getY(i), e.getPressure(i), e.getAxisValue(MotionEvent.AXIS_TILT, i), e.getOrientation(i))
        return !down && e.actionMasked != MotionEvent.ACTION_HOVER_MOVE && e.actionMasked != MotionEvent.ACTION_HOVER_ENTER
    }

    /** Counts the stylus's events. */
    var seen = 0; private set
    fun leave() { holding = false; down = false; model.leave().forEach(send) }

    companion object {
        const val GONE_MS = 120L
        private const val PALM_MS = 400L
        /** Without a word from a stylus that didn't say it left, fingers count again. */
        private const val STILL_MS = 2_000L
    }
}
