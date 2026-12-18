package com.pcremote.stream2

/**
 * Leaving a captured mouse into the black bars around the picture (desktop: letterbox.rs).
 *
 * While the host hides its pointer (a game) the mouse is captured and sends movements. When the
 * screen is wider or taller than the host's (an ultrawide host), the stream bar can sit in a black
 * bar the captured mouse could never reach. Once the host's pointer stops at the edge of its screen
 * that faces a bar and the mouse keeps pushing that way, the capture lets go. A game that keeps its
 * pointer centred (most 3D games) never reaches an edge, so it never lets go.
 */
class LetterboxEscape {
    private var pushX = 0f
    private var pushY = 0f

    fun reset() { pushX = 0f; pushY = 0f }

    /** One captured movement. `hostX/hostY` is the host's pointer in stream pixels, `w/h` the stream,
     * `left/top/picW/picH` where the picture is drawn in a `boxW`×`boxH` view. True: let go. */
    fun moved(dx: Float, dy: Float, hostX: Int, hostY: Int, w: Int, h: Int,
              left: Int, top: Int, picW: Int, picH: Int, boxW: Int, boxH: Int): Boolean {
        if (w <= 0 || h <= 0 || picW <= 0 || picH <= 0) { reset(); return false }
        fun side(d: Float, pos: Int, len: Int, before: Int, after: Int) = when {
            d < 0 && pos <= 1 && before >= MIN_BAR -> -1f
            d > 0 && pos >= len - 2 && after >= MIN_BAR -> 1f
            else -> 0f
        }
        val sx = side(dx, hostX, w, left, boxW - left - picW)
        val sy = side(dy, hostY, h, top, boxH - top - picH)
        pushX = if (sx == 0f || pushX * sx < 0) 0f else pushX + dx
        pushY = if (sy == 0f || pushY * sy < 0) 0f else pushY + dy
        if (kotlin.math.abs(pushX) >= PUSH || kotlin.math.abs(pushY) >= PUSH) { reset(); return true }
        return false
    }

    companion object {
        /** How far the mouse has to keep pushing past the edge. */
        const val PUSH = 160f
        /** A bar thinner than this (pixels) is not worth leaving into. */
        const val MIN_BAR = 8

        /** The host's pointer is off the streamed screen (on another of its monitors): not a game hiding it. */
        fun offScreen(x: Int, y: Int, w: Int, h: Int) = w > 0 && h > 0 && (x < 0 || y < 0 || x >= w || y >= h)
    }
}
