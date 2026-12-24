package com.pcremote.prs

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.nio.ByteBuffer

class PairedSoundTest {
    /** The same bytes the Rust test in crates/secpar-stream/src/sound.rs makes. */
    private val packet = ByteBuffer.allocate(21).putLong(1_010_000).put(byteArrayOf(0, 0, 0x27, 0x10, 0, 4)).put("thennow".toByteArray()).array()

    @Test fun aPairedPacketGivesBothPiecesOldestFirst() {
        val (spare, own) = PairedSound.pieces(8, PairedSound.PAIRED, packet)
        assertEquals(7 to 1_000_000L, spare.id to spare.captureUs)
        assertArrayEquals("then".toByteArray(), spare.opus)
        assertEquals(8 to 1_010_000L, own.id to own.captureUs)
        assertArrayEquals("now".toByteArray(), own.opus)
    }

    @Test fun aPlainPacketIsReadAsBefore() {
        val only = PairedSound.pieces(8, 0, packet).single()
        assertEquals(8 to 1_010_000L, only.id to only.captureUs)
        assertEquals(13, only.opus.size)
    }

    @Test fun brokenPacketsAreLeftOut() {
        for (n in 0..18) assertTrue("$n bytes", PairedSound.pieces(8, PairedSound.PAIRED, packet.copyOf(n)).isEmpty())
    }
}
