package com.pcremote.stream2

import com.pcremote.agent.Msg
import com.pcremote.prs.Cursor
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class LocalPointerTest {
    @Test fun movesAreRelativeUntilThePcReportsItsPointer() {
        val p = LocalPointer()
        assertEquals(listOf(Msg.MouseMove(5, 5)), p.map(listOf(Msg.MouseMove(5, 5)), 100, 50, 0))
        assertNull(p.shown)
    }

    @Test fun aVisiblePointerMovesHereAndGoesOutAsPositions() {
        val p = LocalPointer()
        p.host(Cursor(50, 25, true), 0)
        val out = p.map(listOf(Msg.MouseMove(10, -5), Msg.MouseButton("left", true)), 100, 50, 1000)
        assertEquals(listOf(Msg.MousePos(0.6f, 0.4f), Msg.MouseButton("left", true)), out)
        assertEquals(Cursor(60, 20, true), p.shown)
        // a late report from before the move does not pull the pointer back
        p.host(Cursor(52, 24, true), 1100)
        assertEquals(Cursor(60, 20, true), p.shown)
        assertEquals(listOf(Msg.MousePos(0.99f, 0f)), p.map(listOf(Msg.MouseMove(500, -500)), 100, 50, 1200))
        // once the finger rests the PC's report is drawn again
        p.host(Cursor(99, 0, true), 1200 + LocalPointer.SETTLE_MS)
        assertNull(p.shown)
    }

    @Test fun aHiddenPointerKeepsRelativeMoves() {
        val p = LocalPointer()
        p.host(Cursor(50, 25, true), 0)
        p.host(Cursor(50, 25, false), LocalPointer.SETTLE_MS)
        assertEquals(listOf(Msg.MouseMove(3, 4)), p.map(listOf(Msg.MouseMove(3, 4)), 100, 50, 2000))
    }
}
