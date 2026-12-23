package com.pcremote.prs

import java.nio.ByteBuffer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class DelayTest {
    private fun answer(hostUs: Long, vararg tenths: Int) = ByteBuffer.allocate(32 + tenths.size * 2).putLong(hostUs)
        .also { b -> b.position(32); tenths.forEach { b.putShort(it.toShort()) } }.array()

    @Test fun the_host_and_network_parts_add_up_across_two_clocks() {
        val d = Delay()
        assertNull(d.arrival())
        d.answer(1_000_000, 6_000, answer(91_000_000 - 3_000, 20, 40, 50))
        d.frame(1_000_000, 91_000_000 - 14_000)
        assertEquals(Delay.Arrival(listOf(2f, 4f, 5f), 3f), d.arrival())
        d.answer(1_500_000, 6_000, answer(91_500_000 - 3_000, 0, 0, 0))
        assertEquals("a still screen keeps the last numbers", Delay.Arrival(listOf(2f, 4f, 5f), 3f), d.arrival())
    }

    @Test fun an_older_host_has_one_row_and_unmeasured_parts_have_none() {
        val d = Delay()
        d.answer(1_000_000, 4_000, answer(5_000_000 - 2_000))
        d.frame(1_000_000, 5_000_000 - 20_000)
        assertEquals(listOf("Host and network" to 20f, "Decode" to 4f), Delay.parts(d.arrival(), 4f, null))
        assertEquals(listOf("Capture", "Encode", "Send", "Network", "Decode", "Display"),
            Delay.parts(Delay.Arrival(listOf(2f, 4f, 5f), 3f), 4f, 8f).map { it.first })
        assertEquals(emptyList<Any>(), Delay.parts(null, null, null))
        assertEquals("<1 ms" to "13 ms", Delay.label(0.2f) to Delay.label(12.6f))
    }
}
