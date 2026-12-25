package com.pcremote.stream2

import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit

/**
 * When a stream opens its TURN relay and tells the host about it. Without a direct path after
 * [waitMs] the relay opens and is announced; a direct stream with a host that answers path tests
 * opens it after eight seconds, unannounced, to time it. When the path is lost, or the device
 * changes networks, it opens (again) at once. The announcement repeats while nothing answers: it
 * goes over the control connection, which may be coming back itself. A relay that doesn't bring a
 * lost path back by then may be dead (its server forgot us, its TLS connection broke): a new one opens.
 */
internal class RelayKeeper(
    private val waitMs: Long,
    private val pathTests: Boolean,
    private val confirmed: () -> Boolean,
    private val viaRelay: () -> Boolean,
    private val isOpen: () -> Boolean,
    private val open: () -> Unit,
    private val drop: () -> Unit,
    private val announce: () -> Unit,
    private val testAfterMs: Long = 8_000,
    private val againMs: Long = 3_000,
    private val afterRelayMs: Long = 2_000,
) {
    private enum class Why { LOST, NETWORK, RELAY, CLOSE }
    private val events = LinkedBlockingQueue<Why>()

    fun pathLost() { events.offer(Why.LOST) }
    fun networkChanged() { events.offer(Why.NETWORK) }

    /** The relay ended by itself. */
    fun relayLost() { events.offer(Why.RELAY) }
    fun close() { events.offer(Why.CLOSE) }

    /** Runs until [close] or an interrupt. */
    fun run() {
        var why = events.poll(waitMs, TimeUnit.MILLISECONDS)
        if (why == null && confirmed()) {
            why = if (pathTests) events.poll(testAfterMs - waitMs, TimeUnit.MILLISECONDS) else events.take()
            if (why == null && viaRelay()) why = events.take()
        }
        var lost = false // and the relay had its chance
        while (why != Why.CLOSE) {
            // One that ends as soon as it opens must not be opened without a pause.
            if (why == Why.RELAY) events.poll(afterRelayMs, TimeUnit.MILLISECONDS)?.let { why = it }
            if (why == Why.CLOSE) break
            if (why == Why.NETWORK || why == null && lost && !confirmed()) drop()
            lost = why != null
            if (!isOpen()) open()
            // Told to the host only when there is no direct path: it would open its relay too.
            if (isOpen() && !confirmed()) announce()
            why = if (confirmed()) events.take() else events.poll(againMs, TimeUnit.MILLISECONDS)
        }
    }
}
