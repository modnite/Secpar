package com.pcremote.settings

import android.content.Context
import android.preference.PreferenceManager
import com.pcremote.agent.KeyValue

enum class ThemeChoice { SYSTEM, DARK, OLED, LIGHT }

/** The accent colour, as on the desktop (Settings, General, Appearance). */
enum class AccentChoice { MINT, BLUE, VIOLET, PINK, ORANGE, CYAN, LIME, GOLD, RED, CUSTOM }

/** App preferences, all stored as strings so the model is testable over a plain [KeyValue]. */
class SettingsModel(private val kv: KeyValue) {
    private fun float(key: String, def: Float) = kv.get(key)?.toFloatOrNull() ?: def
    private fun bool(key: String, def: Boolean) = kv.get(key)?.toBooleanStrictOrNull() ?: def

    var theme: ThemeChoice
        get() = kv.get(K_THEME)?.let { v -> ThemeChoice.entries.firstOrNull { it.name.equals(v, true) } } ?: ThemeChoice.DARK
        set(v) = kv.put(K_THEME, v.name.lowercase())
    var accent: AccentChoice
        get() = kv.get(K_ACCENT)?.let { v -> AccentChoice.entries.firstOrNull { it.name.equals(v, true) } } ?: AccentChoice.MINT
        set(v) = kv.put(K_ACCENT, v.name.lowercase())
    /** The colour picked for the Custom accent, as opaque ARGB. Mint until one is picked. */
    var accentCustom: Long
        get() = kv.get(K_ACCENT_CUSTOM)?.removePrefix("#")?.takeIf { it.length == 6 }?.toLongOrNull(16)?.let { it or 0xFF000000 } ?: 0xFF0AFFB6
        set(v) = kv.put(K_ACCENT_CUSTOM, "#%06x".format(v and 0xFFFFFF))

    /** Send copies that a password manager marked as sensitive too; default off. */
    var shareCopiedPasswords: Boolean
        get() = bool(K_SHARE_COPIED_PASSWORDS, false)
        set(v) = kv.put(K_SHARE_COPIED_PASSWORDS, v.toString())

    /** Share the text clipboard with the computer. Menu row "Share clipboard"; default on. */
    var shareClipboard: Boolean
        get() = bool(K_SHARE_CLIPBOARD, true)
        set(v) = kv.put(K_SHARE_CLIPBOARD, v.toString())

    /** Play the host's audio. Default on. */
    var playHostAudio: Boolean
        get() = bool(K_PLAY_AUDIO, true)
        set(v) = kv.put(K_PLAY_AUDIO, v.toString())

    /** Stream resolution as width to height; 0 to 0 is the host's own size. Default 1280 x 720. */
    var resolution: Pair<Int, Int>
        get() = kv.get(K_RESOLUTION)?.let(::parseResolution)?.takeIf { it in com.pcremote.stream2.STREAM_SIZES } ?: DEFAULT_RESOLUTION
        set(v) { if (v in com.pcremote.stream2.STREAM_SIZES) kv.put(K_RESOLUTION, "${v.first}x${v.second}") }

    /** Frames per second to ask for. One of [FRAME_RATES]; default 60. */
    var frameRate: Int
        get() = kv.get(K_FPS)?.toIntOrNull()?.takeIf { it in FRAME_RATES } ?: DEFAULT_FPS
        set(v) { if (v in FRAME_RATES) kv.put(K_FPS, v.toString()) }

    /** Bitrate limit in Mbps. One of [BITRATES_MBPS]; 0, the default, is Automatic. */
    var bitrateMbps: Int
        get() = kv.get(K_BITRATE)?.toIntOrNull()?.takeIf { it in BITRATES_MBPS } ?: DEFAULT_BITRATE_MBPS
        set(v) { if (v in BITRATES_MBPS) kv.put(K_BITRATE, v.toString()) }

    /** How this device decodes the stream: "auto", "software" or "hardware". */
    var decoder: String
        get() = kv.get("pcremote_decoder")?.takeIf { it in listOf("auto", "software", "hardware") } ?: "auto"
        set(v) = kv.put("pcremote_decoder", v)

    /** The video format to ask for: "auto", "hevc" or "h264". Picking HEVC gives it another try after a failure. */
    var codec: String
        get() = kv.get("pcremote_codec")?.takeIf { c -> CODECS.any { it.first == c } } ?: "auto"
        set(v) { kv.put("pcremote_codec", v); if (v == "hevc") kv.put("pcremote_codec_failed", "") }

    /** The codec this device failed to decode with this version of the app, or null. An update tries it again. */
    fun failedCodec(version: Int): String? = kv.get("pcremote_codec_failed")?.takeIf { it.startsWith("$version:") }?.substringAfter(':')
    fun codecFailed(codec: String, version: Int) = kv.put("pcremote_codec_failed", "$version:$codec")

    /** Ask for 4:4:4 colour: sharper coloured text, about twice the video to send. */
    var fullColour: Boolean
        get() = bool("pcremote_full_colour", false)
        set(v) = kv.put("pcremote_full_colour", v.toString())

