package com.pcremote.modes

import java.lang.ref.WeakReference

/**
 * File transfers make way for a stream, as crates/secpar-network/src/yielding.rs: a transfer that
 * shares a link with a running stream is held to a rate that goes down when the stream's delay or
 * loss rises and up while they stay flat. On a link with room for both it climbs out of the way.
 */
object Yielding {
    /** The least a transfer gets, kbps, and the rate past which a limit is no limit. */
    private const val FLOOR = 500.0
    private const val OPEN = 4_000_000.0
    private const val UP_MS = 250L
    private const val CUT_MS = 500L
    /** A transfer idle for this long starts over. */
    private const val IDLE_MS = 5_000L
    /** Loss that counts as a full link, in tenths of a percent. */
    private const val LOSS = 20
    private const val LEAST_PIECE = 4 * 1024

    /** What a stream says about its link, about ten times a second. [fullMs]: how much delay means it is full. */
    data class Report(val remote: Boolean, val kbps: Int, val lossPermille: Int, val queueMs: Int, val fullMs: Int)

    internal class State(private val clock: () -> Long) {
        var remote = false; private set
        private var kbps = 12_000
        /** kbps; null: as fast as it goes. */
        var limit: Double? = null; private set
        private var fullAt = 0.0
        private var full = 0
        private var changed = 0L
        /** When the transfers' next piece may go. */
        private var nextUs = 0L
        private var last: Long? = null
        private var bytes = 0L
        private var counted = 0L
        private var rate = 0.0

        private fun quarter() = maxOf(kbps / 4.0, FLOOR)
        private fun moving(now: Long) = last?.let { now - it < IDLE_MS } == true

        @Synchronized fun report(r: Report) {
            val now = clock()
            remote = r.remote; kbps = r.kbps
            if (!moving(now)) return
            val span = now - counted
            if (span >= UP_MS) { rate = bytes * 8.0 / span; bytes = 0; counted = now }
            full = if (r.queueMs >= r.fullMs || r.lossPermille >= LOSS) full + 1 else 0
            val since = now - changed
            if (full >= 2) {
                if (since >= CUT_MS) {
                    val current = limit?.let { if (rate > 0) minOf(it, rate) else it } ?: rate
                    fullAt = current
                    limit = maxOf(current / 2, quarter())
                    changed = now
                }
            } else if (full == 0 && since >= UP_MS) {
                val l = limit ?: return
                if (rate < l / 2) return // not using what it has: no reason to allow more
                val near = fullAt > 0 && l > fullAt * 0.7
                // Fast while nothing is known; close to where it was full, carefully.
                val up = l * if (near) 1.01 else 1.5
                limit = up.takeIf { it < OPEN }
                if (near && up > fullAt * 1.1) fullAt = 0.0
                changed = now
            }
        }

        private fun start(now: Long) {
            if (!moving(now)) {
                // A local link usually has room, so nothing holds a transfer there until it doesn't.
                limit = if (remote) quarter() else null
                fullAt = 0.0; full = 0; changed = now; nextUs = now * 1000; bytes = 0; counted = now; rate = 0.0
            }
            last = now
        }

        @Synchronized fun piece(most: Int): Int {
            start(clock())
            // 10 ms worth, so a piece is never a burst that holds the stream's next frame up.
            return limit?.let { minOf(most, maxOf((it * 1000 / 8 * 0.01).toInt(), LEAST_PIECE)) } ?: most
        }

        @Synchronized fun pass(n: Int): Long {
            val now = clock()
            start(now)
            bytes += n
            val l = limit ?: return 0
            nextUs = maxOf(nextUs, now * 1000)
            val wait = nextUs / 1000 - now
            nextUs += (n * 8000.0 / l).toLong()
            return wait
        }
    }

    /** An address on the local network; a name or the relay isn't. */
    fun isLocal(host: String?): Boolean {
        if (host == null || !host.all { it.isDigit() || it in "abcdefABCDEF:." } || host.none { it == '.' || it == ':' }) return false
        val ip = runCatching { java.net.InetAddress.getByName(host) }.getOrNull() ?: return false
        return ip.isSiteLocalAddress || ip.isLinkLocalAddress || ip.isLoopbackAddress
    }

    private val streams = ArrayList<Pair<String, WeakReference<State>>>()

    /** A running stream. Transfers are free again once it is closed. */
    class Stream(with: String) {
        private val state = State { System.nanoTime() / 1_000_000 }
        init { synchronized(streams) { streams.removeAll { it.second.get() == null }; streams.add(with to WeakReference(state)) } }
        fun report(r: Report) = state.report(r)
        fun close() { synchronized(streams) { streams.removeAll { it.second.get() === state } } }
    }

    /** This device's transfers with one computer. [remote]: they leave the local network, so every stream that does too counts. */
    class Transfer(private val with: String, private val remote: () -> Boolean) {
        private fun states() = synchronized(streams) { streams.toList() }
            .mapNotNull { (w, s) -> s.get()?.takeIf { w == with || it.remote && remote() } }
        /** Whether a stream shares the way. */
        fun shared() = states().isNotEmpty()
        /** How many bytes to send at once, [most] when nothing holds them. */
        fun piece(most: Int) = states().minOfOrNull { it.piece(most) } ?: most
        /** Counts [bytes] and says how many ms to wait before sending them. */
        fun pass(bytes: Int) = states().maxOfOrNull { it.pass(bytes) } ?: 0L
    }
}
