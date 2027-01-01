package com.pcremote.agent

import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.launch
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class MetTest {
    private val a = "a".repeat(64)
    private val b = "b".repeat(64)
    private val c = "c".repeat(64)
    private val caps = setOf("seal", "intro")
    @After fun tearDown() = Met.forgetAll()

    @Test fun onlyAddressesReachableFromAnywhereCount() {
        for (ok in listOf("8.8.8.8:48997", "[2a00:1450::1]:48997")) assertTrue(ok, Met.isPublic(ok))
        for (no in listOf("192.168.1.2:48997", "10.0.0.1:48997", "100.64.0.1:48997", "127.0.0.1:48997", "[fe80::1]:48997", "[fd00::1]:48997",
            "8.8.8.8:80", "8.8.8.8", "example.com:48997", "224.0.0.1:48997", "0.0.0.0:48997", "")) assertFalse(no, Met.isPublic(no))
    }

    @Test fun ownComputersIntroduceEachOtherAndFriendsNeverHearOfFriends() {
        Met.greet(a, "pcA", true, caps)
        Met.heard(a, Msg.Ways(listOf("8.8.8.8:40000")))
        // A friend's computer: an own one may introduce it.
        assertEquals(listOf(Msg.WaysSub, Msg.IntroRoom("pcA")), Met.greet(b, "pcB", false, caps))
        // Another friend's hears only of the own one.
        assertEquals(listOf(Msg.WaysSub, Msg.IntroRoom("pcA")), Met.greet(c, "pcC", false, caps))
        Met.heard(a, Msg.IntroRoom("pcB", "dev", "key"))
        assertEquals(listOf(a), Met.introducers(b).map { it.fingerprint })
        assertTrue(Met.introducers(c).isEmpty())
        val said = Met.greet(b, "pcB", false, caps)
        assertEquals(Msg.IntroWait("pcA", listOf("8.8.8.8:40000"), a, "dev", "key"), said.last())
    }

    @Test fun anEmptyListKeepsTheOldAddressAndANewOneIsWorthATry() {
        Met.greet(a, "pcA", true, caps)
        Met.heard(a, Msg.Ways(listOf("8.8.8.8:40000")))
        Met.came(a, byRelay = true)
        Met.heard(a, Msg.Ways(emptyList()))
        Met.heard(a, Msg.Ways(listOf("8.8.8.8:40000", "[2a00:1450::1]:48997")))
        assertTrue(Met.get(a).far)
        Met.heard(a, Msg.Ways(listOf("9.9.9.9:40000")))
        assertFalse(Met.get(a).far)
        assertEquals(listOf("9.9.9.9:40000"), Met.get(a).at)
    }

    @Test fun friendsComputersComeBackWithAPassAndNothingStaysAfterSigningOut() {
        Met.ledTo(b, "pcB", Met.Friend("computer", "https://relay.example.com", setOf("view", "audio")))
        assertNull(Met.withoutAccounts("computer"))
        Met.heard(b, Msg.Ways(emptyList(), "pass"))
        assertEquals(b, Met.withoutAccounts("computer")?.first)
        Met.forgetAll()
        assertNull(Met.withoutAccounts("computer"))
    }

    @Test fun savedEncryptedAndReadBack() {
        val kv = object : KeyValue {
            @Volatile var v: String? = null
            override fun get(key: String) = v
            override fun put(key: String, value: String?) { v = value }
        }
        val box = object : SecretBox {
            override fun seal(plain: String) = "x" + plain.reversed()
            override fun open(sealed: String) = sealed.drop(1).reversed()
        }
        Met.keepIn(kv, box)
        Met.greet(a, "pcA", true, caps)
        for (i in 0..50) if (kv.v == null) Thread.sleep(20)
        assertTrue(kv.v!!.startsWith("x"))
        Met.keepIn(kv, box)
        assertEquals("pcA", Met.get(a).pc)
    }

    @Test fun framesSurviveAnyCut() {
        for (size in listOf(0, 5, 125, 126, 65_535, 65_536, 200_000)) {
            val body = ByteArray(size) { it.toByte() }
            val packed = Frames.pack(2, body) + Frames.pack(1, "hé".toByteArray())
            val said = ArrayList<Frames.Said>()
            val f = Frames()
            for (at in packed.indices step 1_000) f.take(packed.copyOfRange(at, minOf(at + 1_000, packed.size)), said)
            assertTrue((said[0] as Frames.Said.Binary).bytes.contentEquals(body))
            assertEquals("hé", (said[1] as Frames.Said.Text).text)
        }
    }

    /** Records when each way starts; nothing answers except [works]. */
    private class Ways(val works: String?, val now: () -> Long) : WsFactory {
        val at = LinkedHashMap<String, Long>()
        override fun open(host: String, port: Int, fingerprint: String, listener: WsListener): Ws {
            at[host] = now()
            val ws = object : Ws {
                override fun send(text: String): Boolean { if ("hello" in text) listener.onText(Wire.encode(Msg.Welcome(1, PcInfo("id", "PC"), emptyList()))); return true }
                override fun send(bytes: ByteArray) = true
                override fun close() {}
            }
            if (host == works) listener.onOpen() else if (host == "lan") listener.onFailure(java.net.ConnectException(), false)
            return ws
        }
    }
    private fun far(vararg at: String) = at.map { "@known $it" }

    @Test fun savedAddressesStartAtOnceBesideTheLocalNetwork() = runTest {
        val w = Ways("@known 8.8.8.8:40000") { testScheduler.currentTime }
        val conn = AgentConnection(listOf("lan", RELAY_HOST), 1, a, backgroundScope, w, far = { far("8.8.8.8:40000") })
        conn.hello("t", "d")
        assertEquals(mapOf("@known 8.8.8.8:40000" to 0L), w.at.filterKeys { it != "lan" })
        assertEquals(RELAY_HOST, conn.connectedHost)
        conn.close()
    }

    @Test fun theMeetingPointWaitsForSavedWaysButNotWhenItWasTheLastToWork() = runTest {
        val w = Ways(RELAY_HOST) { testScheduler.currentTime }
        fun conn() = AgentConnection(listOf("lan", RELAY_HOST), 1, a, backgroundScope, w, far = { far("8.8.8.8:40000") })
        conn().run { hello("t", "d"); close() }
        assertTrue("${w.at}", w.at.getValue(RELAY_HOST) in 900L..1_200L) // the 200 ms after "lan" are only on the test's clock
        assertTrue(Met.get(a).far)
        val before = testScheduler.currentTime
        conn().run { hello("t", "d"); close() }
        assertEquals(before, w.at.getValue(RELAY_HOST))
    }

    @Test fun anotherComputerAtTheSavedAddressIsNoWarning() = runTest {
        val w = object : WsFactory {
            val good = Ways(RELAY_HOST) { 0 }
            override fun open(host: String, port: Int, fingerprint: String, listener: WsListener): Ws {
                val ws = good.open(host, port, fingerprint, listener)
                if (isFar(host)) listener.onFailure(javax.net.ssl.SSLHandshakeException("pin"), true)
                return ws
            }
        }
        val conn = AgentConnection(listOf(RELAY_HOST), 1, a, backgroundScope, w, far = { far("8.8.8.8:40000") })
        conn.hello("t", "d")
        assertTrue(conn.state.value is AgentState.Online)
        conn.close()
    }
}
