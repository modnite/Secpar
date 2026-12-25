package com.pcremote.prs

/**
 * Leaving a direct path that keeps losing packets for this device's relay, and the way back, as
 * crates/secpar-client/src/lossy.rs. While the direct path loses, both get the same small test five
 * times a second. Lost Wi-Fi packets are missing on both, so only a relay that is clearly cleaner
 * over a minute takes the stream.
 */
internal class Lossy {
    private class Round(val id: Long) { var own = false; var other = false }
    private class Heard(val second: Long) { var expected = 0L; var missing = 0L; var broken = 0L }

    private val heard = ArrayDeque<Heard>()
    private val rounds = ArrayDeque<Round>()
    private var broken = 0L
    private var testedUs = Long.MIN_VALUE / 2
    /** Since when the stream has been on the relay because the direct path lost packets. */
    private var awayUs: Long? = null
    private var stayUs = STAY_US

    /** The stream's packets since the last report, and how many pictures were ever lost or hidden. */
    fun report(nowUs: Long, expected: Long, missing: Long, brokenEver: Long) {
        val second = nowUs / SECOND
        if (heard.lastOrNull()?.second != second) heard.addLast(Heard(second))
        heard.last().let { it.expected += expected; it.missing += missing; it.broken += (brokenEver - broken).coerceAtLeast(0) }
        broken = brokenEver
        while (heard.first().second + 60 <= second) heard.removeFirst()
    }

    /** Loss over the last [seconds] in tenths of a percent, and the pictures it cost. */
    private fun loss(nowUs: Long, seconds: Int): Pair<Long, Long> {
        val of = heard.filter { it.second > nowUs / SECOND - seconds }
        val expected = of.sumOf { it.expected }
        // A still screen sends too little to tell.
        return (if (expected < 200) 0 else of.sumOf { it.missing } * 1000 / expected) to of.sumOf { it.broken }
    }

    /** Whether the next test of this minute goes out now. */
    fun testDue(nowUs: Long): Boolean {
        val wanted = awayUs?.let { nowUs + STAY_US >= it + stayUs } ?: (loss(nowUs, 10).first >= LOSING)
        if (!wanted) { rounds.clear(); return false }
        if (nowUs < testedUs + TEST_EVERY_US) return false
        testedUs = nowUs
        return true
    }

    /** The test with this time in it went out. */
    fun sent(id: Long) {
        if (rounds.size == ROUNDS + (ANSWERED_IN_US / TEST_EVERY_US).toInt()) rounds.removeFirst()
        rounds.addLast(Round(id))
    }

    /** An answer to a test. True when it is one of these. */
    fun answer(id: Long, other: Boolean): Boolean {
        val r = rounds.lastOrNull { it.id == id } ?: return false
        if (other) r.other = true else r.own = true
        return true
    }

    private fun ripe(nowUs: Long) = rounds.filter { it.id + ANSWERED_IN_US <= nowUs }

    /** The direct path loses more than resends repair and the relay is clearly cleaner. */
    fun leave(nowUs: Long, mbps: Float): Boolean {
        if (awayUs != null || mbps > RELAY_MBPS) return false
        val (loss, broken) = loss(nowUs, 60)
        if (loss < LEAVE || broken < BROKEN) return false
        val done = ripe(nowUs)
        val own = done.count { !it.own }.toLong()
        val other = done.count { !it.other }.toLong()
        // Three standard deviations apart, so a minute of bad luck on two equal paths moves nothing.
        return done.size >= ENOUGH && own * 1000 >= done.size * LEAVE && own > other && (own - other) * (own - other) >= 9 * (own + other)
    }

    /** Whether the stream may go back to the direct path. It may when it didn't leave for loss. */
    fun mayReturn(nowUs: Long): Boolean {
        val since = awayUs ?: return true
        val done = ripe(nowUs)
        if (nowUs < since + stayUs || done.size < ENOUGH) return false
        val here = loss(nowUs, 60).first
        val there = done.count { !it.other } * 1000L / done.size
        return there < CLEAN || here >= LEAVE && there * 2 < here
    }

    /** The stream moved to the relay because of [leave]. */
    fun left(nowUs: Long) { newPath(); awayUs = nowUs }

    /** The stream moved for another reason, or came back. */
    fun moved() {
        if (awayUs != null) stayUs = minOf(stayUs * 2, STAY_MOST_US)
        awayUs = null
        newPath()
    }

    private fun newPath() { heard.clear(); rounds.clear() }

    companion object {
        private const val SECOND = 1_000_000L
        const val TEST_EVERY_US = 200_000L
        /** A minute of tests. A few less count too: a timer that runs late sends fewer. */
        private const val ROUNDS = 300
        private const val ENOUGH = 270
        private const val ANSWERED_IN_US = 1_500_000L
        /** Loss that starts the tests, and that a stream leaves for, in tenths of a percent. */
        private const val LOSING = 10L
        private const val LEAVE = 20L
        /** Pictures lost or hidden in that minute, before the losses count as more than resends can repair. */
        private const val BROKEN = 3L
        /** Tests a direct path may lose in its minute to count as clean again. */
        private const val CLEAN = 7L
        /** On the relay at least this long, twice as long after each return, up to the last. */
        private const val STAY_US = 60 * SECOND
        private const val STAY_MOST_US = 16 * 60 * SECOND
        /** A relay carries about this much: a stream above it would lose quality there. */
        private const val RELAY_MBPS = 20f
    }
}
