package com.pcremote.update

import okhttp3.OkHttpClient
import okhttp3.Request
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.security.MessageDigest

/**
 * A download that survives a bad connection, as on the desktop (crates/secpar-update/src/fetch.rs):
 * the file grows as `<name>.part`, a new try asks the server for the rest, and only a file with the
 * right SHA-256 gets the name. There is no limit on the whole download, only on silence: `http`
 * gives up a read after its read timeout.
 */
class Download(private val http: OkHttpClient, private val pauseMs: Long = 2_000) {
    class Failed(message: String) : IOException(message)

    fun run(url: String, sha256: String, size: Long, file: File, progress: (Long) -> Unit) {
        if (matches(file, sha256, size)) return progress(size)
        val part = File(file.path + ".part")
        var idle = 0
        var damaged = false
        while (true) {
            if (part.length() > size) part.delete()
            val before = part.length()
            progress(before)
            val complete = before == size || try {
                continueFrom(url, size, part, before, progress)
            } catch (e: Failed) {
                throw e
            } catch (_: IOException) {
                false
            }
            if (complete) {
                if (matches(part, sha256, size)) {
                    if (!part.renameTo(file)) throw Failed("Could not save update")
                    return
                }
                // A damaged start would stay damaged however often the rest is asked for.
                part.delete()
                if (damaged) throw Failed("Download failed its check")
                damaged = true
                continue
            }
            idle = if (part.length() > before) 1 else idle + 1
            if (idle >= TRIES) throw Failed("Download interrupted")
            Thread.sleep(pauseMs * idle)
        }
    }

    /** True once the part has every byte; false when the server or the connection stopped early. */
    private fun continueFrom(url: String, size: Long, part: File, from: Long, progress: (Long) -> Unit): Boolean {
        val request = Request.Builder().url(url).apply { if (from > 0) header("Range", "bytes=$from-") }.build()
        http.newCall(request).execute().use { response ->
            if (response.code >= 500 || response.code == 429) return false
            if (!response.isSuccessful) throw Failed("Download failed")
            // Only a 206 that starts where the file ends may be added to it. Anything else is the whole file.
            val continues = response.code == 206 && response.header("Content-Range")?.startsWith("bytes $from-") == true
            if (response.code == 206 && !continues) throw Failed("Download failed")
            var have = if (continues) from else 0L
            val out = try { FileOutputStream(part, continues) } catch (_: IOException) { throw Failed("Could not save update") }
            out.use {
                val input = response.body.byteStream()
                val buffer = ByteArray(65_536)
                while (true) {
                    val n = input.read(buffer)
                    if (n < 0) break
                    have += n
                    if (have > size) { part.delete(); throw Failed("Unexpected download size") }
                    try { out.write(buffer, 0, n) } catch (_: IOException) {
                        throw Failed(if (part.absoluteFile.parentFile!!.usableSpace < buffer.size) "Not enough space" else "Could not save update")
                    }
                    progress(have)
                }
            }
            return have == size
        }
    }

    companion object {
        /** Tries in a row that brought nothing new. */
        private const val TRIES = 4

        fun matches(file: File, sha256: String, size: Long): Boolean {
            if (file.length() != size) return false
            val digest = MessageDigest.getInstance("SHA-256")
            file.inputStream().use { input ->
                val buffer = ByteArray(65_536)
                while (true) { val n = input.read(buffer); if (n < 0) break; digest.update(buffer, 0, n) }
            }
            return digest.digest().joinToString("") { "%02x".format(it) } == sha256
        }
    }
}
