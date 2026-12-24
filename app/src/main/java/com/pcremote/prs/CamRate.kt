package com.pcremote.prs

/** JPEG quality and pictures a second for the camera sent to the host. */
data class CamStep(val quality: Int, val fps: Int)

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
        /** From about 14 Mbps down to about 2 Mbps. */
        val STEPS = listOf(CamStep(70, 30), CamStep(60, 30), CamStep(50, 30), CamStep(45, 24), CamStep(40, 20), CamStep(35, 15), CamStep(30, 10))
        private const val REMOTE = 3
        private const val HOLD_US = 5_000_000L
        private const val LONGEST_HOLD_US = 60_000_000L
        private const val WINDOW_US = 1_000_000L
        /** Windows, so about 30 seconds. */
        private const val REMEMBER = 30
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
