package com.pcremote.update

import okhttp3.OkHttpClient
import org.junit.After
import org.junit.Assert.*
import org.junit.Test
import java.io.File
import java.net.ServerSocket
import java.nio.file.Files
import java.util.concurrent.TimeUnit
import kotlin.concurrent.thread

class DownloadTest {
    private val data = ByteArray(200_000) { (it * 31 + it / 251).toByte() }
    private val hash = java.security.MessageDigest.getInstance("SHA-256").digest(data).joinToString("") { "%02x".format(it) }
    private val dir: File = Files.createTempDirectory("secpar-download").toFile()
    private val file = File(dir, "update.apk")
    private val part = File(dir, "update.apk.part")
    private val asked = java.util.Collections.synchronizedList(mutableListOf<Long?>())
    private var server: ServerSocket? = null

    @After fun close() { server?.close(); dir.deleteRecursively() }

    /** Each connection gets the next answer, the last one again after that: a number cuts the
     *  answer after that many bytes, "stall" goes quiet, "503" and the like are only a status. */
    private fun download(vararg script: Any): Result<List<Long>> {
        asked.clear()
        val socket = ServerSocket(0).also { server?.close(); server = it }
        thread(isDaemon = true) {
            var turn = 0
            while (true) {
                val client = try { socket.accept() } catch (_: Exception) { return@thread }
                val how = script[minOf(turn++, script.size - 1)]
                thread(isDaemon = true) {
                    client.use {
                        val reader = it.getInputStream().bufferedReader()
                        val head = generateSequence { reader.readLine()?.takeIf(String::isNotEmpty) }.toList()
                        val from = head.firstOrNull { l -> l.startsWith("Range:", true) }?.substringAfter("bytes=")?.trimEnd('-')?.toLong()
                        asked += from
                        val out = it.getOutputStream()
                        if (how is String && how.toIntOrNull() != null) {
                            out.write("HTTP/1.1 $how X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".toByteArray()); return@use
                        }
                        val start = if (how == "whole-only") 0 else (from ?: 0L).toInt()
                        val status = if (start > 0) "206 Partial\r\nContent-Range: bytes $start-${data.size - 1}/${data.size}" else "200 OK"
                        out.write("HTTP/1.1 $status\r\nContent-Length: ${data.size - start}\r\nConnection: close\r\n\r\n".toByteArray())
                        val body = data.copyOfRange(start, data.size)
                        when (how) {
                            is Int -> out.write(body, 0, minOf(how, body.size))
                            "stall" -> { out.write(body, 0, 50_000); out.flush(); Thread.sleep(3_000) }
                            "wrong" -> out.write(ByteArray(body.size))
                            else -> out.write(body)
                        }
                        out.flush()
                    }
                }
            }
        }
        val seen = mutableListOf<Long>()
        val http = OkHttpClient.Builder().readTimeout(400, TimeUnit.MILLISECONDS).retryOnConnectionFailure(false).build()
        return runCatching { Download(http, 0).run("http://127.0.0.1:${socket.localPort}/apk", hash, data.size.toLong(), file) { seen += it }; seen }
    }

    @Test fun `a cut or silent download goes on where it stopped`() {
        for (how in listOf(50_000, "stall")) {
            file.delete()
            val seen = download(how, how, "whole").getOrThrow()
            assertArrayEquals(data, file.readBytes())
            assertEquals(listOf(null, 50_000L, 100_000L), asked.toList())
            assertEquals(seen.sorted(), seen)
            assertFalse(part.exists())
        }
    }

    @Test fun `it gives up after four empty tries and the next press goes on`() {
        assertEquals("Download interrupted", download(10_000, "503").exceptionOrNull()?.message)
        assertEquals(4, asked.size)
        assertEquals(10_000L, part.length())
        download("whole").getOrThrow()
        assertEquals(listOf<Long?>(10_000L), asked.toList())
        assertArrayEquals(data, file.readBytes())
    }

    @Test fun `a damaged part starts over once`() {
        part.writeBytes(ByteArray(9_000) { 7 })
        download("whole").getOrThrow()
        assertEquals(listOf(9_000L, null), asked.toList())
        file.delete()
        assertEquals("Download failed its check", download("wrong").exceptionOrNull()?.message)
        assertEquals(2, asked.size)
        assertFalse(part.exists() || file.exists())
    }

    @Test fun `servers without ranges, missing files and finished downloads`() {
        part.writeBytes(data.copyOf(10_000))
        download("whole-only").getOrThrow()
        assertArrayEquals(data, file.readBytes())
        download("404").getOrThrow()
        assertTrue("already here", asked.isEmpty())
        file.delete()
        assertEquals("Download failed", download("404").exceptionOrNull()?.message)
        assertEquals(1, asked.size)
    }

    @Test fun `the website only says which version to ask GitHub for`() {
        assertEquals("v4.4.1", Updater.siteTag("""{"android":{"version":"4.4.1","url":"https://evil.example/x.apk"}}"""))
        assertNull(Updater.siteTag("""{"android":{"version":"4.4.1/../../x"}}"""))
        assertNull(Updater.siteTag("""{"windows":{"version":"4.4.1"}}"""))
        assertNull(Updater.siteTag("<html>"))
    }

    @Test fun `sizes read as on the desktop`() {
        assertEquals("1.5 of 2.4 MB", UpdateState(done = 1_500_000, total = 2_368_339).amount())
        assertEquals("Downloading 4.4.1", UpdateState(Release("4.4.1", "u"), busy = true, done = 1, total = 2).line())
    }
}