    /** Rather a smaller picture than fewer frames, on a computer whose encoder is too slow for both. */
    var smooth: Boolean
        get() = bool("pcremote_smooth", false)
        set(v) = kv.put("pcremote_smooth", v.toString())

    /** Show each picture as soon as it is decoded instead of at an even pace. */
    var fastestFrames: Boolean
        get() = bool("pcremote_fastest_frames", false)
        set(v) = kv.put("pcremote_fastest_frames", v.toString())

    /** Two fingers scroll in parts of a wheel step. Off for programs that take each message as a whole one. */
    var smoothScroll: Boolean
        get() = bool("pcremote_smooth_scroll", true)
        set(v) = kv.put("pcremote_smooth_scroll", v.toString())

    /** A stylus reaches the computer as a pen, not as the mouse. */
    var stylusPen: Boolean
        get() = bool("pcremote_stylus_pen", true)
        set(v) = kv.put("pcremote_stylus_pen", v.toString())

    /** Music on this device pauses while the computer plays sound. */
    var pauseOtherSound: Boolean
        get() = bool("pcremote_pause_other_sound", false)
        set(v) = kv.put("pcremote_pause_other_sound", v.toString())

    /** How long the picture waits for Bluetooth sound, in ms: 0 is off, [SOUND_AUTO] measures it. */
    var matchSoundMs: Int
        get() = kv.get("pcremote_match_sound")?.toIntOrNull()?.takeIf { it == SOUND_AUTO || it in 0..400 } ?: 0
        set(v) = kv.put("pcremote_match_sound", v.toString())

    /** Sizes at which 4:4:4 failed on this device with this version of the app. Turning it on by hand tries again. */
    fun fullColourFailedAt(w: Int, h: Int, version: Int) =
        kv.get("pcremote_full_colour_failed")?.split(' ')?.let { "$version:${w}x$h" in it } == true
    fun fullColourFailed(w: Int, h: Int, version: Int) {
        if (fullColourFailedAt(w, h, version)) return
        kv.put("pcremote_full_colour_failed", (kv.get("pcremote_full_colour_failed").orEmpty().split(' ').filter { it.startsWith("$version:") } + "$version:${w}x$h").joinToString(" "))
    }
    fun fullColourRetry() = kv.put("pcremote_full_colour_failed", "")

    /** Stats for nerds stays over the stream, whatever else is tapped. */
    var statsPinned: Boolean
        get() = bool("pcremote_stats_pinned", false)
        set(v) = kv.put("pcremote_stats_pinned", v.toString())

    /** General: send the logs to the developer by themselves after each stream. Opt-in, off by default. */
    var sendSessionLogs: Boolean
        get() = bool(K_SESSION_LOGS, false)
        set(v) = kv.put(K_SESSION_LOGS, v.toString())

    /** What controllers appear as on the host: one of [PadKinds.ALL]. */
    var padKind: String
        get() = kv.get(K_PAD_KIND)?.takeIf { k -> PadKinds.ALL.any { it.first == k } } ?: "x360"
        set(v) { if (PadKinds.ALL.any { it.first == v }) { kv.put(K_PAD_KIND, v); PadKinds.current = v } }

    var haptics: Boolean
        get() = bool(K_HAPTICS, true)
        set(v) = kv.put(K_HAPTICS, v.toString())

    var naturalScroll: Boolean
        get() = bool(K_NATURAL, false)
        set(v) = kv.put(K_NATURAL, v.toString())

    /** Over the picture, a standard host cursor (text, hand, resize arrows) shows as this device's own. */
    var deviceCursors: Boolean
        get() = bool(K_DEVICE_CURSORS, false)
        set(v) = kv.put(K_DEVICE_CURSORS, v.toString())

    /** The microphone and camera sent to the host: ids from MicSources and CamSources; empty is automatic. */
    var micSource: String
        get() = kv.get("pcremote_mic_source").orEmpty()
        set(v) = kv.put("pcremote_mic_source", v)

    var camSource: String
        get() = kv.get("pcremote_cam_source").orEmpty()
        set(v) = kv.put("pcremote_cam_source", v)

    /** The height of the camera's picture on the host, 720 or 1080. */
    var camHeight: Int
        get() = if (kv.get("pcremote_cam_height") == "1080") 1080 else 720
        set(v) = kv.put("pcremote_cam_height", v.toString())

    var pointerSpeed: Float
        get() = float(K_POINTER, 1f)
        set(v) = kv.put(K_POINTER, v.coerceIn(0.5f, 3f).toString())

    var captureShortcut: com.pcremote.stream2.CaptureShortcut
        // Ctrl+Alt+Shift+Z was saved under an older name.
        get() = kv.get("secpar_capture_shortcut")?.let { value -> if (value == "MOONLIGHT") "CTRL_ALT_SHIFT_Z" else value }
            ?.let { value -> com.pcremote.stream2.CaptureShortcut.entries.firstOrNull { it.name == value } }
            ?: com.pcremote.stream2.CaptureShortcut.CTRL_ALT_E
        set(value) = kv.put("secpar_capture_shortcut", value.name)

