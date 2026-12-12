package com.pcremote.stream2

import android.graphics.Bitmap
import android.view.PointerIcon
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import kotlin.math.roundToInt

/**
 * The host's pointer shape as this device's own mouse pointer, while a mouse is over the picture.
 * The system moves it, so it never trails the mouse, and the painted pointer stays hidden, so
 * there is only one. Touch, the trackpad and TV remotes keep the painted pointer.
 */
class HostPointer {
    /** A shape from the host: its picture, with the hot spot in its pixels. */
    class Shape(val id: Int, val bitmap: Bitmap, val hx: Int, val hy: Int, val name: String? = null) {
        val image: ImageBitmap = bitmap.asImageBitmap()
    }

    private val icons = object : LinkedHashMap<Long, PointerIcon>(16, 0.75f, true) {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<Long, PointerIcon>?) = size > KEEP
    }

    /** The shape at `scale` screen pixels per stream pixel (the picture's scale times the zoom). */
    fun icon(shape: Shape, scale: Float): PointerIcon {
        val step = step(scale)
        return icons.getOrPut(shape.id.toLong() shl 16 or step.toLong()) {
            val s = size(shape.bitmap.width, shape.bitmap.height, shape.hx, shape.hy, step / STEPS)
            val bitmap = if (s[0] == shape.bitmap.width && s[1] == shape.bitmap.height) shape.bitmap
                else Bitmap.createScaledBitmap(shape.bitmap, s[0], s[1], step < STEPS)
            PointerIcon.create(bitmap, s[2].toFloat(), s[3].toFloat())
        }
    }

    companion object {
        private const val KEEP = 24
        private const val STEPS = 8f
        /** The largest pointer made, in pixels each way. */
        const val MAX_SIDE = 256

        /** Eighths, so a pinch makes a few pointers rather than one a frame. */
        fun step(scale: Float): Int = (scale.coerceIn(0.125f, 16f) * STEPS).roundToInt()

        /** Width, height and hot spot of a `w`×`h` shape shown at `scale`, at most [MAX_SIDE] each way. */
        fun size(w: Int, h: Int, hx: Int, hy: Int, scale: Float): IntArray {
            val f = minOf(scale, MAX_SIDE.toFloat() / maxOf(w, h, 1))
            val sw = maxOf(1, (w * f).roundToInt()); val sh = maxOf(1, (h * f).roundToInt())
            val x = (hx.coerceIn(0, maxOf(0, w - 1)) * sw / maxOf(1, w)).coerceIn(0, sw - 1)
            val y = (hy.coerceIn(0, maxOf(0, h - 1)) * sh / maxOf(1, h)).coerceIn(0, sh - 1)
            return intArrayOf(sw, sh, x, y)
        }

        /** A standard cursor's CSS name (`cursor.shape` `name`) as this device's own pointer type. */
        fun systemType(name: String?): Int? = when (name) {
            "default" -> PointerIcon.TYPE_ARROW
            "text" -> PointerIcon.TYPE_TEXT
            "wait", "progress" -> PointerIcon.TYPE_WAIT
            "crosshair" -> PointerIcon.TYPE_CROSSHAIR
            "pointer" -> PointerIcon.TYPE_HAND
            "help" -> PointerIcon.TYPE_HELP
            "not-allowed" -> PointerIcon.TYPE_NO_DROP
            "move" -> PointerIcon.TYPE_ALL_SCROLL
            "ns-resize" -> PointerIcon.TYPE_VERTICAL_DOUBLE_ARROW
            "ew-resize" -> PointerIcon.TYPE_HORIZONTAL_DOUBLE_ARROW
            "nwse-resize" -> PointerIcon.TYPE_TOP_LEFT_DIAGONAL_DOUBLE_ARROW
            "nesw-resize" -> PointerIcon.TYPE_TOP_RIGHT_DIAGONAL_DOUBLE_ARROW
            else -> null
        }

        /** Lock the mouse once the host has hidden its pointer this long (a pointer hidden while typing blinks back). */
        const val HIDDEN_MS = 250L
    }
}
