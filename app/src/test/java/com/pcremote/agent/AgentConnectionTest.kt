package com.pcremote.agent

import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.async
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/** A scripted fake server: each host either refuses, mismatches the cert, or answers via [reply]. */
private class FakeWs(
    private val behaviour: Map<String, String>, // host -> "refuse" | "mismatch" | "ok"
    private val reply: (Msg) -> List<Msg>,
) : WsFactory {
    val opened = mutableListOf<String>()
    val sockets = mutableListOf<FakeSocket>()
    var live: FakeSocket? = null
    var slow: FakeSocket? = null

    inner class FakeSocket(val l: WsListener) : Ws {
        val sent = mutableListOf<Msg>()
        override fun send(text: String): Boolean {
            val m = Wire.decode(text)!!
            sent += m
            reply(m).forEach { l.onText(Wire.encode(it)) }
            return true
        }
        override fun send(bytes: ByteArray) = true
        /** Like OkHttp, close callbacks arrive later; tests deliver them with [deliverClose]. */
        override fun close() {}
        fun deliverClose() = l.onClosed()
        fun drop() = l.onFailure(java.io.EOFException("drop"), false)
    }

    override fun open(host: String, port: Int, fingerprint: String, listener: WsListener): Ws {
        opened += host
        val s = FakeSocket(listener)
        sockets += s
        when (behaviour[host]) {
            "ok" -> { live = s; listener.onOpen() }
            "slow" -> slow = s // opens only when the test says so
            "mismatch" -> listener.onFailure(javax.net.ssl.SSLHandshakeException("pin"), true)
            else -> listener.onFailure(java.net.ConnectException("refused"), false)
        }
        return s
    }
}

@OptIn(ExperimentalCoroutinesApi::class)
class AgentConnectionTest {
    @org.junit.Before fun setUp() = Met.forgetAll()
    private val pc = PcInfo("id", "PC")
    private val fp = "a".repeat(64)

    private fun TestScope.conn(f: FakeWs, hosts: List<String> = listOf("h1", "h2")) =
        AgentConnection(hosts, 47999, fp, backgroundScope, f)

    private val server: (Msg) -> List<Msg> = { m ->
        when (m) {
            is Msg.Hello -> when (m.token) {
                "good" -> listOf(Msg.Welcome(1, pc, listOf("input")))
                "old" -> listOf(Msg.Error("revoked"))
                else -> listOf(Msg.Error("unauthorized"))
            }
            is Msg.Pair -> if (m.otp == "otp") listOf(Msg.Paired("newtok", pc)) else listOf(Msg.Error("bad_otp"))
            else -> emptyList()
        }
    }

    @Test fun allHostsUnreachableFailsWithReason() = runTest {
        val f = FakeWs(emptyMap(), server)
        val c = conn(f)
        c.hello("good", "Pixel")
        assertEquals(listOf("h1", "h2"), f.opened)
        assertEquals(AgentState.Failed(FailReason.UNREACHABLE), c.state.value)
    }

    @Test fun aCheckFindsADeadConnectionAndLeavesALiveOne() = runTest {
        var alive = true
        val f = FakeWs(mapOf("h1" to "ok")) { m -> if (m is Msg.Ping) (if (alive) listOf(Msg.Pong) else emptyList()) else server(m) }
        val c = conn(f)
        c.hello("good", "Pixel")
        c.check(); advanceTimeBy(5_000); runCurrent()
        assertEquals(1, f.opened.size)
        alive = false
        c.check(); advanceTimeBy(5_500); runCurrent()
        assertEquals("connected again", 2, f.opened.size)
        assertTrue(c.state.value is AgentState.Online)
        c.close()
    }

    @Test fun aNewNetworkEndsTheWaitToReconnect() = runTest {
        val reach = mutableMapOf("h1" to "ok")
        val f = FakeWs(reach, server)
        val c = conn(f, listOf("h1"))
        c.hello("good", "Pixel")
        reach.clear()
        f.live!!.drop()
        advanceTimeBy(9_000); runCurrent()
        assertEquals(AgentState.Failed(FailReason.UNREACHABLE), c.state.value)
        reach["h1"] = "ok"
        c.check(); runCurrent()
        assertTrue(c.state.value is AgentState.Online)
        c.close()
    }

    @Test fun certMismatchStopsImmediately() = runTest {
        val f = FakeWs(mapOf("h1" to "mismatch", "h2" to "ok"), server)
        val c = conn(f)
        c.hello("good", "Pixel")
        assertEquals(listOf("h1"), f.opened)
        assertEquals(AgentState.Failed(FailReason.CERT_MISMATCH), c.state.value)
    }

    @Test fun helloSuccessGoesOnlineUsingSecondHost() = runTest {
        val f = FakeWs(mapOf("h2" to "ok"), server)
        val c = conn(f)
        c.hello("good", "Pixel")
        assertEquals(AgentState.Online(pc, setOf("input")), c.state.value)
    }