    /** Modifiers of the stream's own chords (disconnect, hide the button), as the desktop's "Escape keys". */
    var escapeKeys: com.pcremote.stream2.EscapeKeys
        get() = kv.get("secpar_escape_keys")?.let { v -> com.pcremote.stream2.EscapeKeys.entries.firstOrNull { it.name == v } }
            ?: com.pcremote.stream2.EscapeKeys.CTRL_ALT
        set(value) = kv.put("secpar_escape_keys", value.name)

    var gyroSensitivity: Float
        get() = float(K_GYRO, 1f)
        set(v) = kv.put(K_GYRO, v.coerceIn(0.25f, 3f).toString())

    companion object {
        const val SOUND_AUTO = -1
        /** The Codec setting, here and in the stream bar. */
        val CODECS = listOf("auto" to "Automatic", "hevc" to "HEVC", "h264" to "H.264")
        const val K_THEME = "pcremote_theme"
        const val K_ACCENT = "pcremote_accent"
        const val K_ACCENT_CUSTOM = "pcremote_accent_custom"
        const val K_SHARE_COPIED_PASSWORDS = "pcremote_share_copied_passwords"
        const val K_SHARE_CLIPBOARD = "pcremote_share_clipboard"
        const val K_PLAY_AUDIO = "pcremote_play_audio"
        const val K_RESOLUTION = "pcremote_resolution"
        const val K_FPS = "pcremote_frame_rate"
        const val K_BITRATE = "pcremote_bitrate_mbps"
        val DEFAULT_RESOLUTION = 1280 to 720
        val FRAME_RATES = listOf(60, 90, 120)
        const val DEFAULT_FPS = 60
        /** 0 is Automatic: a ceiling from the size and frame rate, which the host lowers on a poor link. */
        val BITRATES_MBPS = listOf(0, 5, 10, 20, 30, 50, 80)
        const val DEFAULT_BITRATE_MBPS = 0
        /** A mobile-data link is capped at this bitrate whatever the setting says. */
        const val CELLULAR_CAP_MBPS = 8

        /** Automatic bitrate, as on the desktop: about 20 Mb/s for 1080p at 60, scaled by pixels and frame rate. */
        fun autoKbps(w: Int, h: Int, fps: Int): Int {
            val pixels = if (w == 0) 2560.0 * 1440.0 else w.toDouble() * h
            val kbps = 20000.0 * pixels / (1920.0 * 1080.0) * Math.pow(maxOf(fps, 30) / 60.0, 0.7)
            return Math.round(kbps).toInt().coerceIn(5000, 100000)
        }

        /** Bitrate to request in kbps: the setting (or Automatic's ceiling), held to the cap on mobile data. */
        fun requestKbps(limitMbps: Int, cellular: Boolean, w: Int = 1920, h: Int = 1080, fps: Int = 60): Int {
            val kbps = if (limitMbps == 0) autoKbps(w, h, fps) else limitMbps * 1000
            return if (cellular) minOf(kbps, CELLULAR_CAP_MBPS * 1000) else kbps
        }

        internal fun parseResolution(v: String): Pair<Int, Int>? {
            val p = v.split('x')
            if (p.size != 2) return null
            val w = p[0].toIntOrNull() ?: return null
            val h = p[1].toIntOrNull() ?: return null
            return w to h
        }
        const val K_HAPTICS = "pcremote_haptics_s"
        const val K_PAD_KIND = "pcremote_pad_kind"
        const val K_NATURAL = "pcremote_natural_scroll"
        const val K_POINTER = "pcremote_pointer_speed"
        const val K_DEVICE_CURSORS = "pcremote_device_cursors"
        const val K_GYRO = "pcremote_gyro_sensitivity"
        const val K_SESSION_LOGS = "pcremote_send_session_logs"

        fun get(ctx: Context) = SettingsModel(prefsKv(ctx))
    }
}

/** Controller kinds a host may offer. Hosts that cannot create the chosen one use Xbox 360. */
object PadKinds {
    val ALL = listOf("x360" to "Xbox 360", "ds4" to "DualShock 4", "dualsense" to "DualSense")
    /** The saved choice, read when a connection comes online. */
    @Volatile var current = "x360"
    fun label(kind: String) = ALL.firstOrNull { it.first == kind }?.second ?: "Xbox 360"
}

object ScrollMapper {
    fun map(dy: Int, natural: Boolean) = if (natural) -dy else dy
}

/** Default SharedPreferences as a [KeyValue] (string values only). */
fun prefsKv(ctx: Context): KeyValue {
    @Suppress("DEPRECATION")
    val prefs = PreferenceManager.getDefaultSharedPreferences(ctx.applicationContext)
    return object : KeyValue {
        override fun get(key: String) = runCatching { prefs.getString(key, null) }.getOrNull()
        override fun put(key: String, value: String?) { prefs.edit().putString(key, value).apply() }
    }
}
