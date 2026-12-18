package com.pcremote.prs

/** Scales 16-bit little-endian PCM in place. The slider is perceptual: gain is its square. */
object PcmGain {
    fun apply(pcm: ByteArray, size: Int, volume: Float) {
        val g = volume.coerceIn(0f, 1f).let { it * it }
        var i = 0
        while (i + 1 < size) {
            val s = ((pcm[i].toInt() and 0xFF) or (pcm[i + 1].toInt() shl 8)).toShort()
            val v = (s * g).toInt().coerceIn(Short.MIN_VALUE.toInt(), Short.MAX_VALUE.toInt())
            pcm[i] = v.toByte(); pcm[i + 1] = (v shr 8).toByte()
            i += 2
        }
    }
}