    @Test fun ownedRouteSkipsUnrelatedLanCertificateWithoutSendingCredentials() = runTest {
        val f = FakeWs(mapOf("h1" to "mismatch", "h2" to "ok"), server)
        val c = AgentConnection(listOf("h1", "h2"), 47999, fp, backgroundScope, f, continueAfterPinMismatch = true)
        c.hello("good", "Review Android")
        assertEquals(listOf("h1", "h2"), f.opened)
        assertTrue(f.sockets.first().sent.isEmpty())
        assertEquals(AgentState.Online(pc, setOf("input")), c.state.value)
        f.sockets.first().deliverClose()
        assertEquals(AgentState.Online(pc, setOf("input")), c.state.value)
        c.close()
    }

    @Test fun revokedErrorGoesFailedRevoked() = runTest {
        val c = conn(FakeWs(mapOf("h1" to "ok"), server))
        c.hello("old", "Pixel")
        assertEquals(AgentState.Failed(FailReason.REVOKED), c.state.value)
    }

    @Test fun pairReturnsToken() = runTest {
        val c = conn(FakeWs(mapOf("h1" to "ok"), server))
        assertEquals("newtok", c.pair("otp", "Pixel", "1234").getOrThrow())
        assertTrue(c.state.value is AgentState.Online)
    }

    @Test fun `a device nearby is trusted at once while the window is open`() = runTest {
        val f = FakeWs(mapOf("h1" to "ok")) { m -> if (m is Msg.Nearby) listOf(Msg.Paired("near", pc)) else emptyList() }
        val c = conn(f)
        assertEquals("near", c.nearby("Pixel").getOrThrow())
        assertEquals(Msg.Nearby("Pixel"), f.live!!.sent.first())
        assertTrue(c.state.value is AgentState.Online)
    }

    @Test fun `a device nearby waits for the owner and hears a no`() = runTest {
        val f = FakeWs(mapOf("h1" to "ok")) { m -> if (m is Msg.Nearby) listOf(Msg.NearbyWaiting) else emptyList() }
        val c = conn(f)
        val result = async { c.nearby("Pixel") }
        advanceTimeBy(60_000)
        runCurrent()
        assertTrue("still waiting after a minute", !result.isCompleted)
        f.live!!.l.onText(Wire.encode(Msg.Error("denied")))
        assertTrue(result.await().isFailure)
        assertEquals(AgentState.Failed(FailReason.DENIED), c.state.value)
    }

    @Test fun `a device nearby gives up when nobody answers`() = runTest {
        val f = FakeWs(mapOf("h1" to "ok")) { m -> if (m is Msg.Nearby) listOf(Msg.NearbyWaiting) else emptyList() }
        val c = conn(f)
        assertTrue(c.nearby("Pixel").isFailure)
        assertEquals(AgentState.Failed(FailReason.NO_ANSWER), c.state.value)
    }

    @Test fun badOtp() = runTest {
        val c = conn(FakeWs(mapOf("h1" to "ok"), server))
        assertTrue(c.pair("nope", "Pixel", "1234").isFailure)
        assertEquals(AgentState.Failed(FailReason.BAD_OTP), c.state.value)
    }

    @Test fun reconnectsAfterDropUntilClosed() = runTest {
        val f = FakeWs(mapOf("h1" to "ok"), server)
        val c = conn(f, listOf("h1"))
        c.hello("good", "Pixel")
        f.live!!.drop()
        runCurrent()
        assertEquals(AgentState.Connecting, c.state.value)
        advanceTimeBy(1_100)
        runCurrent()
        assertTrue(c.state.value is AgentState.Online)
        assertEquals(2, f.opened.size)
        c.close()
        f.live!!.drop()
        advanceTimeBy(20_000)
        assertEquals(2, f.opened.size)
        assertEquals(AgentState.Closed, c.state.value)
    }

    @Test fun aDisconnectFromTheHostDoesNotReconnectUntilOpenedAgain() = runTest {
        val f = FakeWs(mapOf("h1" to "ok"), server)
        val c = conn(f, listOf("h1")).also { it.endKey = "pc-ended" }
        c.hello("good", "Pixel")
        f.live!!.l.onText(Wire.encode(Msg.Error("disconnected", "Disconnected on the host PC")))
        f.live!!.deliverClose()
        runCurrent()
        assertEquals(AgentState.Failed(FailReason.DISCONNECTED), c.state.value)
        advanceTimeBy(60_000)
        runCurrent()
        assertEquals(1, f.opened.size)
        assertEquals(AgentState.Online(pc, setOf("input")), AgentConnection.endedByHost("pc-ended"))
        // Opening the computer again connects and forgets the ending.
        c.hello("good", "Pixel")
        assertTrue(c.state.value is AgentState.Online)
        assertEquals(null, AgentConnection.endedByHost("pc-ended"))
        c.close()
    }

