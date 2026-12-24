package com.pcremote.prs

import com.pcremote.agent.Msg
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class MovePaceTest {
    private val p = MovePace()

    @Test fun aFastMouseIsMergedWithoutLosingMovement() {
        val sent = (0L until 100).flatMap { p.offer(Msg.MouseMove(1, 2), it * 1_000) } + listOfNotNull(p.due(200_000))
        assertEquals(100, sent.sumOf { (it as Msg.MouseMove).dx })
        assertEquals(200, sent.sumOf { (it as Msg.MouseMove).dy })
        assertEquals(26, sent.size)
    }

    @Test fun aClickGoesAtOnceAfterTheMovementBeforeIt() {
        p.offer(Msg.MousePos(0.1f, 0.1f), 0)
        assertEquals(emptyList<Msg>(), p.offer(Msg.MousePos(0.2f, 0.2f), 1_000))
        assertEquals(listOf(Msg.MousePos(0.2f, 0.2f), Msg.MouseButton("left", true)), p.offer(Msg.MouseButton("left", true), 1_500))
        assertNull(p.due(50_000))
    }

    @Test fun theLastMovementGoesWhenNothingFollows() {
        p.offer(Msg.MousePos(0.1f, 0.1f), 0)
        p.offer(Msg.MousePos(0.2f, 0.2f), 1_000)
        assertNull(p.due(3_000))
        assertEquals(Msg.MousePos(0.2f, 0.2f), p.due(4_000))
    }
}
