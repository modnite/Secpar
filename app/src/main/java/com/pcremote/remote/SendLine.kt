package com.pcremote.remote

import com.pcremote.prs.Prs
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.withLock

/**
 * Framed messages waiting for the TLS link's writer. A stalled TCP connection keeps its writer
 * waiting for seconds; whoever sends must not wait with it. When the line is full the oldest camera
 * packet goes first, then the oldest of anything.
 */
internal class SendLine(private val room: Int = 256) {
    private val line = ArrayDeque<ByteArray>()
    private var closed = false
    private val lock = ReentrantLock()
    private val changed = lock.newCondition()

    fun add(b: ByteArray) = lock.withLock {
        if (closed) return
        if (line.size >= room) {
            val at = line.indexOfFirst(::isPicture)
            if (at < 0 && isPicture(b)) return
            line.removeAt(maxOf(at, 0))
        }
        line.addLast(b)
        changed.signal()
    }

    /** Waits for the next message; null once closed. */
    fun take(): ByteArray? = lock.withLock {
        while (line.isEmpty() && !closed) changed.await()
        if (closed) null else line.removeFirst()
    }

    fun close() = lock.withLock { closed = true; line.clear(); changed.signalAll() }

    companion object {
        /** Camera or video inside ChannelData, or in a Send indication as [TurnClient.send] builds it. */
        fun isPicture(b: ByteArray): Boolean {
            val at = when {
                b.size > 4 && b[0].toInt() and 0xC0 == 0x40 -> 4
                b.size > 36 && b[0].toInt() == 0 && b[1].toInt() == TurnClient.SEND_INDICATION -> 36
                else -> return false
            }
            return isPicturePacket(b[at])
        }

        /** By a stream packet's first byte. */
        fun isPicturePacket(first: Byte) = (first.toInt() and 0x0F).let { it == Prs.CAM || it == Prs.VIDEO || it == Prs.FEC }
    }
}
