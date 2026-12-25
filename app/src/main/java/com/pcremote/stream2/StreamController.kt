package com.pcremote.stream2

import com.pcremote.agent.Msg
import com.pcremote.prs.CodecPicker
import com.pcremote.prs.Stats
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch

/** A running receive → decode → render chain for one `stream.ready`. */
interface Pipeline {
    val stats: StateFlow<Stats>
    /** This stream's format has been decoded here: a failure now is a moment's trouble, not the format. */
    val played: Boolean get() = false
    fun sendInput(m: Msg)
    /** Same session, new size (the host stepped resolution). */
    fun reconfigure(ready: Msg.StreamReady)
    fun close()
}

sealed interface StreamUi {
    data object Connecting : StreamUi
    data class Streaming(val codec: String, val w: Int, val h: Int, val fps: Int = 0, val hostEncoder: String? = null) : StreamUi
    data class Failed(val code: String, val msg: String) : StreamUi
}

data class StreamRequest(val w: Int, val h: Int, val fps: Int, val maxKbps: Int, val audio: Boolean = true, val display: String = "", val fullColour: Boolean = false, val smooth: Boolean = false)

/**
 * Drives one Screen session over the agent: `stream.start` → `stream.ready` → pipeline; follows
 * resolution changes; falls back to the next codec if the decoder can't take the stream.
 */
