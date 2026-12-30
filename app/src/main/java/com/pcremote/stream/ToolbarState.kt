package com.pcremote.stream

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

enum class LinkState { GOOD, POOR, RECONNECTING }

/** What the stream overlay shows; the Screen mode updates it. */
class ToolbarState {
    var link by mutableStateOf(LinkState.GOOD)
    var perfText by mutableStateOf("")
    /** Every number of the stream, for the Stats for nerds page. */
    var perfDetails by mutableStateOf("")
    /** Those numbers stay over the stream when the menu closes (saved in settings). */
    var statsPinned by mutableStateOf(false)
    /** Where the stream's delay comes from: each part's name and ms. */
    var delay by mutableStateOf<List<Pair<String, Float>>>(emptyList())
    /** The stream's recent round trips in ms, oldest first: the ping bars in the stats strip. */
    var rttHistory by mutableStateOf<List<Int>>(emptyList())
    var showPerf by mutableStateOf(false)
    var trackpad by mutableStateOf(true)
    var keyboardOpen by mutableStateOf(false)
    var connecting by mutableStateOf<String?>(null)
    var mouseCaptured by mutableStateOf(false)
    var canCaptureMouse by mutableStateOf(true)
    var canPip by mutableStateOf(false)
    var connected by mutableStateOf(false)
    var pcName by mutableStateOf<String?>(null)
    /** The computer's displays (only offered when there are several) and the one being streamed. */
    var displays by mutableStateOf<List<com.pcremote.agent.DisplayInfo>>(emptyList())
    var display by mutableStateOf("")
    /** The size last picked in the menu (0 x 0 = the computer display's own), and whether the old-host notice shows. */
    var sizeW by mutableStateOf(com.pcremote.settings.SettingsModel.DEFAULT_RESOLUTION.first)
    var sizeH by mutableStateOf(com.pcremote.settings.SettingsModel.DEFAULT_RESOLUTION.second)
    /** "Share clipboard" row (saved in settings, default on) and whether host audio is on. */
    var shareClipboard by mutableStateOf(true)
    var audioOn by mutableStateOf(true)
    /** Stream audio muted on this device only; the host keeps playing. */
    var muted by mutableStateOf(false)
    /** The sound goes to a Bluetooth device, and how long the picture waits for it (SettingsModel.matchSoundMs). */
    var bluetoothSound by mutableStateOf(false)
    var matchSoundMs by mutableStateOf(0)
    var resizeNotice by mutableStateOf(false)
    /** Full colour (4:4:4) asked for: the setting, switched from the stream bar. */
    var fullColour by mutableStateOf(false)
    /** Rather a smaller picture than fewer frames: the setting, switched from the stream bar. */
    var smooth by mutableStateOf(false)
    /** The computer's encoder can't keep the frame rate asked for. */
    var hostSlow by mutableStateOf(false)
    /** The computer offers this device a microphone (cap `mic`, and Android can encode Opus). */
    var micOffered by mutableStateOf(false)
    /** Asked for (on) and whether the computer made it ready (live). */
    var micOn by mutableStateOf(false)
    var micLive by mutableStateOf(false)
    /** The computer offers this device a camera (cap `cam`, and the device has one). */
    var camOffered by mutableStateOf(false)
    /** Asked for (on) and whether the computer made it ready (live). */
    var camOn by mutableStateOf(false)
    var camLive by mutableStateOf(false)
    /** The computer lets this device browse its files (cap `fsbrowse`, not a friend's guest stream). */
    var filesOffered by mutableStateOf(false)
    /** The Files sheet is open over the stream (owner, 2026-12-15). */
    var filesOpen by mutableStateOf(false)
    /** Your other computers that are online, then your friends', under the displays. */
    var computers by mutableStateOf<List<OtherComputer>>(emptyList())
    /** "Connecting to Office…" while a switch is on its way. */
    var switching by mutableStateOf<String?>(null)
    /** How this device decodes the stream, as the Quality chip shows it. */
    var decoder by mutableStateOf("auto")
    /** The Codec setting, and whether this device has an HEVC decoder at all. */
    var codec by mutableStateOf("auto")
    var hevcDecoder by mutableStateOf(true)
    /** The running stream's frame rate and bitrate setting (Mb/s, 0 = Automatic), as the Quality menu shows them. */
    var fps by mutableStateOf(com.pcremote.settings.SettingsModel.DEFAULT_FPS)
    var bitrateMbps by mutableStateOf(com.pcremote.settings.SettingsModel.DEFAULT_BITRATE_MBPS)
    var softwareDecoder by mutableStateOf(true)
    /** Stream volume on this device, 0 to 1. */
    var volume by mutableStateOf(1f)
    var sendingLogs by mutableStateOf(false)
    /** What Send logs answered, for the bar's fading line. */
    var logsAnswer by mutableStateOf<String?>(null)
    /** A short line under the stream bar that fades, like "Logs sent". */
    var notice by mutableStateOf<String?>(null)
    /** Full colour turned off or back on: the same fading line, with the palette glyph. */
    var colourNotice by mutableStateOf<String?>(null)
    /** Ctrl+Alt+S hides the Secpar button. */
    var buttonHidden by mutableStateOf(false)
    val bar = KeyboardBarModel()
    /** The phone's keyboard is on screen, and whether it has been since [keyboardOpen]: with a real keyboard attached Android may never show it. */
    var imeShown by mutableStateOf(false)
        private set
    private var imeSeen by mutableStateOf(false)
    /** Goes up each time the phone's keyboard is asked for. */
    var imeAsk by mutableIntStateOf(0)
        private set
    /** Put away by Android's own Back or hide key, with the key row still open. */
    val imeDismissed get() = keyboardOpen && imeSeen && !imeShown

