package com.pcremote.stream2

import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Test
import java.util.concurrent.CopyOnWriteArrayList
import kotlin.concurrent.thread

class RelayKeeperTest {
    @Volatile private var confirmed = false
    @Volatile private var open = false
    private val did = CopyOnWriteArrayList<String>()
    private var keeper: RelayKeeper? = null

    private fun start(pathTests: Boolean, testAfterMs: Long = 200) = RelayKeeper(50, pathTests, { confirmed }, { false }, { open },
        open = { did += "open"; open = true }, drop = { did += "drop"; open = false }, announce = { did += "announce" },
        testAfterMs = testAfterMs, againMs = 400, afterRelayMs = 150).also { keeper = it; thread(isDaemon = true) { it.run() } }

    private fun after(ms: Long) = did.toList().let { Thread.sleep(ms); did.toList() }
    @After fun stop() { keeper?.close() }

    @Test fun withoutADirectPathItOpensAndTheHostHearsUntilOneAnswers() {
        start(pathTests = true)
        assertEquals(listOf("open", "announce"), after(250))
        assertEquals(listOf("open", "announce", "announce"), after(400))
        confirmed = true
        assertEquals(3, after(900).size)
    }

    @Test fun aDirectStreamTimesItUnannounced() {
        confirmed = true; start(pathTests = true)
        assertEquals(emptyList<String>(), after(120))
        assertEquals(listOf("open"), after(300))
    }

    @Test fun aLostPathOpensAndAnnouncesItThenTriesAnother() {
        confirmed = true
        val k = start(pathTests = false)
        assertEquals("a host without path tests needs none yet", emptyList<String>(), after(400))
        confirmed = false; k.pathLost()
        assertEquals(listOf("open", "announce"), after(200))
        assertEquals("no answer: that relay may be dead", listOf("open", "announce", "drop", "open", "announce"), after(400))
    }

    @Test fun anotherNetworkNeedsAnotherRelayAtOnce() {
        confirmed = true
        val k = start(pathTests = true, testAfterMs = 100)
        assertEquals(listOf("open"), after(250))
        confirmed = false; k.networkChanged()
        assertEquals(listOf("open", "drop", "open", "announce"), after(200))
        did.clear(); confirmed = true; after(500); k.networkChanged()
        assertEquals("direct works there: nothing to tell", listOf("drop", "open"), after(200))
    }

    @Test fun aRelayThatEndedIsReplacedAfterAMoment() {
        confirmed = true
        val k = start(pathTests = true, testAfterMs = 100)
        assertEquals(listOf("open"), after(250))
        open = false; k.relayLost()
        assertEquals(1, after(70).size)
        assertEquals("the stream is direct: nothing to tell", listOf("open", "open"), after(230))
    }
}