class StreamController(
    private val scope: CoroutineScope,
    private val send: (Msg) -> Boolean,
    private val incoming: Flow<Msg>,
    /** Builds the pipeline; `onDecoderFailed` must be called if the chosen codec can't be decoded. */
    private val pipelines: (ready: Msg.StreamReady, onDecoderFailed: () -> Unit) -> Pipeline,
    private var codecs: List<String>,
    private val timeoutMs: Long = 8_000,
    /** Called before every `stream.start`: opens a fresh socket and returns its candidates. */
    private val prepare: suspend () -> List<String> = { emptyList() },
    /** The public address known so far when the host takes one later, null when it doesn't. */
    private val late: () -> List<String>? = { null },
    /** Whether the host changes a running stream's rate and colour (`liverate`). */
    private val live: () -> Boolean = { false },
) {
    private val _ui = MutableStateFlow<StreamUi>(StreamUi.Connecting)
    val ui: StateFlow<StreamUi> = _ui
    @Volatile var pipeline: Pipeline? = null; private set
    private var session: Long? = null
    /** The running stream's format now: a host whose HEVC encoder breaks goes on in H.264 in the same session. */
    private var codec = ""
    /** A format asked for a second time after its decoder stopped mid-stream. */
    private var triedAgain: String? = null
    /** A `stream.start` went out since the last stop: a `stream.ready` before that is for the stream just stopped. */
    private var asked = false
    private var request: StreamRequest? = null
    private var listen: Job? = null
    private var timeout: Job? = null
    /** Whether the last `stream.ready` since full colour was asked for carried it. */
    private var colourShown: Boolean? = null
    /** The host refused a live change once: ask for the stream again instead. */
    private var liveRefused = false
    /** Full colour asked for and turned off or back on by the host: a short line to show. */
    @Volatile var onColourNotice: (String) -> Unit = {}

    /**
     * Asks for the same stream in normal colour: full colour asked more of this device than it can
     * give at this size (a Chromecast decodes 1080p full colour at about 42 frames a second).
     */
    fun dropFullColour(): Boolean {
        val r = request ?: return false
        if (!r.fullColour) return false
        request = r.copy(fullColour = false); colourShown = null
        change()
        return true
    }

    fun start(r: StreamRequest) {
        request = r; colourShown = null
        if (listen == null) listen = scope.launch { incoming.collect(::onMsg) }
        ask()
    }

    private fun ask() {
        val r = request ?: return
        asked = false
        if (listen == null) return // stopped: the next start asks
        if (codecs.isEmpty()) { _ui.value = StreamUi.Failed("no_decoder", ""); return }
        _ui.value = StreamUi.Connecting
        // the agent may still be (re)connecting: keep asking until it answers or we time out
        timeout?.cancel()
        timeout = scope.launch {
            val cands = prepare()
            repeat(maxOf(1, (timeoutMs / ASK_EVERY_MS).toInt())) {
                val known = late()
                asked = true
                send(Msg.StreamStart(r.w, r.h, r.fps, codecs, r.maxKbps, r.audio, cands + known.orEmpty(), r.display, known != null, if (r.fullColour) "444" else "", r.smooth))
                delay(ASK_EVERY_MS)
                if (session != null) return@launch
            }
            if (session == null) _ui.value = StreamUi.Failed("timeout", "")
        }
    }

    private fun onMsg(m: Msg) {
        when (m) {
            is Msg.StreamReady -> {
                if (!asked) return
                timeout?.cancel()
                val p = pipeline
                codec = m.codec
                if (p != null && m.session == session) p.reconfigure(m)
                else {
                    p?.close()
                    session = m.session
                    pipeline = pipelines(m) { scope.launch { decoderFailed(m.session) } }
                }
                _ui.value = StreamUi.Streaming(m.codec, m.w, m.h, m.fps, m.encoder)
                if (request?.fullColour == true) {
                    val got = m.chroma == "444"
                    colourNotice(colourShown, got, m.colour)?.let { onColourNotice(it) }
                    colourShown = got
                }
            }
            is Msg.Error -> if (m.of == "stream.rate") { liveRefused = true; change() }
            is Msg.StreamError -> if (_ui.value !is StreamUi.Streaming || m.code != "busy") {
                timeout?.cancel(); teardown(); _ui.value = StreamUi.Failed(m.code, m.msg)
            }
            else -> Unit
        }
    }

    /** Asked when a stream's decoder never started: true when another stream made room, and the same format is worth another try. */
    var roomMade: () -> Boolean = { false }

    private fun decoderFailed(of: Long) {
        if (of != session) return // stopped or replaced since
        val played = pipeline?.played == true
        val again = (played && triedAgain != codec) || (!played && roomMade())
        teardown()
        send(Msg.StreamStop)
        // It worked until now (another app took the decoder, say): once more before giving the format up.
        if (again) triedAgain = codec else codecs = CodecPicker.fallback(codecs, codec)
        ask()
    }

    /** Not one packet of the stream arrived. */
    fun unanswered() {
        timeout?.cancel(); teardown(); send(Msg.StreamStop)
        _ui.value = StreamUi.Failed("timeout", "")
    }

    fun sendInput(m: Msg) { pipeline?.sendInput(m) }

    /** Switches the running stream to another display; later restarts (codec fallback, retry) keep it. */
    fun selectDisplay(id: String) {
        request = request?.copy(display = id)
        send(Msg.StreamDisplay(id))
    }

    /**
     * The picked rate and colour on the running stream; the host answers with a `stream.ready` for the
     * same session. A host that can't gets the stream stopped and asked for again.
     */
    private fun change() {
        val r = request ?: return
        if (session != null && !liveRefused && live() &&
            send(Msg.StreamRate(r.fps, r.maxKbps, if (r.fullColour) "444" else "", r.smooth))) return
        timeout?.cancel(); teardown(); send(Msg.StreamStop)
        ask()
    }

    /** Full colour (4:4:4) or normal colour, from the stream bar. */
    fun setFullColour(on: Boolean): Boolean {
        val r = request ?: return false
        if (r.fullColour == on) return false
        request = r.copy(fullColour = on); colourShown = null
        change()
        return true
    }

    /** Rather a smaller picture than fewer frames, from the stream bar. */
    fun setSmooth(on: Boolean): Boolean {
        val r = request ?: return false
        if (r.smooth == on) return false
        request = r.copy(smooth = on)
        change()
        return true
    }

    /** The formats to ask for from now on, best first; the stream is asked for again when that changes it. */
    fun setCodecs(list: List<String>): Boolean {
        val shown = (_ui.value as? StreamUi.Streaming)?.codec
        val same = codecs == list || (list.size == 1 && list[0] == shown)
        codecs = list; triedAgain = null
        return if (same) false else restart()
    }

    /** The same stream asked for again, so a new decoder takes it from the first keyframe. */
    fun restart(): Boolean {
        request ?: return false
        timeout?.cancel(); teardown(); send(Msg.StreamStop)
        ask()
        return true
    }

    /** Asks the host to resize the running stream; it answers with a new `stream.ready`, no reconnect. */
    fun selectSize(w: Int, h: Int) { request = request?.copy(w = w, h = h); send(Msg.StreamSize(w, h)) }

    /** Another frame rate and bitrate ceiling, from the stream bar. */
    fun setRate(fps: Int, maxKbps: Int): Boolean {
        val r = request ?: return false
        if (r.fps == fps && r.maxKbps == maxKbps) return false
        request = r.copy(fps = fps, maxKbps = maxKbps)
        change()
        return true
    }

    /** What the stream may use for now, whatever is set: mobile data and heat lower it. True when that changed something. */
    fun limit(w: Int, h: Int, fps: Int, maxKbps: Int): Boolean {
        val r = request ?: return false
        val sized = r.w != w || r.h != h
        if (sized) selectSize(w, h)
        return setRate(fps, maxKbps) || sized
    }

    fun stop() {
        timeout?.cancel(); listen?.cancel(); listen = null
        if (pipeline != null || session != null) send(Msg.StreamStop)
        teardown()
        _ui.value = StreamUi.Connecting // nothing is streaming: the bar must not say so over the last picture
    }

    private companion object { const val ASK_EVERY_MS = 1_500L }

    private fun teardown() { pipeline?.close(); pipeline = null; session = null }
}

/**
 * The line to show when a `stream.ready` changes full colour that was asked for: off (with the
 * host's reason) on the first ready or after it was on, back on after it was off.
 */
internal fun colourNotice(before: Boolean?, now: Boolean, why: String?): String? = when {
    before == false && now -> "Full colour on"
    before != false && !now -> when (why) {
        "bitrate" -> "Full colour off · bitrate too low"
        "encoder" -> "Full colour off · host encoder too slow"
        "size" -> "Full colour off · resolution too high"
        else -> "Full colour off"
    }
    else -> null
}
