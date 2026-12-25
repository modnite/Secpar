package com.pcremote.prs

/**
 * Round trips on the current path and on the other one (direct or relay), five each, as the
 * desktop client keeps them. The other path wins when it is 30 % and 20 ms faster by the median.
 */
internal class PathTimes {
    private val current = ArrayDeque<Int>()
    private val other = ArrayDeque<Int>()

    fun current(ms: Int) = push(current, ms)
    fun other(ms: Int) { unanswered = 0; push(other, ms) }
    fun clear() { current.clear(); other.clear(); unanswered = 0 }

    /** Tests of the other path sent since its last answer. */
    private var unanswered = 0

    /** A test goes out on the other path, one a second. Two without an answer and its times are forgotten. */
    fun test() { if (++unanswered > 2) other.clear() }

    /** The current path's round trip, once there are three samples. */
    fun currentMs(): Int? = if (current.size >= 3) median(current) else null

    fun otherFaster(): Boolean {
        if (current.size < 5 || other.size < 5 || unanswered > 1) return false
        val cur = median(current)
        val oth = median(other)
        return oth * 10 < cur * 7 && cur >= oth + 20
    }

    /** The other path answers, and not much later than the current one. */
    fun otherClose(): Boolean {
        if (current.size < 5 || other.size < 5) return false
        val cur = median(current)
        return median(other) <= maxOf(cur * 13 / 10, cur + 30)
    }

    private fun push(v: ArrayDeque<Int>, ms: Int) {
        if (v.size == 5) v.removeFirst()
        v.addLast(ms)
    }

    private fun median(v: ArrayDeque<Int>) = v.sorted()[v.size / 2]
}
