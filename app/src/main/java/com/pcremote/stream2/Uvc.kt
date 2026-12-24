package com.pcremote.stream2

/** What a USB webcam says about itself, and its pictures put back together from USB packets (USB Video Class 1.0 to 1.5). */
object Uvc {
    /** One MJPEG size: `intervals` in 100 ns, or the shortest and longest when it takes any between. */
    data class Frame(val format: Int, val index: Int, val w: Int, val h: Int, val intervals: List<Int>, val any: Boolean)

    /** A setting of the picture interface: how many bytes its endpoint carries at once. */
    data class Alt(val setting: Int, val endpoint: Int, val iso: Boolean, val bytes: Int)

    /** `version`: 0x0100, 0x0110 or 0x0150. `face`: the picture interface's number. */
    data class Camera(val version: Int, val face: Int, val frames: List<Frame>, val alts: List<Alt>)

    private const val VIDEO = 14
    private const val CONTROL = 1
    private const val STREAMING = 2

    /** The first camera with MJPEG in a device's raw descriptors, or null. */
    fun parse(raw: ByteArray): Camera? {
        fun u8(at: Int) = if (at < raw.size) raw[at].toInt() and 255 else 0
        fun u16(at: Int) = u8(at) or (u8(at + 1) shl 8)
        fun u32(at: Int) = u16(at) or (u16(at + 2) shl 16)
        var version = 0x0100
        var face = -1; var setting = 0; var sub = 0
        val frames = LinkedHashMap<Int, MutableList<Frame>>(); val alts = LinkedHashMap<Int, MutableList<Alt>>()
        var format = 0; var mjpeg = false
        var configs = 0
        var at = 0
        while (at + 2 <= raw.size) {
            val len = u8(at)
            if (len < 2 || at + len > raw.size) break
            when (u8(at + 1)) {
                2 -> if (++configs > 1) break
                4 -> if (len >= 9) { face = u8(at + 2); setting = u8(at + 3); sub = if (u8(at + 5) == VIDEO) u8(at + 6) else 0; mjpeg = false }
                0x24 -> when {
                    sub == CONTROL && u8(at + 2) == 1 && len >= 5 -> version = u16(at + 3)
                    sub != STREAMING -> {}
                    u8(at + 2) == 6 -> { format = u8(at + 3); mjpeg = true }
                    u8(at + 2) == 7 && mjpeg && len >= 26 -> {
                        val kinds = u8(at + 25)
                        val n = if (kinds == 0) 2 else kinds
                        val intervals = (0 until n).filter { 26 + it * 4 + 4 <= len }.map { u32(at + 26 + it * 4) }.filter { it > 0 }
                        frames.getOrPut(face) { mutableListOf() } += Frame(format, u8(at + 3), u16(at + 5), u16(at + 7), intervals, kinds == 0)
                    }
                    // Another format's own description ends the MJPEG one.
                    u8(at + 2) in listOf(4, 10, 12, 16, 18, 19) -> mjpeg = false
                }
                5 -> if (sub == STREAMING && len >= 7 && u8(at + 2) and 0x80 != 0) {
                    val kind = u8(at + 3) and 3
                    val most = u16(at + 4)
                    if (kind == 1) alts.getOrPut(face) { mutableListOf() } += Alt(setting, u8(at + 2), true, (most and 0x7FF) * (1 + ((most shr 11) and 3)))
                    else if (kind == 2) alts.getOrPut(face) { mutableListOf() } += Alt(setting, u8(at + 2), false, most)
                }
                // A USB 3 endpoint says how much it carries in a descriptor of its own.
                0x30 -> if (sub == STREAMING && len >= 6 && u16(at + 4) > 0) alts[face]?.lastOrNull()?.let { a ->
                    if (a.iso && a.setting == setting) alts[face]!![alts[face]!!.lastIndex] = a.copy(bytes = u16(at + 4))
                }
            }
            at += len
        }
        return frames.keys.firstOrNull { alts[it] != null }?.let { Camera(version, it, frames[it]!!, alts[it]!!) }
    }

    /** The size to ask for (as [CamCapture.pickSize]) and its interval: 30 pictures a second, or the nearest below, or above. */
    fun pick(camera: Camera, height: Int): Pair<Frame, Int>? {
        val (w, h) = CamCapture.pickSize(camera.frames.map { it.w to it.h }, height) ?: return null
        val frame = camera.frames.first { it.w == w && it.h == h }
        return frame to interval(frame)
    }

    private const val THIRTY = 333_333

    fun interval(f: Frame): Int {
        if (f.intervals.isEmpty()) return THIRTY
        if (f.any) return THIRTY.coerceIn(f.intervals.min(), f.intervals.max())
        return f.intervals.filter { it >= THIRTY - 1000 }.minOrNull() ?: f.intervals.max()
    }

    /** The smallest setting that carries what the camera asks for, or its biggest. */
    fun alt(camera: Camera, payload: Int): Alt? =
        camera.alts.filter { it.bytes >= payload }.minByOrNull { it.bytes } ?: camera.alts.maxByOrNull { it.bytes }

    /** The size of the probe and commit controls. */
    fun probeSize(version: Int) = if (version >= 0x0150) 48 else if (version >= 0x0110) 34 else 26

