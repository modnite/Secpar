package com.pcremote.stream2

import com.pcremote.agent.Msg
import org.junit.Assert.assertEquals
import org.junit.Test

class StylusModelTest {
    private val at = Msg.MousePos(0.5f, 0.5f)
    private fun button(b: String, down: Boolean) = Msg.MouseButton(b, down)

    @Test fun aComputerWithoutPensGetsTheMouse() {
        val m = StylusModel(pen = false)
        assertEquals(listOf(at), m.at(0.5f, 0.5f, down = false))
        assertEquals(listOf(at, button("left", true)), m.at(0.5f, 0.5f, down = true))
        assertEquals(listOf(at), m.at(0.5f, 0.5f, down = true, button = true))
        assertEquals(listOf(at, button("left", false)), m.at(0.5f, 0.5f, down = false))
        assertEquals(listOf(at, button("right", true)), m.at(0.5f, 0.5f, down = true, button = true))
        assertEquals(listOf(button("right", false)), m.leave())
        assertEquals(emptyList<Msg>(), m.leave())
    }

    @Test fun theButtonAloneClicksRightOnce() {
        val m = StylusModel(pen = false)
        assertEquals(listOf(at), m.at(0.5f, 0.5f, down = false, button = true))
        assertEquals(listOf(at, button("right", true), button("right", false)), m.at(0.5f, 0.5f, down = false))
        assertEquals(listOf(at), m.at(0.5f, 0.5f, down = false))
        // Held from the air to the screen: one right press, no extra click.
        m.at(0.5f, 0.5f, down = false, button = true)
        assertEquals(listOf(at, button("right", true)), m.at(0.5f, 0.5f, down = true, button = true))
        assertEquals(listOf(at, button("right", false)), m.at(0.5f, 0.5f, down = false))
    }

    @Test fun aPenKeepsPressureAndSaysWhenItLeaves() {
        val m = StylusModel(pen = true)
        assertEquals(listOf(Msg.Pen(1f, 0f, 512, 10, -5, on = true, down = true, b = false, e = true)),
            m.at(1.2f, -1f, down = true, eraser = true, pressure = 0.5f, tilt = 10 to -5))
        assertEquals(1, (m.at(0f, 0f, down = true, pressure = 0f).single() as Msg.Pen).p)
        assertEquals(listOf(Msg.Pen(0f, 0f)), m.leave())
        assertEquals(emptyList<Msg>(), m.leave())
    }

    @Test fun leaningIsToldInTwoDirections() {
        assertEquals(0 to 0, StylusModel.lean(0f, 1f))
        val half = (Math.PI / 4).toFloat()
        // The tip points up the screen: the pen leans towards the user.
        assertEquals(0 to 45, StylusModel.lean(half, 0f))
        // The tip points left: it leans right.
        assertEquals(45 to 0, StylusModel.lean(half, -(Math.PI / 2).toFloat()))
    }
}
