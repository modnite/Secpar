package com.pcremote.prs

import java.io.File
import java.net.InetSocketAddress

/**
 * Wi-Fi priority for a stream's packets, as crates/secpar-network/src/marks.rs: sound, input and
 * control go first, the camera one step below. A path starts with a trial of a few seconds, and a
 * network that loses marked packets goes without for a week.
 */
class Marks(private val clock: () -> Long = System::nanoTime, private val setTos: (Int) -> Unit) {
    private val judge = Judge(clock)
    private var sent = 0
    private var tos = 0
    private var key: String? = null

    /** The stream's packets go this way from now on; the same network again carries on. */
    @Synchronized fun path(network: String) {
        if (network == key) return
        key = network
        judge.start(!knownBad(network))
    }

    /** Packets the computer should have had since the last call, and those it didn't. None expected: nothing was heard. */
    @Synchronized fun report(expected: Int, lost: Int): Change? {
        val change = judge.step(sent, expected, lost)
        sent = 0
        if (change == Change.OFF) key?.let(::remember)
        return change
    }

    /** Sends one packet marked for what it carries; unmarked while no path has [answered]. */
    @Synchronized fun send(packet: ByteArray, answered: Boolean, go: () -> Unit) {
        if (answered) sent++
        val want = if (answered && judge.on) tosOf(packet) else 0
        // A phone that refuses marks sends without them.
        if (want != tos && runCatching { setTos(want) }.isSuccess) tos = want
        go()
    }

    enum class Change(val line: String) {
        PAUSED("Wi-Fi priority off for now, packets went missing"),
        AGAIN("Wi-Fi priority on again"),
        OFF("Wi-Fi priority off, this network drops marked packets"),
    }

    /** Decides whether a path takes marked packets, from what arrives. */
    internal class Judge(private val clock: () -> Long) {
        private enum class Phase { IDLE, TRY, REST, TRY_AGAIN, ON, OFF }
        private var phase = Phase.IDLE
        private var since = 0L
        private var heard = 0L
        private var unheard = 0
        private var expected = 0
        private var lost = 0
        private var before = 0
        val on get() = phase == Phase.TRY || phase == Phase.TRY_AGAIN || phase == Phase.ON

        fun start(good: Boolean) = enter(if (good) Phase.TRY else Phase.OFF)

        private fun enter(p: Phase) { phase = p; since = clock(); heard = since; unheard = 0; expected = 0; lost = 0 }

        fun step(sent: Int, expectedNow: Int, lostNow: Int): Change? {
            if (phase == Phase.IDLE || phase == Phase.ON || phase == Phase.OFF) return null
            val now = clock()
            unheard += sent
            if (expectedNow > 0) { heard = now; unheard = 0 }
            expected += expectedNow; lost += lostNow
            val silent = unheard >= 3 && now - heard >= SILENT_NS
            val loss = if (silent) 1000 else if (expected >= ENOUGH) lost * 1000 / expected else 0
            val over = now - since >= TRY_NS
            if (phase == Phase.REST) {
                if (!over) return null
                // As bad without marks: they weren't the reason.
                enter(if (silent || loss * 2 >= before) Phase.ON else Phase.TRY_AGAIN)
                return Change.AGAIN
            }
            // A burst of loss at the very start is a stream finding its rate, so loss is judged at the end.
            if (silent || over && loss >= BAD) {
                if (phase == Phase.TRY_AGAIN) { enter(Phase.OFF); return Change.OFF }
                before = loss
                enter(Phase.REST)
                return Change.PAUSED
            }
            if (over) phase = Phase.ON
            return null
        }
    }

    companion object {
        private const val TRY_NS = 5_000_000_000L
        private const val SILENT_NS = 1_500_000_000L
        /** Loss that counts as going badly, in tenths of a percent, and the fewest packets to say so. */
        private const val BAD = 50
        private const val ENOUGH = 100
        private const val WEEK_MS = 7L * 24 * 3600 * 1000

        /** EF for sound, input and control, AF41 for the camera (RFC 8837). */
        internal fun tosOf(packet: ByteArray): Int =
            if (packet.isNotEmpty() && (packet[0].toInt() and 0x0F) == Prs.CAM) 34 shl 2 else 46 shl 2

        private val bad = HashMap<String, Long>()
        private var file: File? = null

        /** Reads the networks earlier streams found and keeps them in [f] from now on, one a line. */
        fun load(f: File) = synchronized(bad) {
            if (file == f) return@synchronized
            file = f
            runCatching { f.readLines() }.getOrDefault(emptyList()).forEach { l ->
                val (at, network) = l.split(' ', limit = 2).takeIf { it.size == 2 } ?: return@forEach
                at.toLongOrNull()?.takeIf { System.currentTimeMillis() - it < WEEK_MS }?.let { bad[network] = it }
            }
        }

        private fun knownBad(network: String) = synchronized(bad) { bad[network]?.let { System.currentTimeMillis() - it < WEEK_MS } == true }

        private fun remember(network: String) = synchronized(bad) {
            bad[network] = System.currentTimeMillis()
            file?.let { f -> runCatching { f.writeText(bad.entries.joinToString("\n") { "${it.value} ${it.key}" }) } }
            Unit
        }

        /** The way to a peer: this device's network and the computer's. */
        fun network(local: String?, peer: InetSocketAddress, relayed: Boolean): String {
            fun net(ip: String) = if (':' in ip) ip.split(':').take(4).joinToString(":") else ip.substringBeforeLast('.')
            return "${local?.let(::net) ?: "-"}/${if (relayed) "relay" else net(peer.address?.hostAddress ?: peer.hostString)}"
        }
    }
}
