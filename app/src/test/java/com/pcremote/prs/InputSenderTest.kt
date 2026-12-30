package com.pcremote.prs

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.long
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test
import java.nio.ByteBuffer

class InputSenderTest {
    private fun ev(s: String): JsonObject = Json.parseToJsonElement(s).jsonObject
    private val up = ev("""{"t":"key","code":30,"down":false}""")
    private val move = ev("""{"t":"mouse.move","dx":1,"dy":0}""")
    private fun ids(b: ByteArray?) = Json.parseToJsonElement(String(b!!)).jsonArray.map { it.jsonObject["i"]!!.jsonPrimitive.long }
    private fun answer(seen: Long) = ByteBuffer.allocate(32).putLong(24, seen).array()

    @Test fun releaseRepeatsUntilSomethingFollows() {
        val s = InputSender()
        s.payload(up, 0)
        assertEquals(listOf(20, 60, 140, 300), (0..1000).filter { s.due(it * 1000L) != null })
        s.payload(move, 2_000_000)
        assertNull("movement alone never repeats", s.due(3_000_000))
    }

    @Test fun movementDoesNotPushAReleaseOut() {
        val s = InputSender()
        s.payload(up, 0)
        for (n in 1L..74L) assertEquals(1L, ids(s.payload(move, n * 4_000)).first())
        assertEquals(listOf(74L, 75L, 76L), ids(s.payload(move, 400_000)))
    }

    @Test fun aReleaseLostInALongOutageStaysUntilTheHostHasIt() {
        val s = InputSender()
        s.onAnswer(answer(0), 0)
        s.payload(up, 0)
        assertEquals(1L, ids((0..200).map { s.payload(move, 4_000L * it) }.last()).first())
        s.onAnswer(answer(202), 900_000)
        assertEquals(3, ids(s.payload(move, 904_000)).size)
    }

    @Test fun hostThatMissedTheReleaseGetsItAgain() {
        val s = InputSender()
        s.payload(up, 0)
        assertNull("the timed repeats come first", s.onAnswer(answer(0), 10_000))
        while (s.due(500_000) != null) { /* the four timed ones */ }
        assertNull("an older host does not say", s.onAnswer(ByteArray(24), 500_000))
        assertNotNull(s.onAnswer(answer(0), 500_000))
        assertNull(s.onAnswer(answer(1), 1_000_000))
        assertNull(s.onAnswer(answer(0), 1_500_000))
    }

    @Test fun aHeldKeyIsSaidToBeHeldUntilItComesUp() {
        val s = InputSender()
        s.payload(ev("""{"t":"key","vk":65,"down":true}"""), 0)
        s.onAnswer(answer(1), 1_000)
        val sent = (1..2000).filter { s.due(it * 1000L) != null }
        assertEquals(50, sent.zipWithNext { a, b -> b - a }.max())
        s.payload(ev("""{"t":"key","vk":65,"down":false}"""), 2_000_000)
        s.onAnswer(answer(2), 2_001_000)
        assertEquals(0, (2002..5000).count { s.due(it * 1000L) != null })
    }

    @Test fun aReleaseTheHostLacksGoesOutTenTimesASecond() {
        val s = InputSender()
        s.payload(up, 0)
        s.onAnswer(answer(0), 1_000)
        assertEquals(4 + 10, (1..1300).count { s.due(it * 1000L) != null })
    }
}
