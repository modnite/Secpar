package com.pcremote.prs

/** A complete encoded video frame, ready for the decoder. */
class Frame(val id: Int, val header: FrameHeader, val data: ByteArray, val receivedUs: Long, val firstUs: Long = receivedUs) {
    /** Decode it but keep the last picture on screen: a lost frame left its moving parts broken
     *  and the refresh sweep that heals them hasn't finished yet. */
    var conceal = false
}

/** Frames until the picture is whole again, from a recovery point SEI in this access unit (the
 *  mark on the first frame of a gradual refresh sweep); null without one. Mirrors the desktop's
 *  `secpar_stream::frame::recovery_frames`. */
fun recoveryFrames(codec: Int, data: ByteArray): Int? {
    var i = 0
    while (i + 3 <= data.size) {
        if (data[i].toInt() != 0 || data[i + 1].toInt() != 0 || data[i + 2].toInt() != 1) { i++; continue }
        val start = i + 3
        var end = start
        while (end + 3 <= data.size && !(data[end].toInt() == 0 && data[end + 1].toInt() == 0 && data[end + 2].toInt() == 1)) end++
        if (end + 3 > data.size) end = data.size
        i = end
        if (start >= end) continue
        val b0 = data[start].toInt() and 0xff
        var p = when {
            codec == 1 && b0 and 0x1f == 6 -> start + 1
            codec == 2 && (b0 shr 1) and 0x3f == 39 && end - start > 2 -> start + 2
            else -> continue
        }
        while (p < end) {
            var kind = 0; while (p < end) { val v = data[p++].toInt() and 0xff; kind += v; if (v != 0xff) break }
            var size = 0; while (p < end) { val v = data[p++].toInt() and 0xff; size += v; if (v != 0xff) break }
            if (p >= end) break
            if (kind == 6) {
                val count = expGolomb(data, p, minOf(end, p + size)) ?: return null
                return if (codec == 2) (if (count % 2 == 1) (count + 1) / 2 else 0) else count
            }
            p += size
            if (p >= end || (data[p].toInt() and 0xff) == 0x80) break
        }
    }
    return null
}

private fun expGolomb(b: ByteArray, from: Int, to: Int): Int? {
    fun bit(i: Int): Int? { val at = from + i / 8; return if (at < to) (b[at].toInt() shr (7 - i % 8)) and 1 else null }
    var zeros = 0
    while ((bit(zeros) ?: return null) == 0) { zeros++; if (zeros > 30) return null }
    var v = 1L
    for (k in 0 until zeros) v = (v shl 1) or (bit(zeros + 1 + k) ?: return null).toLong()
    return (v - 1).toInt()
}

/**
 * Collects VIDEO/FEC shards into frames, in order. A frame FEC can't rebuild is asked for again
 * ([onNack]: the frame id and the missing fragment indices) once a later frame shows the gap, and
 * once more about a round trip later; later frames wait behind it. Only when the repair window
 * passes is it dropped; then non-key frames are held back (they would decode into smears) and a
 * keyframe is requested, at most once per [idrGapUs], until one arrives.
 * Not thread-safe: feed it from one thread.
 */
