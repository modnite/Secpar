package com.pcremote.prs

/**
 * The packet numbers that arrived, so a packet counts once. Remembers as many as the host's resend
 * history can hold: a resend on a far path comes that much later, with its first number.
 */
internal class SeqWindow(size: Int = 16_384) {
    private val seen = LongArray(size) { -1 }
    private var highest = -1L

    /** The packet's number as it counts on past 32 bits, or null for one that came before or is too old to tell. */
    fun accept(seq: Int): Long? {
        val n = if (highest < 0) seq.toLong() and 0xFFFFFFFFL else highest + (seq - highest.toInt())
        if (n < 0 || highest - n >= seen.size) return null
        val at = (n % seen.size).toInt()
        if (seen[at] == n) return null
        seen[at] = n
        highest = maxOf(highest, n)
        return n
    }
}
