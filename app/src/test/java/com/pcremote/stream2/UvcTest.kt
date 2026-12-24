package com.pcremote.stream2

import org.junit.Assert.*
import org.junit.Test

class UvcTest {
    private fun hex(s: String) = s.filter { !it.isWhitespace() }.chunked(2).map { it.toInt(16).toByte() }.toByteArray()
    private fun le(v: Int, n: Int) = (0 until n).joinToString("") { "%02x".format(v shr (8 * it) and 255) }
    private fun frame(kind: Int, index: Int, w: Int, h: Int, vararg intervals: Int) =
        "%02x24%02x%02x00".format(26 + 4 * intervals.size, kind, index) + le(w, 2) + le(h, 2) + le(1, 4) + le(1, 4) + le(1, 4) + le(333333, 4) +
            "%02x".format(intervals.size) + intervals.joinToString("") { le(it, 4) }
    private fun face(n: Int, alt: Int, endpoints: Int, cls: Int, sub: Int) = "0904%02x%02x%02x%02x%02x0000".format(n, alt, endpoints, cls, sub)
    private fun endpoint(kind: Int, most: Int) = "070581%02x".format(kind) + le(most, 2) + "01"

    /** A webcam with a microphone: YUY2 and MJPEG, three isochronous settings. */
    private val webcam = hex("12010002ef0201406d0425080000000201010900".take(36) + "09020000040100807d" +
        face(0, 0, 1, 14, 1) + "0d240100014d00c06c0c0301" + "01" +
        face(1, 0, 0, 14, 2) + "0f240102000081000000000100" + "0000" +
        "1b240401015955593200001000800000aa00389b71100100000000" + frame(5, 1, 1280, 720, 1000000) +
        "0b2406020301010000" + "0000" + frame(7, 1, 640, 480, 333333, 666666) + frame(7, 2, 1280, 720, 166666, 333333, 400000) + frame(7, 3, 1920, 1080, 333333) +
        face(1, 1, 1, 14, 2) + endpoint(5, 192) + face(1, 2, 1, 14, 2) + endpoint(5, 0x0B20) + face(1, 3, 1, 14, 2) + endpoint(5, 0x1400) +
        face(2, 0, 0, 1, 1) + face(3, 0, 1, 1, 2) + endpoint(5, 4000))

    @Test fun `a webcam's sizes and settings are read`() {
        val c = Uvc.parse(webcam)!!
        assertEquals(0x0100, c.version); assertEquals(1, c.face)
        assertEquals(listOf(640 to 480, 1280 to 720, 1920 to 1080), c.frames.map { it.w to it.h })
        assertEquals("YUY2's frames are not MJPEG's", setOf(2), c.frames.map { it.format }.toSet())
        assertEquals(listOf(192, 1600, 3072), c.alts.map { it.bytes })
        val (hd, interval) = Uvc.pick(c, 720)!!
        assertEquals(2, hd.index); assertEquals(333333, interval)
        assertEquals(3, Uvc.pick(c, 1080)!!.first.index)
        assertEquals(2, Uvc.alt(c, 1500)!!.setting); assertEquals(3, Uvc.alt(c, 9000)!!.setting)
    }

    @Test fun `broken descriptions are not followed`() {
        for (n in webcam.indices) Uvc.parse(webcam.copyOf(n))
        assertNull(Uvc.parse(ByteArray(0))); assertNull(Uvc.parse(ByteArray(64))); assertNull(Uvc.parse(ByteArray(300) { 255.toByte() }))
        val r = java.util.Random(4)
        repeat(3000) { Uvc.parse(webcam.clone().also { b -> repeat(6) { b[r.nextInt(b.size)] = r.nextInt().toByte() } })?.let { c -> Uvc.pick(c, 720); Uvc.alt(c, 3000) } }
    }

    @Test fun `how often a camera is asked for a picture`() {
        fun f(any: Boolean, vararg i: Int) = Uvc.Frame(1, 1, 1280, 720, i.toList(), any)
        assertEquals(333333, Uvc.interval(f(true, 166666, 2000000)))
        assertEquals(400000, Uvc.interval(f(true, 400000, 2000000)))
        assertEquals("only faster ones", 200000, Uvc.interval(f(false, 166666, 200000)))
        assertEquals("only slower ones", 1000000, Uvc.interval(f(false, 1000000, 2000000)))
        assertEquals(333333, Uvc.interval(f(false)))
    }

