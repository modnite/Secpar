package com.pcremote.account

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import java.io.ByteArrayOutputStream
import java.io.File
import java.util.concurrent.ConcurrentHashMap

/**
 * Profile photos, as on the desktop: the lists from the account service carry each person's photo
 * version, missing ones are downloaded in the background and kept as `avatars/<username>-<version>.png`,
 * 128 px square. Anything that draws a person asks by username and falls back to the initial.
 */
object Avatars {
    val VERSION = Regex("[a-f0-9]{12}")
    private val USER = Regex("[a-z0-9_]{3,30}")
    /** Side of the square photo the app uploads, and of the copy kept on the phone. */
    const val UPLOAD_SIDE = 256
    private const val KEPT_SIDE = 128
    const val MAX_UPLOAD = 256 * 1024

    /** Where photos are kept. Set once by the app; null in plain JVM tests, which then keep nothing. */
    @Volatile var dir: File? = null
    private val current = ConcurrentHashMap<String, String>()
    private val none = ConcurrentHashMap.newKeySet<String>()
    private val tried = ConcurrentHashMap<String, Long>()
    private val bitmaps = ConcurrentHashMap<String, ImageBitmap>()
    private val changes = MutableStateFlow(0L)
    /** Changes whenever a photo appears or goes, so screens draw again. */
    val revision: StateFlow<Long> = changes

    private fun key(handle: String) = handle.trim().removePrefix("@").lowercase().takeIf { USER.matches(it) }
    private fun file(h: String, v: String) = dir?.let { File(it, "$h-$v.png") }

    /** What the service said about one person's photo: its version, or null for none. */
    fun note(handle: String, version: String?) {
        val h = key(handle) ?: return
        val v = version?.takeIf { VERSION.matches(it) }
        val before = current[h]
        if (v == null) {
            current.remove(h)
            if (none.add(h)) { removeOthers(h, null); if (before != null) changes.value++ }
        } else {
            none.remove(h)
            current[h] = v
            if (before != v) changes.value++
        }
    }
    /** Forgets every person, as on sign out. Files stay for the next sign in. */
    fun clear() { current.clear(); none.clear(); tried.clear(); changes.value++ }

    /** The photo file for this username: the current one, or while a new one downloads, the old one. */
    fun fileFor(handle: String): File? {
        val h = key(handle) ?: return null
        if (h in none) return null
        current[h]?.let { v -> file(h, v)?.takeIf { it.isFile }?.let { return it } }
        return dir?.listFiles()?.firstOrNull { it.name.startsWith("$h-") && it.name.endsWith(".png") && VERSION.matches(it.name.substring(h.length + 1, it.name.length - 4)) }
    }
    /** The photo as a picture to draw, decoded once per file. */
    fun bitmap(handle: String): ImageBitmap? {
        val f = fileFor(handle) ?: return null
        bitmaps[f.path]?.let { return it }
        val decoded = runCatching { BitmapFactory.decodeFile(f.path)?.asImageBitmap() }.getOrNull() ?: return null
        bitmaps[f.path] = decoded
        return decoded
    }

    private fun removeOthers(h: String, keep: File?) {
        dir?.listFiles()?.filter { it.name.startsWith("$h-") && it.name.endsWith(".png") && it != keep }?.forEach { bitmaps.remove(it.path); it.delete() }
    }

    /** The centre square of a picture, at [side] pixels. */
    fun square(source: Bitmap, side: Int): Bitmap {
        val edge = minOf(source.width, source.height)
        val cropped = Bitmap.createBitmap(source, (source.width - edge) / 2, (source.height - edge) / 2, edge, edge)
        return Bitmap.createScaledBitmap(cropped, side, side, true)
    }

    /** Keeps a downloaded (or just uploaded) photo and makes it the one shown. */
    fun store(handle: String, version: String, bytes: ByteArray): Boolean {
        val h = key(handle) ?: return false
        if (!VERSION.matches(version)) return false
        val target = file(h, version) ?: return false
        val image = BitmapFactory.decodeByteArray(bytes, 0, bytes.size) ?: return false
        target.parentFile?.mkdirs()
        val part = File(target.path + ".part")
        part.outputStream().use { square(image, KEPT_SIDE).compress(Bitmap.CompressFormat.PNG, 100, it) }
        if (!part.renameTo(target)) { part.delete(); return false }
        removeOthers(h, target)
        changes.value++
        return true
    }

    /** A picture the person picked, made into the photo the service takes: its centre square, 256 px, JPEG. */
    fun prepare(source: Bitmap): ByteArray? {
        if (source.width < 16 || source.height < 16) return null
        val small = square(source, UPLOAD_SIDE)
        for (quality in intArrayOf(88, 75, 60)) {
            val out = ByteArrayOutputStream()
            small.compress(Bitmap.CompressFormat.JPEG, quality, out)
            if (out.size() <= MAX_UPLOAD) return out.toByteArray()
        }
        return null
    }

    /** Downloads photos the lists named that are not on the phone yet. A failed one waits five minutes. */
    fun fetchMissing(scope: CoroutineScope, service: AccountService) {
        if (dir == null) return
        val now = System.currentTimeMillis()
        for ((h, v) in current.entries.toList()) {
            if (file(h, v)?.isFile == true) continue
            val k = "$h-$v"
            if ((tried[k] ?: 0L) > now - 300_000) continue
            tried[k] = now
            scope.launch(Dispatchers.IO) {
                try { store(h, v, service.photo(h, v)) }
                catch (e: CancellationException) { throw e }
                catch (_: Exception) {}
            }
        }
    }
}

/** This person's photo, redrawn when it arrives or changes. Null: show the initial. */
@Composable
fun rememberAvatar(handle: String): ImageBitmap? {
    val revision by Avatars.revision.collectAsState()
    return remember(handle, revision) { Avatars.bitmap(handle) }
}