    fun probe(version: Int, f: Frame, interval: Int) = ByteArray(probeSize(version)).also {
        it[0] = 1 // the interval stays as asked for
        it[2] = f.format.toByte(); it[3] = f.index.toByte()
        for (i in 0..3) it[4 + i] = (interval shr (8 * i)).toByte()
    }

    fun payload(probe: ByteArray): Int =
        if (probe.size < 26) 0 else (0..3).fold(0) { n, i -> n or ((probe[22 + i].toInt() and 255) shl (8 * i)) }

    /**
     * Pictures from payloads. Each payload starts with a header; the picture's number flips between 0
     * and 1, and the last payload may say that it is the last. A picture with a damaged or missing
     * part is left out.
     */
    class Pictures(private val done: (ByteArray) -> Unit) {
        private var data = ByteArray(256 * 1024)
        private var size = 0
        private var number = -1
        private var bad = false

        /** A whole payload; [len] below 0 for one that arrived damaged. */
        fun payload(p: ByteArray, at: Int, len: Int) { start(p, at, len); end() }

        private var last = false

        /** The first part of a payload (bulk cameras, whose payloads span transfers), then [more] and [end]. */
        fun start(p: ByteArray, at: Int, len: Int) {
            if (len < 0) { bad = true; return }
            if (len < 2) return
            val header = p[at].toInt() and 255
            val info = p[at + 1].toInt()
            if (header < 2 || header > len) { bad = true; return }
            if (info and 1 != number) { finish(); number = info and 1 }
            if (info and 0x40 != 0) bad = true
            add(p, at + header, len - header)
            last = info and 2 != 0
        }

        fun more(p: ByteArray, at: Int, len: Int) = add(p, at, len)

        fun end() { if (last) finish(); last = false }

        private fun add(p: ByteArray, at: Int, len: Int) {
            if (size + len > MOST) { bad = true; return }
            if (size + len > data.size) data = data.copyOf(minOf(MOST, maxOf(data.size * 2, size + len)))
            System.arraycopy(p, at, data, size, len)
            size += len
        }

        private fun finish() {
            // The camera may pad the end, and the first picture may have started before we did.
            if (!bad && size > 4 && data[0] == 0xFF.toByte() && data[1] == 0xD8.toByte()) done(data.copyOf(size))
            size = 0; bad = false
        }

        private companion object { const val MOST = 8 * 1024 * 1024 }
    }

    /** Bulk cameras: a payload is up to [payload] bytes and ends early with a transfer that isn't full ([transfer] bytes). */
    class Bulk(private val payload: Int, private val transfer: Int, private val to: Pictures) {
        private var had = 0

        fun transfer(p: ByteArray, len: Int) {
            if (len < 0) { to.payload(p, 0, -1); had = 0; return }
            if (had == 0) to.start(p, 0, len) else to.more(p, 0, len)
            had += len
            if (len < transfer || (payload > 0 && had >= payload)) { to.end(); had = 0 }
        }
    }

    /** Many cameras leave out the Huffman tables that MJPEG always uses; a JPEG needs them. */
    fun whole(jpeg: ByteArray): ByteArray {
        var at = 2
        while (at + 4 <= jpeg.size && jpeg[at] == 0xFF.toByte()) {
            val marker = jpeg[at + 1].toInt() and 255
            if (marker == 0xC4) return jpeg
            if (marker == 0xDA) return jpeg.copyOf(at) + TABLES + jpeg.copyOfRange(at, jpeg.size)
            at += if (marker == 0xFF) 1 else 2 + (((jpeg[at + 2].toInt() and 255) shl 8) or (jpeg[at + 3].toInt() and 255))
        }
        return jpeg
    }

    private fun hex(s: String) = s.filter { !it.isWhitespace() }.chunked(2).map { it.toInt(16).toByte() }.toByteArray()

    /** The JPEG standard's example tables (Annex K.3), as one DHT segment. */
    private val TABLES = hex("""
        ffc401a2
        00 00010501010101010100000000000000 000102030405060708090a0b
        10 0002010303020403050504040000017d
        0102030004110512213141061351610722711432 8191a1082342b1c11552d1f02433627282090a161718191a25262728292a
        3435363738393a434445464748494a535455565758595a636465666768696a737475767778797a838485868788898a
        92939495969798999aa2a3a4a5a6a7a8a9aab2b3b4b5b6b7b8b9bac2c3c4c5c6c7c8c9cad2d3d4d5d6d7d8d9da
        e1e2e3e4e5e6e7e8e9eaf1f2f3f4f5f6f7f8f9fa
        01 00030101010101010101010000000000 000102030405060708090a0b
        11 00020102040403040705040400010277
        000102031104052131061241510761711322328108144291a1b1c109233352f0156272d10a162434e125f1
        1718191a262728292a35363738393a434445464748494a535455565758595a636465666768696a737475767778797a
        82838485868788898a92939495969798999aa2a3a4a5a6a7a8a9aab2b3b4b5b6b7b8b9bac2c3c4c5c6c7c8c9ca
        d2d3d4d5d6d7d8d9dae2e3e4e5e6e7e8e9eaf2f3f4f5f6f7f8f9fa
    """)
}
