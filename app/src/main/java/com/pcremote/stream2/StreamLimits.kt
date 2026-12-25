package com.pcremote.stream2

import com.pcremote.settings.SettingsModel

/**
 * How far a hot device steps the stream down, 0 to [MAX]. Android slows the chips itself soon after
 * "severe", and the picture stutters then. Waits a minute between steps, both ways.
 */
class HeatSteps {
    var steps = 0; private set
    private var changedMs = 0L
    private var coolSinceMs: Long? = null

    /** The system's thermal status now. True when [steps] changed. */
    fun update(status: Int, nowMs: Long): Boolean {
        val cool = status <= LIGHT
        coolSinceMs = if (cool) coolSinceMs ?: nowMs else null
        val next = when {
            status >= SEVERE && steps < MAX && (steps == 0 || nowMs - changedMs >= WAIT_MS) -> steps + 1
            cool && steps > 0 && nowMs - maxOf(coolSinceMs ?: nowMs, changedMs) >= WAIT_MS -> steps - 1
            else -> return false
        }
        steps = next; changedMs = nowMs
        return true
    }

    /** Picked by hand while hot: that stands, and the heat gets its minute before it steps in again. */
    fun picked(nowMs: Long) { if (steps > 0) { steps = 0; changedMs = nowMs; heldUntilMs = nowMs + WAIT_MS } }
    private var heldUntilMs = 0L
    fun held(nowMs: Long) = nowMs < heldUntilMs

    companion object {
        const val MAX = 2
        const val WAIT_MS = 60_000L
        /** PowerManager.THERMAL_STATUS_LIGHT and THERMAL_STATUS_SEVERE. */
        const val LIGHT = 1
        const val SEVERE = 3

        /** [r] with [steps] less work: first 60 frames a second, then one size smaller. [shownH] is the picture's height now, for the host's own size. */
        fun cooler(r: StreamRequest, steps: Int, shownH: Int): StreamRequest {
            var out = r
            repeat(steps) {
                val h = if (out.h == 0) shownH else out.h
                out = if (out.fps > 60) out.copy(fps = 60) else {
                    val (w, smaller) = STREAM_SIZES.firstOrNull { it.second in 720 until h } ?: return@repeat
                    out.copy(w = w, h = smaller)
                }
                out = out.copy(maxKbps = minOf(out.maxKbps, SettingsModel.autoKbps(out.w, if (out.h == 0) shownH else out.h, out.fps)))
            }
            return out
        }
    }
}

/** The stream that ended because the device was locked or a call came up, to go back to when the app is opened soon after. */
object StreamReturn {
    private var route: String? = null
    private var atMs = 0L
    fun hidden(id: String, nowMs: Long) { route = id; atMs = nowMs }
    /** Gives the stream once. */
    fun take(nowMs: Long): String? = route?.takeIf { nowMs - atMs < KEEP_MS }.also { route = null }
    private const val KEEP_MS = 5 * 60_000L
}

/** A display mode: its id, size and refresh rate. */
data class ScreenMode(val id: Int, val w: Int, val h: Int, val hz: Float)

/**
 * The mode to ask the display for, or 0 to leave it alone. Phones may stay at 60 Hz although the video
 * says it has more frames. Never another size: that would blank the screen.
 */
fun screenModeFor(fps: Int, now: ScreenMode, all: List<ScreenMode>): Int {
    if (fps <= 60 || now.hz >= fps - 1) return 0
    val same = all.filter { it.w == now.w && it.h == now.h && it.hz > now.hz + 1 }
    return (same.filter { it.hz >= fps - 1 }.minByOrNull { it.hz } ?: same.maxByOrNull { it.hz })?.id ?: 0
}
