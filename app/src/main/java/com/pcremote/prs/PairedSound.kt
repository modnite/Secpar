package com.pcremote.prs

import java.nio.ByteBuffer

/**
 * AUDIO packets on a link that loses some: with [PAIRED] set, a packet also carries the one before
 * it. The client asks for that in its REPORT ([TWICE]) for a minute after each lost packet.
 */
internal object PairedSound {
    const val PAIRED = 1
    const val TWICE = 4
    const val TWICE_FOR_US = 60_000_000L

    /** What the packet holds, oldest first; empty when it is broken. */
    fun pieces(number: Int, flags: Int, plain: ByteArray): List<AudioPacket> {
        if (plain.size <= 8) return emptyList()
        val b = ByteBuffer.wrap(plain)
        val captureUs = b.getLong()
        if (flags and PAIRED == 0) return listOf(AudioPacket(number, captureUs, plain.copyOfRange(8, plain.size)))
        if (b.remaining() < 6) return emptyList()
        val age = b.getInt().toLong() and 0xffff_ffffL
        val own = 14 + (b.getShort().toInt() and 0xffff)
        if (own >= plain.size) return emptyList()
        val packet = AudioPacket(number, captureUs, plain.copyOfRange(own, plain.size))
        return if (own == 14) listOf(packet) else listOf(AudioPacket(number - 1, captureUs - age, plain.copyOfRange(14, own)), packet)
    }
}
