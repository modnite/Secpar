package com.pcremote.remote

import com.pcremote.prs.Prs
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.net.InetSocketAddress
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit

class SendLineTest {
    private fun packet(typ: Int, n: Int) = byteArrayOf(((Prs.VERSION shl 4) or typ).toByte(), n.toByte())
    private fun channel(typ: Int, n: Int) = TurnClient.channelData(0x4001, packet(typ, n))
    private fun indication(typ: Int) = StunMsg(TurnClient.SEND_INDICATION)
        .add(StunMsg.XOR_PEER_ADDRESS, StunMsg.xorAddr(InetSocketAddress("192.0.2.1", 5))).add(TurnClient.DATA, packet(typ, 0)).encode()

    @Test fun knowsCameraPacketsInBothFramings() {
        assertTrue(SendLine.isPicture(channel(Prs.CAM, 0))); assertFalse(SendLine.isPicture(channel(Prs.INPUT, 0)))
        assertTrue(SendLine.isPicture(indication(Prs.CAM))); assertFalse(SendLine.isPicture(indication(Prs.INPUT)))
        assertFalse(SendLine.isPicture(StunMsg(StunMsg.REFRESH).encode()))
    }

    @Test(timeout = 5_000) fun aStalledLinkNeverHoldsTheSenderAndLosesTheCameraFirst() {
        val line = SendLine(room = 4)
        line.add(channel(Prs.INPUT, 0)); line.add(channel(Prs.CAM, 1)); line.add(channel(Prs.CAM, 2)); line.add(channel(Prs.INPUT, 3))
        line.add(channel(Prs.INPUT, 4)) // in place of 1
        line.add(channel(Prs.CAM, 5))   // in place of 2
        line.add(channel(Prs.INPUT, 6)) // in place of 5
        line.add(channel(Prs.CAM, 7))   // no room
        line.add(channel(Prs.INPUT, 8)) // in place of the oldest
        assertEquals(listOf(3, 4, 6, 8), List(4) { line.take()!![5].toInt() })
        val next = CompletableFuture.supplyAsync { line.take() }
        line.add(channel(Prs.INPUT, 9))
        assertEquals(9, next.get(2, TimeUnit.SECONDS)!![5].toInt())
        val end = CompletableFuture.supplyAsync { line.take() }
        line.close()
        assertNull(end.get(2, TimeUnit.SECONDS)); line.add(channel(Prs.INPUT, 10)); assertNull(line.take())
    }
}
