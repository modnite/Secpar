package com.pcremote.home

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap

/**
 * Preview frames from a host: `[0x02][picture]`. Current hosts send a sharp WebP up to 1280 px wide
 * (asked for with `thumb.sub` `hd`), older ones a 320 px JPEG; BitmapFactory reads both.
 */
object Thumbs {
    /** Hosts send at most 1280 px wide; a portrait screen can be taller. */
    private const val MAX_SIDE = 2048

    fun decode(frame: ByteArray): ImageBitmap? {
        if (frame.size < 3 || frame[0].toInt() != 2) return null
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(frame, 1, frame.size - 1, bounds)
        if (bounds.outWidth <= 0 || bounds.outHeight <= 0 || bounds.outWidth > MAX_SIDE || bounds.outHeight > MAX_SIDE) return null
        val bitmap = BitmapFactory.decodeByteArray(frame, 1, frame.size - 1, BitmapFactory.Options().apply { inPreferredConfig = Bitmap.Config.ARGB_8888 }) ?: return null
        // Small tiles shrink the big picture a lot: mipmaps keep them smooth instead of grainy.
        bitmap.setHasMipMap(true)
        return bitmap.asImageBitmap()
    }
}