    fun imeChanged(shown: Boolean) { imeShown = shown; if (shown && keyboardOpen) imeSeen = true }
    fun closeKeyboard() { keyboardOpen = false; imeSeen = false }
    fun askIme() { imeAsk++ }
    /** The stream bar's Keyboard button: one tap brings back a keyboard that was put away. */
    fun tapKeyboard() = when {
        !keyboardOpen -> { imeSeen = false; keyboardOpen = true; askIme() }
        imeDismissed -> askIme()
        else -> closeKeyboard()
    }
}

/** A computer the Display menu can move the stream to, with its last round trip in ms. */
data class OtherComputer(val id: String, val name: String, val ping: Int?,
    /** The friend whose computer it is, by username. */
    val friend: String? = null,
    /** It is being connected to; picking it again calls that off. */
    val connecting: Boolean = false)

interface ToolbarActions {
    fun switchComputer(id: String) {}
    fun shortcut(s: Shortcut)
    fun keyboard()
    fun setTrackpad(on: Boolean)
    fun disconnect()
    fun keys(events: List<KeyEvt>)
    fun captureMouse() {}
    fun pictureInPicture() {}
    fun selectDisplay(id: String)
    fun selectSize(w: Int, h: Int) {}
    fun setShareClipboard(on: Boolean) {}
    /** The Audio page body: output device and playback counters. */
    fun audioDetails(): String = ""
    fun copyText(text: String) {}
    fun reopenAudio() {}
    fun setMuted(on: Boolean) {}
    fun setMic(on: Boolean) {}
    fun setCam(on: Boolean) {}
    /** The microphones and cameras this device can send, and the one in use (see stream2/Sources.kt). */
    fun micSources(): List<com.pcremote.stream2.Source> = emptyList()
    fun camSources(): List<com.pcremote.stream2.Source> = emptyList()
    fun micSource(): String = ""
    fun camSource(): String = ""
    /** A source picked in the stream bar: saved, and a running capture moves to it at once. */
    fun pickMic(id: String) {}
    fun pickCam(id: String) {}
    /** Full colour (4:4:4) on or off for the running stream. */
    fun setFullColour(on: Boolean) {}
    /** Rather a smaller picture than fewer frames, or the other way round. */
    fun setSmooth(on: Boolean) {}
    /** The decoder for the running stream: "auto", "software" or "hardware". The stream is asked for again. */
    fun setDecoder(preference: String) {}
    /** The video format for the running stream: "auto", "hevc" or "h264". The stream is asked for again. */
    fun setCodec(choice: String) {}
    /** Frame rate and bitrate (Mb/s, 0 = Automatic) for the running stream. */
    fun setRate(fps: Int, bitrateMbps: Int) {}
    fun setVolume(v: Float) {}
    /** How long the picture waits for Bluetooth sound: 0 is off (SettingsModel.matchSoundMs). */
    fun setMatchSound(ms: Int) {}
    fun setStatsPinned(on: Boolean) {}
}