class FrameAssembler(
    private val onFrame: (Frame) -> Unit,
    private val onIdr: () -> Unit,
    private val onNack: (Int, IntArray) -> Unit = { _, _ -> },
    private val idrGapUs: Long = 250_000,
    /** A lost frame on a refreshing stream: the host can heal it with a refresh sweep. */
    private val onRecover: () -> Unit = onIdr,
    /** A frame is complete and came without a resend: its [Frame.firstUs] says how long the path took. */
    private val onArrival: (Frame) -> Unit = {},
) {
    private class Pending(val k: Int, val p: Int, val shards: Array<ByteArray?>, val firstUs: Long, val askedWhole: Boolean) {
        val blocks = Prs.layout(k, p)
        val have = IntArray(blocks.size)
        val blockOf = IntArray(shards.size).also { arr ->
            var at = 0
            blocks.forEachIndexed { b, (kb, mb) -> for (i in 0 until kb + mb) arr[at + i] = b; at += kb + mb }
        }
        var nacks = 0
        var nackedUs = 0L
        /** A packet came since the first ask. */
        var answered = false
        fun ready() = blocks.indices.all { have[it] >= blocks[it].first }
        /** Missing fragments of the blocks FEC can't rebuild yet. */
        fun missing(): IntArray {
            val out = ArrayList<Int>()
            var at = 0
            blocks.forEachIndexed { b, (kb, mb) ->
                if (have[b] < kb) for (i in at until at + kb + mb) if (shards[i] == null) out += i
                at += kb + mb
            }
            return out.toIntArray()
        }
    }

    private val pending = HashMap<Int, Pending>()
    /** Complete frames waiting for an older incomplete one. */
    private val held = ArrayList<Frame>()
    private var lastDone = -1 // newest frame delivered or dropped; older shards are ignored
    private var started = false
    private var newest = 0 // newest frame any shard belonged to
    private var seen = false
    private var needKey = false
    /** The last frame handed out came from an encoder that refreshes gradually: a lost frame heals
     *  by itself, so frames keep flowing and no keyframe is asked for. */
    private var refreshing = false
    private var lastIdrUs = Long.MIN_VALUE / 2
    /** When the first loss was, while frames after losses on a refreshing stream are hidden. */
    private var healingSinceUs: Long? = null
    /** Until a sweep that began after the loss completes: asked for again every [healRetryUs]. */
    private var unhealedId: Int? = null
    private var healAskedUs = 0L
    /** A sweep is wanted but the last request was less than [idrGapUs] ago. */
    private var sweepWaits = false
    private var healUntil: Int? = null
    /** The first frame lost since the picture was last whole. */
    private var brokenId: Int? = null
    /** The first frame missing, for the host to repair the picture from an older one. A repair can be asked for before
     *  the frame is given up. */
    val lostFrom: Int? get() = brokenId ?: if (started) lastDone + 1 else null
    /** Frames that sent no packet at all, asked for whole: id to (first noticed, last asked, asks). */
    private val gaps = HashMap<Int, LongArray>()
    var concealed = 0; private set
    /** Packets queue on the way: no early second asks. */
    var full = false
    /** When an ask last went unanswered. */
    private var unansweredUs: Long? = null
    /** A sweep asked for before its frame was given up: when, and the newest frame then. */
    private var sweptUs: Long? = null
    private var sweptAt = 0

    /** Round trip to the host, for when to ask again and when to give up. */
    var rttUs = 50_000L
    private val rtts = ArrayDeque<Long>()

    /** The smallest of the last few counts: one answer held up in the Wi-Fi burst that lost a frame
     *  would have made that frame wait up to 900 ms on a 30 ms path. */
    fun onRtt(us: Long) {
        if (rtts.size == RTT_SAMPLES) rtts.removeFirst()
        rtts.addLast(us)
        rttUs = rtts.min()
    }

    /** Another route has its own round trip. The last one counts until it is measured. */
    fun newRoute() = rtts.clear()

    var dropped = 0; private set
    var delivered = 0; private set
    /** Frames handed out over 20 ms after their first packet (waiting for resent packets): how many, total and longest wait (µs). */
    private val waits = LongArray(3)

    /** The waits since the last call: (frames, average µs, longest µs). The delay a far viewer feels on top of the network. */
    fun takeWaits(): LongArray {
        val out = longArrayOf(waits[0], if (waits[0] == 0L) 0 else waits[1] / waits[0], waits[2])
        waits.fill(0)
        return out
    }

    /** How long a frame may wait for lost packets: two round trips and a margin. */
    private fun windowUs() = maxOf((2 * rttUs + 40_000).coerceIn(WINDOW_FLOOR_US, 300_000), resendUs())

    /** When a resend asked for at once can be here. On a link with a round trip over 300 ms the usual
     *  window closed before any resend arrived, so every loss cost a key frame, which takes a
     *  round trip as well and is many times larger. */
    private fun resendUs() = (rttUs * 5 / 4 + 40_000).coerceAtMost(900_000)

    /** The wait before ask number [asked] + 1: from 1.5 round trips (at least 20 ms), doubling. */
    private fun askAgainUs(asked: Int) = maxOf(rttUs * 3 / 2, 20_000) shl (asked - 1).coerceIn(0, 4)

    /** How often a sweep is asked for: on a far path not before the first one can be here, asking again starts it over. */
    private fun healRetryUs() = (rttUs + 200_000).coerceIn(HEAL_RETRY_US, HEAL_MAX_US)
    /** Two round trips: the first request for a sweep may be lost too. */
    private fun healLimitUs() = maxOf((rttUs + 500_000).coerceIn(HEAL_LIMIT_US, HEAL_MAX_US), (rttUs * 2 + 400_000).coerceAtMost(1_000_000))

    fun onShard(h: Header, data: ByteArray, nowUs: Long) {
        if (h.typ != Prs.VIDEO && h.typ != Prs.FEC || data.size != Prs.SHARD) return
        if (started && h.frameId - lastDone <= 0) return
        if (held.any { it.id == h.frameId }) return
        val f = pending[h.frameId] ?: run {
            val n = Prs.layout(h.k, h.flags).sumOf { it.first + it.second }
            if (h.k == 0 || h.count != n || n > 4096) return
            val oldest = if (pending.size >= MANY_PENDING) pending.keys.minWithOrNull { a, b -> a - b } else null
            if (oldest != null && (pending.size >= MAX_PENDING || nowUs - pending.getValue(oldest).firstUs >= maxOf(MANY_WAIT_US, resendUs()))) {
                pending.remove(oldest); giveUp(oldest, nowUs)
                release(nowUs)
                if (started && h.frameId - lastDone <= 0) return
            }
            Pending(h.k, h.flags, arrayOfNulls(n), nowUs, gaps[h.frameId]?.let { it[2] > 0 } == true).also { pending[h.frameId] = it }
        }
        if (!seen || h.frameId - newest > 0) { newest = h.frameId; seen = true }
        if (h.k != f.k || h.flags != f.p || h.frag >= f.shards.size || f.shards[h.frag] != null) return
        f.shards[h.frag] = data
        if (f.nacks > 0) f.answered = true
        f.have[f.blockOf[h.frag]]++
        if (f.ready()) {
            pending.remove(h.frameId)
            val built = Frames.assemble(f.k, f.p, f.shards)
            if (built == null) giveUp(h.frameId, nowUs) else {
                val frame = Frame(h.frameId, built.first, built.second, nowUs, f.firstUs)
                if (!f.askedWhole) onArrival(frame)
                if (frame.header.keyframe) skipToKey(h.frameId)
                held += frame
            }
            release(nowUs)
        }
        nack(nowUs)
    }

    /** A complete key frame needs nothing before it: older frames still waiting for packets are given up. */
    private fun skipToKey(id: Int) {
        val before = pending.size + held.size
        pending.keys.removeAll { id - it > 0 }
        held.removeAll { id - it.id > 0 }
        if (!started) dropped += before - pending.size - held.size // later [release] counts the whole gap
    }

    /** Call every few ms: asks again for lost packets, expires frames past the repair window and
     *  repeats the keyframe request while waiting. */
    fun tick(nowUs: Long) {
        val stale = pending.filter { nowUs - it.value.firstUs > windowUs() }.keys.sortedWith { a, b -> a - b }
        for (id in stale) { pending.remove(id); giveUp(id, nowUs) }
        release(nowUs)
        nack(nowUs)
        if (needKey) idr(nowUs)
        // The sweep request, or the sweep, can be lost in the same hiccup; on a still screen
        // nothing else would ever repaint the broken area.
        if (unhealedId != null && (sweepWaits || nowUs - healAskedUs >= healRetryUs())) recover(nowUs)
    }

    /** Whether ask number [asked] + 1 is due. On a far path only one ask fits in the time a frame may
     *  wait: when asks went unanswered lately, the second one doesn't wait for the first one's answer. */
    private fun again(nowUs: Long, sinceUs: Long, askedUs: Long, asked: Int): Boolean {
        val twice = rttUs > FAR_US && !full && unansweredUs.let { it != null && nowUs - it < TWICE_FOR_US }
        val early = asked == 1 && twice && nowUs - askedUs >= SECOND_ASK_US && nowUs - sinceUs + rttUs < windowUs()
        return early || nowUs - askedUs >= askAgainUs(if (asked > 1 && twice) asked - 1 else asked)
    }
    /** A full round trip and more, and nothing came. */
    private fun ignored(nowUs: Long, askedUs: Long) = nowUs - askedUs >= maxOf(rttUs * 5 / 4 + 20_000, EARLY_SWEEP_US)
    /** Time to ask for a sweep: on far paths that isn't later than a frame used to be given up. */
    private fun sweepDue(nowUs: Long, askedUs: Long) = ignored(nowUs, askedUs) || nowUs - askedUs >= SWEEP_BY_US

    private fun nack(nowUs: Long) {
        var unanswered = false; var sweep = false
        for ((id, f) in pending) {
            val age = nowUs - f.firstUs
            val gap = newest - id > 0 || age > 20_000
            val due = if (f.nacks == 0) gap && age >= NACK_WAIT_US else f.nacks < MAX_NACKS && again(nowUs, f.firstUs, f.nackedUs, f.nacks)
            if (f.nacks == 1 && !f.answered && ignored(nowUs, f.nackedUs)) unanswered = true
            if (f.nacks == 1 && !f.answered && sweepDue(nowUs, f.nackedUs)) sweep = true
            if (!due) continue
            val missing = f.missing()
            if (missing.isEmpty()) continue
            f.nacks++; f.nackedUs = nowUs
            onNack(id, missing)
        }
        // Frames between the last one handed out and the newest seen that sent nothing: a small
        // frame is one or two packets, so a short Wi-Fi burst loses it whole. No fragments asks
        // for all of it (hosts before 4.2.0-r65 ignore that). A 200 ms burst at 120 fps is 24 frames.
        // A gap longer than what the host keeps can't be filled, so nothing is asked.
        if (started && seen && newest - lastDone in 2..HISTORY_FRAMES) {
            val complete = held.mapTo(HashSet()) { it.id }
            var id = lastDone + 1
            while (newest - id > 0) {
                if (id !in pending && id !in complete) {
                    val g = gaps.getOrPut(id) { longArrayOf(nowUs, Long.MIN_VALUE, 0) }
                    val due = if (g[2] == 0L) nowUs - g[0] >= NACK_WAIT_US else g[2] < MAX_NACKS && again(nowUs, g[0], g[1], g[2].toInt())
                    if (g[2] == 1L && ignored(nowUs, g[1])) unanswered = true
                    if (g[2] == 1L && sweepDue(nowUs, g[1])) sweep = true
                    if (due) { g[1] = nowUs; g[2]++; onNack(id, IntArray(0)) }
                }
                id++
            }
        }
        gaps.keys.removeAll { it - lastDone <= 0 || it in pending }
        if (unanswered) unansweredUs = nowUs
        if (!sweep) return
        // Likely lost for good. A sweep asked for now is done sooner than one asked for when the frame
        // is given up, and does no harm when the next resend does arrive.
        if (refreshing && unhealedId == null && sweptUs.let { it == null || nowUs - it >= healRetryUs() } && nowUs - lastIdrUs >= idrGapUs) {
            sweptUs = nowUs; sweptAt = newest
            recover(nowUs)
        }
    }

    /** Hands out complete frames that no older incomplete frame blocks, in order. */
    private fun release(nowUs: Long) {
        held.sortWith { a, b -> a.id - b.id }
        while (held.isNotEmpty()) {
            val first = held[0]
            if (pending.keys.any { first.id - it > 0 }) break
            // A frame between the last one handed out and this one sent no packet at all: lost whole
            // (a small frame is one or two packets), or skipped by a host whose sending to this
            // device fell behind. This one would decode against a picture never received and smear
            // until the next keyframe. Wait a moment for it, then count it lost.
            if (started && first.id - lastDone > 1) {
                if (!needKey && !first.header.keyframe && nowUs - first.firstUs < maxOf(GAP_WAIT_US, resendUs())) break
                dropped += first.id - lastDone - 1
                if (!first.header.keyframe) {
                    if (brokenId == null) brokenId = lastDone + 1
                    if (!refreshing) needKey = true else lostOnRefresh(first.id - 1, nowUs)
                }
            }
            held.removeAt(0)
            val waited = nowUs - first.firstUs
            if (waited > HELD_LINE_US) { waits[0]++; waits[1] += waited; waits[2] = maxOf(waits[2], waited) }
            if (started && first.id - lastDone <= 0) continue // an older drop already moved past it
            lastDone = first.id; started = true
            if (needKey && !first.header.keyframe) { idr(nowUs); continue }
            needKey = false
            refreshing = first.header.refresh
            if (first.header.keyframe) healed()
            unhealedId?.let { lost ->
                // Any sweep that began after the lost frame makes the picture independent of it.
                if (healUntil == null && first.id - lost > 0) healUntil = when (val back = first.header.back) {
                    0 -> recoveryFrames(first.header.codec, first.data)?.let { first.id + it }
                    // Whole only with the frame it was predicted from.
                    else -> first.id.takeIf { brokenId.let { it == null || it - (first.id - back) > 0 } }
                }
                if (healUntil?.let { first.id - it >= 0 } == true) healed()
            }
            healingSinceUs?.let { since ->
                if (unhealedId == null || nowUs - since > healLimitUs()) healingSinceUs = null
                else { first.conceal = true; concealed++ }
            }
            delivered++
            onFrame(first)
        }
    }

    private fun giveUp(id: Int, nowUs: Long) {
        if (brokenId == null) brokenId = if (started) lastDone + 1 else id
        if (!started || id - lastDone > 0) { lastDone = id; started = true }
        dropped++
        if (!refreshing) { needKey = true; idr(nowUs) } else lostOnRefresh(id, nowUs)
    }

    /** Frame [id] is gone on a refreshing stream: hide what it broke and ask for a sweep. */
    private fun lostOnRefresh(id: Int, nowUs: Long) {
        // From the first loss, not the newest: a loss every half second hid the picture for good.
        healingSinceUs = healingSinceUs ?: nowUs; unhealedId = id; healUntil = null
        // The sweep asked for early covers this frame too: asking again would start it over.
        val early = sweptUs?.takeIf { id - sweptAt <= 0 && nowUs - it < healRetryUs() }
        healAskedUs = early ?: nowUs
        if (early != null) return
        // The picture has stood still for long: a key frame ends that a tenth of a second sooner.
        if (held.size >= STOOD_STILL) idr(nowUs) else recover(nowUs)
    }

    private fun healed() { healingSinceUs = null; unhealedId = null; healUntil = null; sweepWaits = false; brokenId = null }

    /** Asks for a refresh sweep, at most once per [idrGapUs] like key frames: sooner, it waits for that. */
    private fun recover(nowUs: Long) {
        sweepWaits = nowUs - lastIdrUs < idrGapUs
        if (sweepWaits) return
        lastIdrUs = nowUs; healAskedUs = nowUs
        onRecover()
    }

    private fun idr(nowUs: Long) {
        if (nowUs - lastIdrUs < idrGapUs) return
        lastIdrUs = nowUs
        onIdr()
    }

    companion object {
        /** Frames a host keeps for resending. */
        const val HISTORY_FRAMES = 128
        /** As many as a host keeps for resending. */
        const val MAX_PENDING = HISTORY_FRAMES
        /**
         * With this many the oldest waits [MANY_WAIT_US] at most, a third of a second at any frame rate, or until a
         * resend can be there. That
         * many broken frames in a row are a full link, where waiting longer only makes the picture later.
         */
        const val MANY_PENDING = 20
        const val MANY_WAIT_US = 320_000L
        /** How long a frame waits for one before it that sent no packet at all (it is asked for
         *  meanwhile). On a still screen a Wi-Fi burst loses whole frames: 30 ms gave up too soon. */
        const val GAP_WAIT_US = 120_000L
        /** The shortest a frame waits for lost packets: a Wi-Fi burst (a scan, interference) takes
         *  the link away for 100-300 ms, far longer than two LAN round trips. */
        const val WINDOW_FLOOR_US = 250_000L
        /** Waiting for a frame's shards before asking again: reordering on Wi-Fi. */
        const val NACK_WAIT_US = 3_000L
        /** A frame's packets take about 3 ms to arrive: longer than this, it waited. */
        const val HELD_LINE_US = 20_000L
        /** Asks per frame, spaced out by [askAgainUs] (about 3, 23, 63 and 143 ms on a LAN) so they
         *  don't all fall inside one Wi-Fi burst. */
        const val MAX_NACKS = 4
        const val RTT_SAMPLES = 4
        /** The longest the last picture stays up while a sweep heals a loss, at least half a second more than a round trip. */
        const val HEAL_LIMIT_US = 700_000L
        const val HEAL_RETRY_US = 300_000L
        const val FAR_US = 100_000L
        const val SECOND_ASK_US = 40_000L
        const val TWICE_FOR_US = 120_000_000L
        const val EARLY_SWEEP_US = 60_000L
        const val SWEEP_BY_US = 200_000L
        const val STOOD_STILL = 3
        /** Queueing (ms) from which the link counts as full. */
        const val FULL_MS = 30
        const val HEAL_MAX_US = 1_500_000L
    }
}
