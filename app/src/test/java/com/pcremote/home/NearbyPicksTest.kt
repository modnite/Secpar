package com.pcremote.home

import com.pcremote.agent.FailReason
import com.pcremote.agent.PairedPc
import com.pcremote.discovery.LanPc
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class NearbyPicksTest {
    private val fp = "ab".repeat(32)
    private val found = LanPc("pc1", "Den", "192.168.1.9", 2, 47990, fp)
    private val saved = PairedPc("pc1", "Den", listOf("192.168.1.4"), 1, fp, "t", emptyList())

    @Test fun `a new computer is asked`() {
        assertEquals(NearbyPick.Ask(found), NearbyPicks.pick(found, emptyList()))
    }

    @Test fun `a trusted computer reconnects at its new address`() {
        val pick = NearbyPicks.pick(found, listOf(saved)) as NearbyPick.Saved
        assertEquals(listOf("192.168.1.9", "192.168.1.4"), pick.pc.hosts)
        assertEquals(47990, pick.pc.port)
    }

    @Test fun `a new certificate is asked again and an unpinned host is left out`() {
        assertTrue(NearbyPicks.pick(found, listOf(saved.copy(fingerprint = "cd".repeat(32)))) is NearbyPick.Ask)
        assertNull(NearbyPicks.pick(found.copy(fp = null), emptyList()))
        assertNull(NearbyPicks.pick(found.copy(port = 0), emptyList()))
    }

    @Test fun `failures read plainly`() {
        assertEquals("Not allowed on that computer", NearbyPicks.failure(FailReason.DENIED))
        assertEquals("No answer from that computer", NearbyPicks.failure(FailReason.NO_ANSWER))
    }
}