    @Test fun `what the camera is asked and answers`() {
        val p = Uvc.probe(0x0110, Uvc.Frame(2, 3, 1920, 1080, listOf(333333), false), 333333)
        assertEquals(34, p.size); assertEquals(listOf<Byte>(1, 0, 2, 3, 0x15, 0x16, 5, 0), p.take(8))
        p[22] = 0x20; p[23] = 0x0B
        assertEquals(0x0B20, Uvc.payload(p))
        assertEquals(listOf(26, 34, 48), listOf(0x100, 0x110, 0x150).map(Uvc::probeSize))
    }

    private val got = ArrayList<ByteArray>()
    private val pictures = Uvc.Pictures { got += it }
    private fun jpeg(n: Int) = byteArrayOf(-1, 0xD8.toByte()) + ByteArray(5000) { (it + n).toByte() }
    private fun send(j: ByteArray, id: Int, eof: Boolean = true, lose: Int = -1, error: Boolean = false) = j.toList().chunked(1000).let { parts ->
        parts.forEachIndexed { i, part ->
            val last = i == parts.lastIndex
            val p = byteArrayOf(12, (0x80 or id or (if (last && eof) 2 else 0) or (if (error && i == 1) 0x40 else 0)).toByte()) + ByteArray(10) + part
            if (i == lose) pictures.payload(p, 0, -1) else { pictures.payload(byteArrayOf(9) + p, 1, p.size); pictures.payload(p, 0, 0); pictures.payload(p, 0, 12) }
        }
    }

    @Test fun `pictures come out whole or not at all`() {
        send(jpeg(1).copyOfRange(2500, 5000), 1) // the end of one that started earlier
        send(jpeg(2), 0); send(jpeg(3), 1)
        send(jpeg(4), 0, lose = 2); send(jpeg(5), 1)
        send(jpeg(6), 0, error = true); send(jpeg(7), 1, eof = false); send(jpeg(8), 0, eof = false); send(jpeg(9), 1)
        assertEquals(listOf(2, 3, 5, 7, 8, 9).map { jpeg(it).toList() }, got.map { it.toList() })
    }

    @Test fun `bulk payloads span transfers`() {
        for ((payload, transfer) in listOf(4096 to 1024, 1024 to 1024, 100_000 to 512, 0 to 2048)) {
            got.clear()
            val bulk = Uvc.Bulk(payload, transfer, pictures)
            for (n in 0..3) {
                val most = if (payload == 0) Int.MAX_VALUE else payload - 12
                val parts = jpeg(n).toList().chunked(minOf(most, 6000))
                parts.forEachIndexed { i, part ->
                    val p = (byteArrayOf(12, (n and 1 or if (i == parts.lastIndex) 2 else 0).toByte()) + ByteArray(10) + part).toList()
                    val chunks = p.chunked(transfer)
                    chunks.forEach { bulk.transfer(it.toByteArray(), it.size) }
                    if (chunks.last().size == transfer && p.size != payload) bulk.transfer(ByteArray(0), 0)
                }
            }
            assertEquals("$payload $transfer", (0..3).map { jpeg(it).toList() }, got.map { it.toList() })
        }
    }

    @Test fun `a JPEG without its tables gets the standard ones`() {
        val image = java.awt.image.BufferedImage(64, 48, java.awt.image.BufferedImage.TYPE_INT_RGB)
        for (y in 0 until 48) for (x in 0 until 64) image.setRGB(x, y, (x * 4 shl 16) or (y * 5 shl 8) or (x xor y))
        val file = java.io.ByteArrayOutputStream().also { javax.imageio.ImageIO.write(image, "jpg", it) }.toByteArray()
        assertSame("it has them", file, Uvc.whole(file))
        var bare = byteArrayOf(); var at = 2; var tables = 0
        while (true) {
            val m = file[at + 1].toInt() and 255
            if (m == 0xDA) break
            val len = 2 + ((file[at + 2].toInt() and 255 shl 8) or (file[at + 3].toInt() and 255))
            if (m == 0xC4) tables++ else bare += file.copyOfRange(at, at + len)
            at += len
        }
        assertTrue(tables > 0)
        bare = file.copyOf(2) + bare + file.copyOfRange(at, file.size)
        val a = javax.imageio.ImageIO.read(file.inputStream()); val b = javax.imageio.ImageIO.read(Uvc.whole(bare).inputStream())
        for (y in 0 until 48) for (x in 0 until 64) assertEquals(a.getRGB(x, y), b.getRGB(x, y))
        for (n in bare.indices) Uvc.whole(bare.copyOf(n))
    }
}
