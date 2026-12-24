package com.pcremote.prs

/**
 * What the camera's pictures should be: as JPEG their quality and pictures a second, as H.264 the
 * bitrate (of 1280x720, see [kbps]) and pictures a second.
 */
data class CamStep(val quality: Int, val fps: Int, private val base: Int = 5000, val videoFps: Int = 30) {
    /** The H.264 bitrate for pictures of this height. Twice the pixels need less than twice the bits. */
    fun kbps(height: Int): Int = if (height > 720) base * 9 / 5 else base
}

/**
 * Follows the loss and the queue on the way up, as crates/secpar-stream/src/camera.rs does (same
 * steps, same times). A camera picture is dozens of packets and one lost packet drops it, and the same
 * packets hold up input, so the pictures get smaller early and grow back slowly.
 */
class CamRate(near: Boolean, nowUs: Long) {
    private var at = if (near) 0 else REMOTE
    private var windowUs = nowUs
    private var sent = 0
    private var lost = 0
    /** The quickest answer in the window: one slow answer is not a queue. */
    private var quickestMs = Int.MAX_VALUE
    /**
     * The same for the windows before it. What an answer takes above the quickest of them is a queue;
     * they are forgotten after [REMEMBER], as another way to the host has another time.
     */
    private val beforeMs = ArrayDeque<Int>()
    private var cleanSinceUs = nowUs
    private var raisedUs: Long? = null
    private var holdUs = HOLD_US

    val step: CamStep get() = STEPS[at]

    /**
     * One probe answer: packets that should have reached the host since the last one, how many did
     * not, and how long this answer took.
     */
    fun answer(nowUs: Long, sent: Int, lost: Int, rttMs: Int): CamStep {
        this.sent += sent
        this.lost += lost
        quickestMs = minOf(quickestMs, rttMs)
        if (nowUs - windowUs < WINDOW_US) return step
        // A lone lost packet is no sign of a full link.
        val share = if (this.lost < 2) 0 else this.lost * 1000L / maxOf(this.sent, 1)
        beforeMs.addLast(quickestMs)
        if (beforeMs.size > REMEMBER) beforeMs.removeFirst()
        val queue = quickestMs - beforeMs.min()
        windowUs = nowUs; this.sent = 0; this.lost = 0; quickestMs = Int.MAX_VALUE
        val down = if (share >= 50 || queue >= 100) 2 else if (share >= 10 || queue >= 40) 1 else 0
        if (down > 0) {
            // The step up was too much: wait longer before the next try.
            if (raisedUs?.let { nowUs - it < 10_000_000 } == true) holdUs = minOf(holdUs * 2, LONGEST_HOLD_US)
            raisedUs = null
            at = minOf(at + down, STEPS.lastIndex)
            cleanSinceUs = nowUs
        } else if (at > 0 && nowUs - cleanSinceUs >= holdUs) {
            at--
            raisedUs = nowUs
            cleanSinceUs = nowUs
        } else if (at == 0 && nowUs - cleanSinceUs >= LONGEST_HOLD_US) {
            holdUs = HOLD_US
        }
        return step
    }

    companion object {
        /** From about 14 Mbps down to about 2 Mbps as JPEG, 5 down to 0.6 as H.264. */
        val STEPS = listOf(
            CamStep(70, 30, 5000, 30), CamStep(60, 30, 4000, 30), CamStep(50, 30, 3000, 30), CamStep(45, 24, 2200, 30),
            CamStep(40, 20, 1500, 24), CamStep(35, 15, 1000, 20), CamStep(30, 10, 600, 15),
        )

        /**
         * Whether the camera goes out as H.264 to a host that takes it: always over the internet, and
         * on the local network once JPEG does not fit.
         */
        fun asVideo(near: Boolean, step: CamStep): Boolean = !near || step.quality <= STEPS[2].quality

        /** Whether a packet (captureUs, then a picture) is H.264 (Annex B) and not JPEG. */
        fun isVideo(p: ByteArray): Boolean =
            p.size > 13 && p[8].toInt() == 0 && p[9].toInt() == 0 && p[10].toInt() == 0 && p[11].toInt() == 1

        private const val REMOTE = 3
        private const val HOLD_US = 5_000_000L
        private const val LONGEST_HOLD_US = 60_000_000L
        private const val WINDOW_US = 1_000_000L
        /** Windows, so about 30 seconds. */
        private const val REMEMBER = 30
    }
}

/**
 * Whether spare packets go with the pictures, and how many: none on a clean way up, as they would only
 * take room there. As `Spares` and `spares` in crates/secpar-stream/src/camera.rs.
 */
class CamSpares {
    private var lostAtUs = Long.MIN_VALUE / 2
    private val share = ArrayDeque<Triple<Long, Int, Int>>()

    fun answer(nowUs: Long, sent: Int, lost: Int) {
        if (lost > 0) lostAtUs = nowUs
        share.addLast(Triple(nowUs, sent, lost))
        while (nowUs - share.first().first > LOOK_US) share.removeFirst()
    }

    /** Spare packets for every hundred of a picture. */
    fun percent(nowUs: Long): Int = when {
        nowUs - lostAtUs >= KEEP_US -> 0
        share.sumOf { it.third } * 100 >= maxOf(share.sumOf { it.second }, 1) * 2 -> 25
        else -> 10
    }

    companion object {
        /** Without a lost packet for this long they stop. */
        private const val KEEP_US = 60_000_000L
        /** The loss is looked at over this long. */
        private const val LOOK_US = 5_000_000L

        /** One picture's spare packets: the percentage, the length of its last piece, one shard of parity. */
        fun of(picture: ByteArray, percent: Int): List<ByteArray> {
            if (percent == 0 || picture.isEmpty()) return emptyList()
            val k = (picture.size + Prs.SHARD - 1) / Prs.SHARD
            val last = picture.size - (k - 1) * Prs.SHARD
            val out = ArrayList<ByteArray>()
            var at = 0
            for ((kb, mb) in Prs.layout(k, percent)) {
                val shards = Array(kb + mb) { ByteArray(Prs.SHARD) }
                for (i in 0 until kb) {
                    picture.copyInto(shards[i], 0, at, minOf(picture.size, at + Prs.SHARD))
                    at += Prs.SHARD
                }
                ReedSolomon.of(kb, mb).encode(shards)
                for (i in kb until kb + mb) out += byteArrayOf(percent.toByte(), (last shr 8).toByte(), last.toByte()) + shards[i]
            }
            return out
        }
    }
}

/**
 * Picks the pictures to send so that they come [CamStep.fps] a second. A camera's own pictures never
 * come evenly, so one a little early still counts; a fixed gap dropped every such picture.
 */
class CamPace {
    private var nextUs = Long.MIN_VALUE

    fun due(nowUs: Long, fps: Int): Boolean {
        val gap = 1_000_000L / maxOf(fps, 1)
        if (nextUs == Long.MIN_VALUE) { nextUs = nowUs + gap; return true }
        if (nowUs + gap / 3 < nextUs) return false
        // Behind by more than a picture: go on from here instead of catching up in a burst.
        nextUs = if (nowUs > nextUs + gap) nowUs + gap else nextUs + gap
        return true
    }
}
