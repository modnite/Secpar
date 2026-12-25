package com.pcremote.prs

import java.net.InetSocketAddress

/** One relayed way to the computer: its relay's address straight ([via] 0), or an address of its own through our relay (1) or one beside it (2). */
data class Way(val to: InetSocketAddress, val via: Int)

/**
 * Round trips over the other relayed ways while a stream runs through a relay, as
 * crates/secpar-client/src/relay.rs. The first that answered got the stream, and each end had
 * picked its relay by its own half of the way.
 */
internal class WayTimes {
    private class Seen { val times = ArrayDeque<Int>(); var answered = false }
    private val seen = HashMap<Way, Seen>()
    private var rounds = 0

    /** A new round of tests goes out: a way that missed the last one starts over. */
    fun round() {
        seen.values.removeAll { !it.answered }
        seen.values.forEach { it.answered = false }
        rounds++
    }

    fun answer(way: Way, ms: Int) {
        val s = seen.getOrPut(way) { Seen() }
        s.answered = true
        if (s.times.size == 5) s.times.removeFirst()
        s.times.addLast(ms)
        // One that has just opened is tested every second as well.
        if (way.via == 2 && s.times.size < 5) rounds = 0
    }

    /** Every second at first, then every five. */
    val everyUs get() = if (rounds > 15) 5_000_000L else 1_000_000L

    /** The shortest way by the middle of five round trips, when it saves [SHORTER_MS]. */
    fun better(currentMs: Int): Way? = seen.filter { it.value.times.size == 5 }
        .map { (w, s) -> w to s.times.sorted()[2] }
        .minByOrNull { it.second }?.takeIf { it.second + SHORTER_MS <= currentMs }?.first

    fun clear() { seen.clear(); rounds = 0 }

    companion object { const val SHORTER_MS = 15 }
}
