package com.pcremote.prs

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class MarksTest {
    private var now = 0L
    private val set = mutableListOf<Int>()
    private val marks = Marks({ now }) { set += it }
    private val sound = byteArrayOf(0x14, 0)
    private val camera = byteArrayOf(0x1C, 0)

    /** One second of a stream: ten packets out, 30 expected at the computer. */
    private fun second(lost: Int, heard: Boolean = true): Marks.Change? {
        var change: Marks.Change? = null
        repeat(10) {
            now += 100_000_000
            marks.send(sound, true) {}
            change = marks.report(if (heard) 3 else 0, if (it == 0) lost else 0) ?: change
        }
        return change
    }

    @Test fun `marks by what a packet carries, and only once a path answered`() {
        marks.send(sound, false) {}
        assertEquals(emptyList<Int>(), set)
        marks.path("good-1/a")
        marks.send(sound, true) {}; marks.send(camera, true) {}; marks.send(camera, true) {}; marks.send(sound, false) {}
        assertEquals(listOf(46 shl 2, 34 shl 2, 0), set)
    }

    @Test fun `a clean path keeps its marks`() {
        marks.path("good-2/a")
        repeat(20) { assertNull(second(0)) }
        assertEquals(listOf(46 shl 2), set)
    }

    @Test fun `loss that goes away without marks turns them off and is remembered`() {
        marks.path("bad-1/a")
        val seen = (1..11).mapNotNull { second(if (set.last0() != 0) 10 else 0) } + (1..6).mapNotNull { second(if (set.last0() != 0) 10 else 0) }
        assertEquals(listOf(Marks.Change.PAUSED, Marks.Change.AGAIN, Marks.Change.OFF), seen)
        val later = mutableListOf<Int>()
        Marks({ now }) { later += it }.apply { path("bad-1/a"); send(sound, true) {} }
        assertEquals("not tried there again", emptyList<Int>(), later)
    }

    @Test fun `loss that stays without marks brings them back`() {
        marks.path("lossy-1/a")
        assertEquals(listOf(Marks.Change.PAUSED, Marks.Change.AGAIN), (1..20).mapNotNull { second(10) })
        assertEquals(46 shl 2, set.last())
    }

    @Test fun `silence stops the first try early`() {
        marks.path("silent-1/a")
        assertNull(second(0, heard = false))
        assertEquals(Marks.Change.PAUSED, second(0, heard = false))
    }

    @Test fun `a network is this device's and the computer's`() {
        val pc = java.net.InetSocketAddress("192.168.1.20", 5000)
        assertEquals("192.168.1/192.168.1", Marks.network("192.168.1.7", pc, false))
        assertEquals("10.0.0/relay", Marks.network("10.0.0.7", pc, true))
    }

    private fun List<Int>.last0() = lastOrNull() ?: 0
}
