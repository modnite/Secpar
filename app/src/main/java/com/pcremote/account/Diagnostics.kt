package com.pcremote.account

import android.content.Context
import android.os.Build
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonObject
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import java.util.concurrent.TimeUnit

/**
 * "Send logs": this app's own entries in the Android log, sent to the Secpar account service with
 * the signed-in session, where the developer reads them (kept 30 days). Android lets an app read
 * only its own log lines. With "Send logs after each session" on (opt-in), they go by themselves
 * when a stream ends, with a short session.txt saying so. "View logs" saves a copy in
 * Download/Secpar/logs and shows it in the app.
 */
object Diagnostics {
    /** Up to this much of the newest log; the service takes 2 MB a request. */
    private const val MAX_LOG = 1_500_000
    private val NOISE = listOf("setRequestedFrameRate", "InputEventReceiver", "ViewPostIme pointer")
    /** The newest saved copies kept in the logs folder. */
    private const val KEEP = 20

    /** This app's log lines, the newest [MAX_LOG] characters. With a crash pending, the last run's too. */
    private fun readLog(crash: String?): String = runCatching {
        // After a crash the last run's lines matter too: an app can read all of its own lines,
        // so the process filter is left off then.
        val args = if (crash != null) listOf("logcat", "-d", "-v", "time")
        else listOf("logcat", "-d", "-v", "time", "--pid", android.os.Process.myPid().toString())
        val process = ProcessBuilder(args).redirectErrorStream(true).start()
        // Compose's frame-rate hints and the input pipeline's per-event lines filled most of the
        // log (2,864 + 936 lines in 2.5 minutes), so the cap kept only minutes of the stream.
        process.inputStream.bufferedReader().useLines { lines ->
            lines.filterNot { l -> NOISE.any { l.contains(it) } }.joinToString("\n")
        }.takeLast(MAX_LOG)
    }.getOrElse { "The Android log could not be read: ${it.message}" }

    private fun deviceName() = "${Build.MANUFACTURER} ${Build.MODEL}".trim().take(80)

    /** A short result for the settings row. */
    suspend fun send(ctx: Context): String = send(ctx, null)

    /** [session]: why this went by itself, sent as session.txt beside the log. */
    private suspend fun send(ctx: Context, session: String?): String = withContext(Dispatchers.IO) {
        val token = AccountRuntime.get(ctx).controller.liveToken() ?: return@withContext "Sign in to Secpar to send logs"
        val crash = CrashReports.pending(ctx)
        val log = readLog(crash)
        val body = buildJsonObject {
            put("device", deviceName())
            put("platform", "android")
            put("version", com.pcremote.BuildConfig.VERSION_NAME.take(40))
            putJsonObject("files") {
                put("android.log", log)
                if (crash != null) put("crash.log", crash.takeLast(400_000))
                if (session != null) put("session.txt", session)
            }
        }.toString()
        val client = OkHttpClient.Builder().followRedirects(false).connectTimeout(10, TimeUnit.SECONDS)
            .writeTimeout(60, TimeUnit.SECONDS).readTimeout(30, TimeUnit.SECONDS).build()
        val request = Request.Builder().url("https://accounts.secpar.win/v1/diagnostics")
            .header("Authorization", "Bearer $token")
            .post(body.toRequestBody("application/json".toMediaType())).build()
        runCatching { client.newCall(request).execute().use { it.code } }.fold(
            onSuccess = { code ->
                when (code) {
                    201 -> { if (crash != null) CrashReports.sent(ctx); "Logs sent." }
                    401 -> "Sign in to Secpar again to send logs"
                    413 -> "The logs are too large to send; use View logs to see them"
                    429 -> "Logs were sent a moment ago; try again in a minute"
                    else -> "The account service refused the logs ($code)"
                }
            },
            onFailure = { "Could not reach the Secpar account service" },
        )
    }

    /**
     * A stream ended: with the switch on, the log goes to the developer in the background, quietly
     * (nobody asked just now, so no banner). Runs on the app's own scope so leaving the stream
     * screen doesn't cancel it. The result goes in the Android log.
     */
    @OptIn(kotlinx.coroutines.DelicateCoroutinesApi::class)
    fun afterSession(ctx: Context, what: String) {
        val app = ctx.applicationContext
        if (!com.pcremote.settings.SettingsModel.get(app).sendSessionLogs) return
        kotlinx.coroutines.GlobalScope.launch(Dispatchers.IO) {
            // Let the stream's last lines reach the log first.
            kotlinx.coroutines.delay(2_000)
            val text = "Sent by itself after a session ended (Settings, General, Send logs after each session).\n$what\n" +
                "Secpar ${com.pcremote.BuildConfig.VERSION_NAME} on Android ${Build.VERSION.RELEASE}, ${deviceName()}\n"
            val result = send(app, text)
            android.util.Log.i("SecparLogs", if (result == "Logs sent.") "session log sent" else "session log not sent: $result")
        }
    }

