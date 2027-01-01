package com.pcremote.agent

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.coroutines.yield
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Test
import java.io.File

/**
 * This client against the real host engine. Needs the hosts of `hosts_for_the_android_client` in
 * crates/secpar-client running, and `SECPAR_REAL_HOST` set to the same file.
 */
class RealHostTest {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    private lateinit var about: JsonObject

    @Before fun setUp() {
        val file = System.getenv("SECPAR_REAL_HOST")?.let(::File)
        assumeTrue(file?.exists() == true)
        about = Json.parseToJsonElement(file!!.readText()).jsonObject
        Met.forgetAll()
        Met.loopbackCounts = true
    }
    @After fun tearDown() { Met.loopbackCounts = false; Met.forgetAll(); scope.cancel() }

    private fun of(h: String, k: String) = about.getValue(h).jsonObject.getValue(k).jsonPrimitive.content
    private fun text(k: String) = about.getValue(k).jsonPrimitive.content

    private suspend fun connect(h: String, host: String?, relay: String? = null): AgentConnection {
        val fp = of(h, "pin")
        val c = AgentConnection(listOfNotNull(host, relay?.let { RELAY_HOST }), of(h, "port").toInt(), fp, scope,
            RoutingWs(of(h, "id"), relay?.let { r -> { l -> RelayWs.openUrl(r, l) } }), far = { farHosts(fp) })
        c.hello("token", "Phone")
        return c
    }
    private val AgentConnection.online get() = state.value is AgentState.Online

    private suspend fun large(c: AgentConnection) {
        val got = scope.async { c.binary.first() }
        delay(100)
        c.send(Msg.Text("hi"))
        val b = withTimeout(5_000) { got.await() }
        assertEquals(200_000, b.size)
        assertTrue(b.indices.all { b[it] == it.toByte() })
    }

    @Test fun sealedThroughTheMeetingPoint() = runBlocking {
        val c = connect("b", null, text("relay"))
        assertTrue("${c.lastError}", c.online)
        assertEquals(RELAY_HOST, c.connectedHost)
        large(c)
        assertEquals(true, Met.get(of("b", "pin")).sealed)
        c.close()
    }

    @Test fun anOlderHostStillConnectsUnlessItSealedBefore() = runBlocking {
        val c = connect("old", null, text("old_relay"))
        assertTrue(c.online)
        large(c)
        c.close()
        assertEquals(false, Met.get(of("old", "pin")).sealed)
        Met.greet(of("old", "pin"), "pc23", true, setOf("seal"))
        assertTrue(!connect("old", null, text("old_relay")).online)
    }

    @Test fun aGoBetweenWithItsOwnCertificateIsTurnedAway() = runBlocking {
        assertTrue(!connect("b", null, text("wrong_relay")).online)
    }

    @Test fun noMeetingPointAfterTheFirstMeeting() = runBlocking {
        for (h in listOf("a", "b", "a", "b")) connect(h, "127.0.0.1").let { assertTrue(it.online); delay(300); it.close() }
        // Away from home, with no relay at all.
        val a = connect("a", "127.0.0.9")
        assertTrue(a.online)
        large(a)
        var b = connect("b", "127.0.0.9")
        // The computer goes to wait as soon as it hears of the room.
        repeat(20) { if (!b.online) { delay(100); b = connect("b", "127.0.0.9") } }
        assertTrue(b.online)
        large(b)
        assertEquals(RELAY_HOST, b.connectedHost)
        a.close(); b.close()
    }
}
