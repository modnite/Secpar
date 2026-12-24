package com.pcremote.stream2

import org.junit.Assert.*
import org.junit.Test

class CamVideoTest {
    private fun bytes(vararg v: Int) = ByteArray(v.size) { v[it].toByte() }
    private val sps = bytes(0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 3)

    @Test fun `a full picture starts with its parameter sets`() {
        val key = bytes(0, 0, 0, 1, 0x65, 9)
        assertArrayEquals(sps + key, CamVideo.packet(key, sps, true))
        assertArrayEquals("not twice", sps + key, CamVideo.packet(sps + key, sps, true))
        assertArrayEquals("a delimiter in front goes", sps + key, CamVideo.packet(bytes(0, 0, 0, 1, 9, 0x10) + sps + key, sps, true))
        assertArrayEquals("a short start code is made long", sps + key, CamVideo.packet(key, sps.copyOfRange(1, sps.size), true))
        assertNull("no sets yet", CamVideo.packet(key, ByteArray(0), true))
    }

    @Test fun `other pictures get a four byte start`() {
        assertArrayEquals(bytes(0, 0, 0, 1, 0x41, 5), CamVideo.packet(bytes(0, 0, 1, 0x41, 5), sps, false))
        assertArrayEquals(bytes(0, 0, 0, 1, 0x41, 5), CamVideo.packet(bytes(0, 0, 0, 1, 0x41, 5), sps, false))
        assertNull(CamVideo.packet(ByteArray(0), sps, false))
        assertNull(CamVideo.packet(bytes(7, 7, 7, 7), sps, false))
    }

    /** Left half dark and red, right half bright and blue. */
    private fun picture(w: Int, h: Int) = ByteArray(w * h * 3 / 2) { i ->
        val col = i % w
        val right = col >= w / 2
        (if (i < w * h) (if (right) 200 else 40) else if ((i - w * h) % 2 == 0) (if (right) 100 else 220) else (if (right) 230 else 90)).toByte()
    }

    @Test fun `scaling keeps the picture and its colours`() {
        for ((w, h) in listOf(1920 to 1080, 640 to 480, 1280 to 960, 1600 to 1200, 854 to 480, 176 to 144)) for ((tw, th) in listOf(1280 to 720, 1920 to 1080)) {
            val out = CamVideo.scale(picture(w, h), w, h, tw, th)
            assertEquals(tw * th * 3 / 2, out.size)
            fun at(i: Int) = out[i].toInt() and 255
            for (row in listOf(0, th / 2, th - 1)) {
                assertEquals(40, at(row * tw)); assertEquals(200, at(row * tw + tw - 1))
            }
            for (row in listOf(0, th / 2 - 1)) {
                val c = tw * th + row * tw
                assertEquals(listOf(220, 90, 100, 230), listOf(at(c), at(c + 1), at(c + tw - 2), at(c + tw - 1)))
            }
        }
    }

    @Test fun `turning twice gives the picture back`() {
        val p = ByteArray(1920 * 1080 * 3 / 2) { (it * 31 % 251).toByte() }
        val q = p.clone()
        CamCapture.turn(q, 1920, 1080)
        assertEquals(p[1920 * 1080 - 1], q[0]); assertEquals(p[p.size - 2], q[1920 * 1080]); assertEquals(p[p.size - 1], q[1920 * 1080 + 1])
        CamCapture.turn(q, 1920, 1080)
        assertArrayEquals(p, q)
    }

    @Test fun `1080p picks the size for it`() {
        val sizes = listOf(640 to 480, 1280 to 720, 1920 to 1080, 4000 to 3000)
        assertEquals(1920 to 1080, CamCapture.pickSize(sizes, 1080))
        assertEquals(1280 to 720, CamCapture.pickSize(sizes, 720))
        assertEquals("smaller than wanted", 1280 to 720, CamCapture.pickSize(sizes.take(2), 1080))
    }
}