    /** A saved copy, as the viewer shows it. */
    class Saved(val where: String, val lines: List<String>, val parts: List<Pair<String, Int>>)

    /**
     * Saves one copy of the logs as a text file in Download/Secpar/logs and reads it back for the
     * viewer. Android 9 and older keep it in the app's own folder (no storage permission asked).
     */
    suspend fun save(ctx: Context): Result<Saved> = withContext(Dispatchers.IO) {
        runCatching {
            val crash = CrashReports.pending(ctx)
            val parts = mutableListOf<Pair<String, Int>>()
            val text = StringBuilder("Secpar ${com.pcremote.BuildConfig.VERSION_NAME} on Android ${Build.VERSION.RELEASE}, ${deviceName()}\n\n")
            fun part(label: String, file: String, body: String) {
                parts += label to text.count { it == '\n' }
                text.append("==== $file ====\n").append(body.trimEnd()).append("\n\n")
            }
            part("App", "android.log", readLog(crash))
            if (crash != null) part("Crash", "crash.log", crash)
            val stamp = java.text.SimpleDateFormat("yyyy-MM-dd HH-mm-ss", java.util.Locale.ROOT)
                .apply { timeZone = java.util.TimeZone.getTimeZone("UTC") }.format(java.util.Date())
            val name = "Secpar log $stamp UTC.txt"
            val where = if (Build.VERSION.SDK_INT >= 29) saveToDownloads(ctx, name, text.toString())
            else java.io.File(ctx.getExternalFilesDir("logs") ?: java.io.File(ctx.filesDir, "logs"), name).let { f ->
                f.parentFile?.mkdirs(); f.writeText(text.toString()); prune(f.parentFile); f.absolutePath
            }
            Saved(where, text.lines(), parts)
        }
    }

    @androidx.annotation.RequiresApi(29)
    private fun saveToDownloads(ctx: Context, name: String, text: String): String {
        val folder = "${android.os.Environment.DIRECTORY_DOWNLOADS}/Secpar/logs"
        val values = android.content.ContentValues().apply {
            put(android.provider.MediaStore.MediaColumns.DISPLAY_NAME, name)
            put(android.provider.MediaStore.MediaColumns.MIME_TYPE, "text/plain")
            put(android.provider.MediaStore.MediaColumns.RELATIVE_PATH, folder)
        }
        val resolver = ctx.contentResolver
        val collection = android.provider.MediaStore.Downloads.EXTERNAL_CONTENT_URI
        val uri = resolver.insert(collection, values) ?: error("Could not save the log in Download")
        resolver.openOutputStream(uri)?.use { it.write(text.toByteArray()) } ?: error("Could not save the log in Download")
        pruneDownloads(ctx)
        return "$folder/$name"
    }

    /** Older copies this app saved in Download/Secpar/logs go, all but the newest [KEEP]. */
    @androidx.annotation.RequiresApi(29)
    private fun pruneDownloads(ctx: Context) = runCatching {
        val collection = android.provider.MediaStore.Downloads.EXTERNAL_CONTENT_URI
        val ids = mutableListOf<Long>()
        // Only this app's own files are visible to it here, so nothing of the person's is touched.
        ctx.contentResolver.query(collection, arrayOf(android.provider.MediaStore.MediaColumns._ID),
            "${android.provider.MediaStore.MediaColumns.DISPLAY_NAME} LIKE 'Secpar log %'", null,
            "${android.provider.MediaStore.MediaColumns.DISPLAY_NAME} DESC")?.use { c ->
            while (c.moveToNext()) ids += c.getLong(0)
        }
        ids.drop(KEEP).forEach { ctx.contentResolver.delete(android.content.ContentUris.withAppendedId(collection, it), null, null) }
    }

    private fun prune(folder: java.io.File?) {
        folder?.listFiles { f -> f.name.startsWith("Secpar log ") }?.sortedByDescending { it.name }?.drop(KEEP)?.forEach { it.delete() }
    }
}
