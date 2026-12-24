package com.pcremote.stream2

import android.media.Image
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.os.Build
import android.os.Bundle
import android.os.Handler
import java.nio.ByteBuffer

/**
 * The camera as H.264 (docs/stream-protocol.md, Camera): this device's own encoder, full-range
 * BT.601 as the camera gives it, one packet for each picture. A full picture comes first, then only
 * when [picture] is asked for one. All of it runs on [handler]'s thread. [send] gets captureUs then the
 * picture; [broken] is called once when the encoder gives up.
 */
class CamVideo(
    private val width: Int,
    private val height: Int,
    private var kbps: Int,
    fps: Int,
    handler: Handler,
    private val send: (ByteArray) -> Unit,
    private val broken: () -> Unit,
) {
    private val codec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
    private val free = ArrayDeque<Int>()
    private var sets = ByteArray(0)
    private var open = true

    init {
        try {
            codec.setCallback(object : MediaCodec.Callback() {
                override fun onInputBufferAvailable(c: MediaCodec, index: Int) { if (open) free.addLast(index) }
                override fun onOutputBufferAvailable(c: MediaCodec, index: Int, info: MediaCodec.BufferInfo) { if (open) out(index, info) }
                override fun onOutputFormatChanged(c: MediaCodec, format: MediaFormat) {}
                override fun onError(c: MediaCodec, e: MediaCodec.CodecException) { gone() }
            }, handler)
            val rates = codec.codecInfo.getCapabilitiesForType(MediaFormat.MIMETYPE_VIDEO_AVC).encoderCapabilities
            codec.configure(MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, width, height).apply {
                setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV420Flexible)
                setInteger(MediaFormat.KEY_BIT_RATE, kbps * 1000)
                setInteger(MediaFormat.KEY_FRAME_RATE, fps)
                setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 3600)
                setInteger(MediaFormat.KEY_COLOR_RANGE, MediaFormat.COLOR_RANGE_FULL)
                setInteger(MediaFormat.KEY_COLOR_STANDARD, MediaFormat.COLOR_STANDARD_BT601_PAL)
                setInteger(MediaFormat.KEY_COLOR_TRANSFER, MediaFormat.COLOR_TRANSFER_SDR_VIDEO)
                setInteger(MediaFormat.KEY_PRIORITY, 0)
                if (Build.VERSION.SDK_INT >= 26) setInteger(MediaFormat.KEY_LATENCY, 1)
                if (Build.VERSION.SDK_INT >= 29) setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
                if (rates?.isBitrateModeSupported(MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CBR) == true)
                    setInteger(MediaFormat.KEY_BITRATE_MODE, MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CBR)
            }, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
            codec.start()
        } catch (e: Exception) {
            close()
            throw e
        }
    }

    /** Encodes an NV21 picture of [width] x [height]. False: the encoder has no room, so it was left out. */
    fun picture(nv21: ByteArray, captureUs: Long, kbps: Int, full: Boolean): Boolean {
        if (!open) return false
        try {
            if (kbps != this.kbps) {
                this.kbps = kbps
                codec.setParameters(Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, kbps * 1000) })
            }
            if (full) codec.setParameters(Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0) })
            val index = free.removeFirstOrNull() ?: return false
            val image = codec.getInputImage(index) ?: error("no image")
            fill(image, nv21, width, height)
            codec.queueInputBuffer(index, 0, width * height * 3 / 2, captureUs, 0)
        } catch (e: Exception) {
            gone()
        }
        return true
    }

    private fun out(index: Int, info: MediaCodec.BufferInfo) {
        try {
            val bytes = ByteArray(info.size)
            codec.getOutputBuffer(index)?.apply { position(info.offset); get(bytes) }
            codec.releaseOutputBuffer(index, false)
            if (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0) { sets = bytes; return }
            val picture = packet(bytes, sets, info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME != 0) ?: return
            send(ByteBuffer.allocate(8 + picture.size).putLong(info.presentationTimeUs).put(picture).array())
        } catch (e: Exception) {
            gone()
        }
    }

    private fun gone() {
        if (!open) return
        close()
        broken()
    }

    fun close() {
        open = false
        runCatching { codec.release() }
    }

    companion object {
        /** Copies NV21 into the encoder's picture, whichever way it keeps its colours. */
        fun fill(image: Image, nv21: ByteArray, w: Int, h: Int) {
            val (y, u, v) = image.planes
            for (row in 0 until h) { y.buffer.position(row * y.rowStride); y.buffer.put(nv21, row * w, w) }
            for ((plane, first) in listOf(v to w * h, u to w * h + 1)) {
                val to = plane.buffer; val step = plane.pixelStride
                var from = first
                for (row in 0 until h / 2) {
                    var at = row * plane.rowStride
                    for (col in 0 until w / 2) { to.put(at, nv21[from]); at += step; from += 2 }
                }
            }
        }

        /**
         * A picture as it goes out: Annex B with a four-byte start, a full one with its parameter
         * sets in front, which is how the host tells the two apart.
         */
        fun packet(picture: ByteArray, sets: ByteArray, full: Boolean): ByteArray? {
            if (!full) return start(picture, 0)
            sps(picture)?.let { return start(picture, it) }
            val from = sps(sets) ?: return null
            return start(sets, from)?.plus(picture)
        }

        /** Where the first sequence parameter set's start code is. */
        private fun sps(b: ByteArray): Int? =
            (0..b.size - 4).firstOrNull { b[it].toInt() == 0 && b[it + 1].toInt() == 0 && b[it + 2].toInt() == 1 && b[it + 3].toInt() and 31 == 7 }

        private fun start(b: ByteArray, from: Int): ByteArray? {
            var at = from
            while (at < b.size && b[at].toInt() == 0) at++
            if (at == b.size || b[at].toInt() != 1) return null
            return byteArrayOf(0, 0, 0) + b.copyOfRange(at, b.size)
        }

        /** The middle 16:9 of an NV21 picture scaled to [toW] x [toH]. */
        fun scale(nv21: ByteArray, w: Int, h: Int, toW: Int, toH: Int): ByteArray {
            val (x, y, cw, ch) = middle(w, h)
            val out = ByteArray(toW * toH * 3 / 2)
            plane(nv21, y * w + x, w, 1, cw, ch, out, 0, toW, toH)
            val chroma = w * h + y / 2 * w + x
            for (i in 0..1) plane(nv21, chroma + i, w, 2, cw / 2, ch / 2, out, toW * toH + i, toW / 2, toH / 2)
            return out
        }

        /** The middle 16:9 of a [w] x [h] picture on even pixels: x, y, width, height. */
        fun middle(w: Int, h: Int): List<Int> {
            val (cw, ch) = if (w * 9 > h * 16) (h * 16 / 9) to h else w to (w * 9 / 16)
            return listOf(((w - cw) / 2) and 1.inv(), ((h - ch) / 2) and 1.inv(), cw and 1.inv(), ch and 1.inv())
        }

        /** One plane, blending the four nearest samples. [step] is the distance between two samples in a row. */
        private fun plane(from: ByteArray, start: Int, stride: Int, step: Int, w: Int, h: Int, to: ByteArray, toStart: Int, toW: Int, toH: Int) {
            val xs = IntArray(toW) { (((2L * it + 1) * w * 128 / toW) - 128).toInt().coerceIn(0, (w - 1) * 256) }
            var at = toStart
            for (row in 0 until toH) {
                val y = (((2L * row + 1) * h * 128 / toH) - 128).toInt().coerceIn(0, (h - 1) * 256)
                val fy = y and 255
                val a = start + (y shr 8) * stride
                val b = if (fy == 0) a else a + stride
                for (col in 0 until toW) {
                    val x = xs[col]; val fx = x and 255
                    val l = (x shr 8) * step
                    val r = if (fx == 0) l else l + step
                    val top = (from[a + l].toInt() and 255) * (256 - fx) + (from[a + r].toInt() and 255) * fx
                    val low = (from[b + l].toInt() and 255) * (256 - fx) + (from[b + r].toInt() and 255) * fx
                    to[at] = ((top * (256 - fy) + low * fy + 32768) shr 16).toByte()
                    at += step
                }
            }
        }
    }
}
