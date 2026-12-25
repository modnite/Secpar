package com.pcremote.stream2

import android.view.KeyEvent
import java.util.Locale

/** Sizes the stream menu offers; 0x0 is the PC display's own size. */
val STREAM_SIZES: List<Pair<Int, Int>> = listOf(0 to 0, 3840 to 2160, 2560 to 1440, 1920 to 1080, 1280 to 720, 854 to 480)

/** The short name the desktop uses too: 480p to 4K, and Native for the host's own size. */
fun sizeLabel(w: Int, h: Int) = if (w == 0) "Native" else if (h >= 2160) "4K" else "${h}p"

const val RESIZE_UNSUPPORTED = "Update Secpar on that computer to change this"

/** The stream bar's short line, as on the desktop: "720p60 · 18 Mb/s · Direct". */
fun compactText(s: StripStats): String {
    val parts = mutableListOf("${s.h}p${s.fps}", String.format(Locale.ROOT, "%.0f Mb/s", s.kbps / 1000f))
    if (s.status.isNotEmpty()) parts += s.status
    return parts.joinToString(" · ")
}

/** What the top strip shows when stats are on; parts without a value are left out. */
data class StripStats(
    val w: Int, val h: Int, val fps: Int, val status: String,
    val rttMs: Int, val kbps: Int, val receivedFps: Int, val decoder: String,
    val decodedFps: Float = -1f, val drawnFps: Float = -1f, val fullColour: Boolean = false,
    /** Packet loss in percent, host to here and here to host; negative when not known. */
    val downLossPct: Float = -1f, val upLossPct: Float = -1f,
    /** What holds the picture back on the host, as in `stream.ready`. */
    val hostEncoder: String? = null,
)

fun stripText(s: StripStats): String {
    val parts = mutableListOf("${s.w} × ${s.h}", "${s.fps} fps", s.status)
    parts += String.format(Locale.ROOT, "%.1f Mbps", s.kbps / 1000f)
    parts += String.format(Locale.ROOT, "%.1f received fps", s.receivedFps.toFloat())
    if (s.decoder.isNotEmpty()) {
        // As the desktop strip: decoded against drawn shows frames the screen never got.
        val decoder = if (s.fullColour) "${s.decoder} · 4:4:4" else s.decoder
        parts += if (s.decodedFps >= 0) String.format(Locale.ROOT, "%.0f decoded · %.0f drawn fps   ·   %s", s.decodedFps, s.drawnFps, decoder) else decoder
    }
    when (s.hostEncoder) { "slow" -> parts += "Host encoder limit"; "software" -> parts += "Software encoder" }
    lossText(s.downLossPct, s.upLossPct)?.let { parts += it }
    return parts.joinToString("   ·   ")
}

/** As the desktop: "Loss 0.4% down, 0.0% up"; hosts before 4.3.2 don't count the way up. */
fun lossText(down: Float, up: Float): String? = when {
    down < 0 -> null
    up < 0 -> String.format(Locale.ROOT, "Loss %.1f%% down", down)
    else -> String.format(Locale.ROOT, "Loss %.1f%% down, %.1f%% up", down, up)
}

/**
 * A size was asked for and the host has not answered with a new `stream.ready` yet. An older host
 * ignores `stream.size`, so after [NOTICE_AFTER_MS] the strip says so, until [GIVE_UP_MS].
 */
class ResizeWait {
    private var askedAt = -1L

    fun asked(nowMs: Long) { askedAt = nowMs }
    /** Any `stream.ready` ends the wait. */
    fun answered() { askedAt = -1L }
    val waiting get() = askedAt >= 0

    fun showNotice(nowMs: Long): Boolean = askedAt >= 0 && nowMs - askedAt in NOTICE_AFTER_MS..GIVE_UP_MS

    /** Delay until the notice appears or goes away, or null when nothing is pending. */
    fun nextChangeMs(nowMs: Long): Long? = if (askedAt < 0) null else when {
        nowMs - askedAt < NOTICE_AFTER_MS -> askedAt + NOTICE_AFTER_MS - nowMs
        nowMs - askedAt <= GIVE_UP_MS -> askedAt + GIVE_UP_MS - nowMs + 1
        else -> { askedAt = -1L; null }
    }

    companion object {
        const val NOTICE_AFTER_MS = 2_500L
        const val GIVE_UP_MS = 8_500L // notice shows about 6 s
    }
}

/** Hardware keyboard chords the stream screen keeps for itself (never sent to the PC). */
enum class StreamChord { DISCONNECT, TOGGLE_BUTTON }

/** The modifiers of the stream's own chords, the same three choices as the desktop's "Escape keys". */
enum class EscapeKeys(val label: String, private val alt: Boolean, private val shift: Boolean) {
    CTRL_ALT("Ctrl+Alt", true, false), CTRL_SHIFT("Ctrl+Shift", false, true), CTRL_ALT_SHIFT("Ctrl+Alt+Shift", true, true);
    /** Exactly these modifiers must be down, as on the desktop. */
    fun matches(ctrl: Boolean, alt: Boolean, shift: Boolean) = ctrl && alt == this.alt && shift == this.shift
    fun chord(letter: Char) = "$label+$letter"
}

object StreamChords {
    /** Escape keys + Q disconnects; + S hides or shows the Secpar button. */
    fun match(keyCode: Int, ctrl: Boolean, alt: Boolean, shift: Boolean = false, keys: EscapeKeys = EscapeKeys.CTRL_ALT): StreamChord? {
        if (!keys.matches(ctrl, alt, shift)) return null
        return when (keyCode) {
            KeyEvent.KEYCODE_Q -> StreamChord.DISCONNECT
            KeyEvent.KEYCODE_S -> StreamChord.TOGGLE_BUTTON
            else -> null
        }
    }
}
