package com.pcremote.account

import android.content.Context
import android.os.Build
import kotlinx.coroutines.Dispatchers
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
 * only its own log lines.
 */
object Diagnostics {
    /** Up to this much of the newest log; the service takes 2 MB a request. */
    private const val MAX_LOG = 1_500_000
    private val NOISE = listOf("setRequestedFrameRate", "InputEventReceiver", "ViewPostIme pointer")

    /** A short result for the settings row. */
    suspend fun send(ctx: Context): String = withContext(Dispatchers.IO) {
        val token = AccountRuntime.get(ctx).controller.liveToken() ?: return@withContext "Sign in to Secpar to send logs"
        val crash = CrashReports.pending(ctx)
        val log = runCatching {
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
        val body = buildJsonObject {
            put("device", "${Build.MANUFACTURER} ${Build.MODEL}".trim().take(80))
            put("platform", "android")
            put("version", com.pcremote.BuildConfig.VERSION_NAME.take(40))
            putJsonObject("files") {
                put("android.log", log)
                if (crash != null) put("crash.log", crash.takeLast(400_000))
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
                    429 -> "Logs were sent a moment ago; try again in a minute"
                    else -> "The account service refused the logs ($code)"
                }
            },
            onFailure = { "Could not reach the Secpar account service" },
        )
    }
}
