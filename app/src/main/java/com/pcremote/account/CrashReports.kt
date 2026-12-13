package com.pcremote.account

import android.app.ActivityManager
import android.app.ApplicationExitInfo
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.os.Build
import java.io.File
import java.io.PrintWriter
import java.io.StringWriter

/**
 * Crash reports, as on the desktop: when the app goes down, what happened is kept and sent with the
 * logs on the next launch, and the person sees a banner and a system notice.
 *
 * Kotlin and Java crashes are written by an uncaught exception handler. Native crashes (the codecs,
 * the audio library) and the app freezing are read back from Android's own record of how the last
 * process ended (Android 11 and later), which includes the native stack.
 */
object CrashReports {
    private const val FILE = "crash.log"
    private const val PREFS = "secpar_crash"
    private const val SEEN = "exit_seen"
    private const val CHANNEL = "secpar_notices"
    private const val NOTICE_ID = 4040
    /** Opened from the crash notice: the banner it pairs with goes away. */
    const val EXTRA_SEEN = "secpar_crash_seen"
    const val SENT = "Secpar closed unexpectedly last time. A crash report was sent to the developer."
    private const val MAX_TRACE = 200_000
    @Volatile private var installed = false

    private fun file(ctx: Context) = File(ctx.filesDir, FILE)

    private fun header(what: String) =
        "Secpar ${com.pcremote.BuildConfig.VERSION_NAME} (android ${Build.VERSION.RELEASE}, ${Build.MANUFACTURER} ${Build.MODEL}) $what\n"

    /** Once per process, as early as possible. */
    fun install(ctx: Context) {
        if (installed) return
        installed = true
        val app = ctx.applicationContext
        val previous = Thread.getDefaultUncaughtExceptionHandler()
        Thread.setDefaultUncaughtExceptionHandler { thread, error ->
            runCatching {
                val trace = StringWriter().also { error.printStackTrace(PrintWriter(it)) }.toString()
                val time = java.time.Instant.now().toString()
                file(app).appendText(header("crashed at $time") + "thread '${thread.name}': $trace\n")
            }
            previous?.uncaughtException(thread, error)
        }
    }

    /** Native crashes and freezes of earlier runs that were not sent yet, newest last. */
    private fun exits(ctx: Context): Pair<String, Long> {
        if (Build.VERSION.SDK_INT < 30) return "" to 0L
        val am = ctx.getSystemService(ActivityManager::class.java) ?: return "" to 0L
        val seen = ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getLong(SEEN, 0L)
        // Only recent ones: a first run of this version does not send a crash from weeks ago.
        val since = maxOf(seen, System.currentTimeMillis() - 3L * 24 * 3600 * 1000)
        val reasons = setOf(ApplicationExitInfo.REASON_CRASH_NATIVE, ApplicationExitInfo.REASON_ANR)
        val found = runCatching { am.getHistoricalProcessExitReasons(ctx.packageName, 0, 8) }.getOrDefault(emptyList())
            .filter { it.timestamp > since && it.reason in reasons }
            .sortedBy { it.timestamp }
        val text = found.joinToString("\n") { exit ->
            val what = if (exit.reason == ApplicationExitInfo.REASON_ANR) "stopped responding" else "crashed (native)"
            val trace = runCatching { exit.traceInputStream?.use { it.readBytes().decodeToString() } }.getOrNull().orEmpty()
            header("$what at ${java.time.Instant.ofEpochMilli(exit.timestamp)}") +
                "process ${exit.processName}, ${exit.description.orEmpty()}\n" + trace.take(MAX_TRACE) + "\n"
        }
        return text to (found.maxOfOrNull { it.timestamp } ?: 0L)
    }

    /** The crash report waiting to be sent, if there is one. */
    fun pending(ctx: Context): String? {
        val own = runCatching { file(ctx).takeIf { it.isFile }?.readText() }.getOrNull().orEmpty()
        val text = own + exits(ctx).first
        return text.takeIf { it.isNotBlank() }
    }

    /** After the logs went out with the pending report in them. */
    fun sent(ctx: Context) {
        val newest = exits(ctx).second
        if (newest > 0) ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putLong(SEEN, newest).apply()
        file(ctx).delete()
    }

    /**
     * Sends an earlier run's crash with the logs. Returns the banner line once it went out; null
     * when there was nothing, or it could not go (it then waits for the next launch or Send logs).
     */
    suspend fun reportPrevious(ctx: Context): String? {
        if (pending(ctx) == null) return null
        if (Diagnostics.send(ctx) != "Logs sent.") return null
        notify(ctx)
        return SENT
    }

    private fun notify(ctx: Context) {
        val nm = ctx.getSystemService(NotificationManager::class.java) ?: return
        nm.createNotificationChannel(NotificationChannel(CHANNEL, "Notices", NotificationManager.IMPORTANCE_DEFAULT))
        val open = Intent(ctx, com.pcremote.MainActivity::class.java)
            .addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_NEW_TASK)
            .putExtra(EXTRA_SEEN, true)
        val tap = PendingIntent.getActivity(ctx, NOTICE_ID, open, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        val n = Notification.Builder(ctx, CHANNEL).setSmallIcon(android.R.drawable.stat_notify_error)
            .setContentTitle("Secpar").setContentText(SENT).setStyle(Notification.BigTextStyle().bigText(SENT))
            .setContentIntent(tap).setAutoCancel(true).build()
        runCatching { nm.notify(NOTICE_ID, n) }
    }

    /** The banner was dismissed: its system notice goes too. */
    fun clearNotice(ctx: Context) {
        ctx.getSystemService(NotificationManager::class.java)?.cancel(NOTICE_ID)
    }
}