    @Test fun pingsWhileOnline() = runTest {
        val f = FakeWs(mapOf("h1" to "ok"), server)
        val c = conn(f, listOf("h1"))
        c.hello("good", "Pixel")
        advanceTimeBy(10_100)
        runCurrent()
        assertTrue(f.live!!.sent.contains(Msg.Ping))
        c.close()
    }

    @Test fun incomingMessagesAreForwarded() = runTest {
        val f = FakeWs(mapOf("h1" to "ok"), server)
        val c = conn(f, listOf("h1"))
        c.hello("good", "Pixel")
        val got = async { c.incoming.first { it is Msg.Status } }
        runCurrent()
        f.live!!.l.onText(Wire.encode(Msg.Status(true, "x")))
        assertEquals(Msg.Status(true, "x"), got.await())
        c.close()
    }

    @Test fun lateCloseAfterErrorKeepsFailure() = runTest {
        val f = FakeWs(mapOf("h1" to "ok"), server)
        val c = conn(f, listOf("h1"))
        c.hello("old", "Pixel")
        f.live!!.deliverClose()
        assertEquals(AgentState.Failed(FailReason.REVOKED), c.state.value)
    }

    @Test fun lateOpenAfterTimeoutKeepsFailure() = runTest {
        val f = FakeWs(mapOf("h1" to "slow"), server)
        val c = conn(f, listOf("h1"))
        c.hello("good", "Pixel")
        assertEquals(AgentState.Failed(FailReason.UNREACHABLE), c.state.value)
        f.slow!!.l.onOpen()
        f.slow!!.deliverClose()
        assertEquals(AgentState.Failed(FailReason.UNREACHABLE), c.state.value)
    }

    @Test fun everyBinaryFrameReachesTheListener() = runTest {
        val f = FakeWs(mapOf("h1" to "ok"), server)
        val c = conn(f, listOf("h1"))
        var got = 0
        c.binaryListener = { got++ }
        c.hello("good", "Pixel")
        repeat(100) { f.live!!.l.onBinary(ByteArray(10)) }
        assertEquals(100, got)
        c.close()
    }

    @Test fun sendIfOnlineDropsWhileConnecting() = runTest {
        val f = FakeWs(mapOf("h1" to "ok"), server)
        val c = conn(f, listOf("h1"))
        assertEquals(false, c.sendIfOnline(Msg.Key(1, true)))
        c.hello("good", "Pixel")
        assertEquals(true, c.sendIfOnline(Msg.Key(1, true)))
        assertTrue(f.live!!.sent.contains(Msg.Key(1, true)))
        c.close()
    }

    @Test fun `immediate remote credentials survive paired response race`() = runTest {
        val remote = Msg.Remote("wss://relay.example", "new-device", RelayInfo.b64url(ByteArray(32) { 1 }))
        val f = FakeWs(mapOf("@relay" to "ok")) { m ->
            if (m is Msg.Pair) listOf(Msg.Paired("new-token", pc), remote) else emptyList()
        }
        val c = conn(f, listOf("@relay"))
        assertTrue(c.pair("otp", "Secpar", "1234").isSuccess)
        assertEquals(remote, c.remote.value)
        c.close()
    }

    @Test fun `a silent address does not hold up the next one`() = runTest {
        val f = FakeWs(mapOf("h1" to "slow", "h2" to "ok"), server)
        val c = conn(f)
        c.hello("good", "Pixel")
        assertEquals(AgentState.Online(pc, setOf("input")), c.state.value)
        assertEquals(listOf("h1", "h2"), f.opened)
        assertTrue("took ${testScheduler.currentTime} ms of waiting", testScheduler.currentTime < 1_000)
        assertEquals("h2", c.connectedHost)
        c.close()
    }

    @Test fun `the relay gives direct addresses a second`() = runTest {
        val f = FakeWs(mapOf("h1" to "slow", "@relay" to "ok"), server)
        val c = conn(f, listOf("h1", "@relay"))
        c.hello("good", "Pixel")
        assertEquals(AgentState.Online(pc, setOf("input")), c.state.value)
        assertTrue("the relay opened after ${testScheduler.currentTime} ms", testScheduler.currentTime in 900L..1_200L)
        assertEquals("@relay", c.connectedHost)
        c.close()
    }

    @Test fun `a direct address that opens late still beats the relay`() = runTest {
        val f = FakeWs(mapOf("h1" to "ok", "@relay" to "ok"), server)
        val c = conn(f, listOf("h1", "@relay"))
        c.hello("good", "Pixel")
        assertEquals("h1", c.connectedHost)
        assertEquals(listOf("h1"), f.opened)
        c.close()
    }
}
