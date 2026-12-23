package com.pcremote.prs

import java.net.InetSocketAddress

/**
 * Round trips to each of the computer's own addresses while the stream runs through a relay, as
 * crates/secpar-client/src/relay.rs. A direct path has none of the relay's limits, so about as
 * quick is enough to go back to it.
 */
internal class DirectTimes {
    private class Seen { val times = ArrayDeque<Int>(); var answered = false }
    private val seen = HashMap<InetSocketAddress, Seen>()
    private var silent = 0

    /** A new round of tests goes out: an address that missed the last one starts over. */
    fun round() {
        seen.values.removeAll { !it.answered }
        seen.values.forEach { it.answered = false }
        silent = if (seen.isEmpty()) silent + 1 else 0
    }

    fun answer(from: InetSocketAddress, ms: Int) {
        val s = seen.getOrPut(from) { Seen() }
        s.answered = true
        if (s.times.size == 5) s.times.removeFirst()
        s.times.addLast(ms)
    }

    /** Every second, then every five once ten rounds went unanswered. */
    val everyUs get() = if (silent > 10) 5_000_000L else 1_000_000L

    /** The quickest address that answered three rounds in a row and isn't clearly slower than the relay. */
    fun good(relayMs: Int): InetSocketAddress? {
        val limit = maxOf(relayMs * 13 / 10, relayMs + 15)
        return seen.filter { it.value.times.size >= 3 }
            .map { (a, s) -> a to s.times.sorted()[s.times.size / 2] }
            .minByOrNull { it.second }?.takeIf { it.second <= limit }?.first
    }

    fun clear() { seen.clear(); silent = 0 }
}
