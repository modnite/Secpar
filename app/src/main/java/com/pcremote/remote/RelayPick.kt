package com.pcremote.remote

import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.SocketTimeoutException

/**
 * Choosing a relay: Secpar's own, or a community relay near both ends. Every candidate gets a
 * STUN Binding request and the round trip decides. A community relay is used when it answers
 * about as fast as Secpar's; Secpar's is the fallback. Same rule as the desktop apps.
 */
object RelayPick {
    /** How much slower than Secpar's a community relay may be and still be picked. */
    const val SLACK_MS = 5L

    /** Index to use, from each candidate's kind (community?) and round trip in ms (null: no answer). */
    fun choose(c: List<Pair<Boolean, Long?>>): Int? {
        fun best(community: Boolean) = c.withIndex().filter { it.value.first == community && it.value.second != null }.minByOrNull { it.value.second!! }
        val near = best(true); val secpar = best(false)
        return when {
            near != null && secpar != null -> if (near.value.second!! <= secpar.value.second!! + SLACK_MS) near.index else secpar.index
            secpar != null -> secpar.index
            near != null -> near.index
            else -> c.indexOfFirst { !it.first }.takeIf { it >= 0 }
        }
    }

    /** Round trips in ms to each address, over [waitMs] at most. Blocking. */
    fun ping(addrs: List<InetSocketAddress>, waitMs: Long = 600): List<Long?> {
        val out = MutableList<Long?>(addrs.size) { null }
        val sent = mutableListOf<Triple<ByteArray, Int, Long>>()
        DatagramSocket().use { sock ->
            val start = System.nanoTime()
            fun elapsed() = (System.nanoTime() - start) / 1_000_000
            var nextRound = 0L
            val buf = ByteArray(512)
            while (elapsed() < waitMs) {
                if (elapsed() >= nextRound) {
                    addrs.forEachIndexed { i, a ->
                        if (out[i] == null && a.address?.address?.size == 4) {
                            val m = StunMsg(StunMsg.BINDING)
                            val b = m.encode()
                            runCatching { sock.send(DatagramPacket(b, b.size, a)); sent += Triple(m.txid, i, System.nanoTime()) }
                        }
                    }
                    nextRound += waitMs / 3
                }
                if (out.all { it != null }) break
                sock.soTimeout = (minOf(nextRound, waitMs) - elapsed()).coerceAtLeast(5).toInt()
                val p = DatagramPacket(buf, buf.size)
                try { sock.receive(p) } catch (_: SocketTimeoutException) { continue }
                val m = StunMsg.decode(buf, p.length) ?: continue
                if (m.type != 0x0101) continue
                for ((txid, i, at) in sent) {
                    if (out[i] == null && txid.contentEquals(m.txid) && addrs[i] == p.socketAddress) out[i] = (System.nanoTime() - at) / 1_000_000
                }
            }
        }
        return out
    }

    /** Secpar's relay or the community relay [choose] picks. Blocking; null-safe on any failure. */
    fun pick(secpar: TurnServer, community: List<TurnServer>): TurnServer {
        if (community.isEmpty()) return secpar
        val all = listOf(secpar to false) + community.map { it to true }
        val addrs = all.map { (t, _) -> runCatching { InetSocketAddress(InetAddress.getByName(t.host), t.port) }.getOrElse { InetSocketAddress.createUnresolved(t.host, t.port) } }
        val rtts = runCatching { ping(addrs) }.getOrElse { List(addrs.size) { null } }
        val near = community.zip(rtts.drop(1)).mapNotNull { (t, ms) -> ms?.let { t to it.toInt() } }
        val i = choose(all.map { it.second }.zip(rtts)) ?: return secpar
        return if (i == 0) secpar.copy(near = near) else all[i].first.copy(fallback = secpar, near = near)
    }

    /** The community relay with the shortest whole way, from our times and the computer's, when that is clearly shorter than [currentMs]. */
    fun nearer(near: List<Pair<TurnServer, Int>>, host: Map<String, Int>, currentMs: Int): TurnServer? =
        near.mapNotNull { (t, ms) -> host["${t.host}:${t.port}"]?.let { t to ms + it } }
            .minByOrNull { it.second }?.takeIf { it.second + com.pcremote.prs.WayTimes.SHORTER_MS <= currentMs }?.first
}
