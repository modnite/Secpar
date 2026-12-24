package com.pcremote.prs

/** Tells a silent host from lost packets: packet numbers go on by one while the capture time jumps. */
internal object SoundPause {
    private const val JUMP_US = 20_000L

    fun before(lastId: Int, lastCaptureUs: Long, id: Int, captureUs: Long) =
        id == lastId + 1 && captureUs - lastCaptureUs >= JUMP_US
}
