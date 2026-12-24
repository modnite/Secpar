package com.pcremote.stream2

import com.pcremote.account.FriendComputer
import com.pcremote.account.OwnedComputer
import com.pcremote.stream.OtherComputer
import org.junit.Assert.assertEquals
import org.junit.Test

class ComputerSwitchTest {
    private fun pc(id: String, online: Boolean = true, linked: Boolean = true, fp: String? = "fp-$id") =
        OwnedComputer(id, "PC $id", "windows", fp, linked, online)
    private val all = listOf(pc("a"), pc("b"), pc("c", online = false), pc("d", linked = false), pc("e", fp = null))

    @Test fun listsOnlyOtherComputersThatCanOpen() {
        val ping = { c: OwnedComputer -> if (c.id == "b") 9 else null }
        assertEquals(listOf(OtherComputer("b", "PC b", 9)), ComputerSwitch.others(all, "owned:a", null, ping))
        // Opened from the local network: known only by its certificate.
        assertEquals(listOf("b"), ComputerSwitch.others(all, "nearby:x", "fp-a", ping).map { it.id })
        // From a friend's computer, every one of your own.
        assertEquals(listOf("a", "b"), ComputerSwitch.others(all, "guest:x", null, ping).map { it.id })
        assertEquals(emptyList<OtherComputer>(), ComputerSwitch.others(emptyList(), "owned:a", null, ping))
    }

    private fun theirs(id: String, handle: String, connect: String = "ask") = FriendComputer(id, "PC $id", "windows", "u-$handle", handle, connect)

    @Test fun listsFriendsComputersWithoutTheOneOnScreen() {
        val list = listOf(theirs("z", "zoe"), theirs("b", "Bob"))
        assertEquals(listOf(OtherComputer("b", "PC b", null, "Bob"), OtherComputer("z", "PC z", null, "zoe")), ComputerSwitch.friends(list, null))
        assertEquals(listOf("z"), ComputerSwitch.friends(list, "b").map { it.id })
    }

    @Test fun saysWhoItWaitsFor() {
        assertEquals("Waiting for @bob", ComputerSwitch.line("Den", theirs("a", "bob"), answered = false))
        assertEquals("Connecting to Den…", ComputerSwitch.line("Den", theirs("a", "bob"), answered = true))
        assertEquals("Connecting to Den…", ComputerSwitch.line("Den", theirs("a", "bob", "always"), answered = false))
        assertEquals("Connecting to Den…", ComputerSwitch.line("Den", null, answered = false))
    }

    @Test fun namesTheComputer() {
        assertEquals("Connecting to Office…", ComputerSwitch.connecting("Office"))
        assertEquals("Could not connect to Office", ComputerSwitch.failed("Office"))
    }
}
