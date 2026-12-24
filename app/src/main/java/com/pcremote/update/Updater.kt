package com.pcremote.update

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.job.JobInfo
import android.app.job.JobParameters
import android.app.job.JobScheduler
import android.app.job.JobService
import android.content.BroadcastReceiver
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInstaller
import android.net.Uri
import android.os.Build
import android.provider.Settings
import com.pcremote.BuildConfig
import com.pcremote.R
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import okhttp3.OkHttpClient
import okhttp3.Request
import java.io.File

data class Release(val version: String, val apkUrl: String, val sha256: String = "", val size: Long = 0)
const val CHECKING = "Checking…"
const val CHECK_FAILED = "Couldn't check for updates"
private const val NOT_INSTALLED = "Update not installed"
private const val IN_STREAM = "In a stream"
const val RATE_LIMITED = "Too many checks, try later"

/** `failed`: the last check that was asked for failed, and `message` says why. `checkedAt`: when a
 *  check last answered, so "Up to date" is only said after one did. */
data class UpdateState(val release: Release? = null, val message: String = "", val busy: Boolean = false,
    val failed: Boolean = false, val checkedAt: Long? = null, val done: Long = 0, val total: Long = 0) {
    /** A download is running; `total` is 0 otherwise. */
    val downloading get() = busy && total > 0
    val fraction get() = if (total > 0) (done.toFloat() / total).coerceIn(0f, 1f) else 0f
    fun amount(): String = String.format(java.util.Locale.ROOT, "%.1f of %.1f MB", done / 1e6, total / 1e6)

    /** One line for where updates stand, said the same way in Settings and on the updates screen. */
    fun line(): String = when {
        downloading && release != null -> "Downloading ${release.version.replace('-', ' ')}"
        busy || failed -> message
        release != null -> "Update ready"
        checkedAt != null -> "Up to date"
        else -> "Not checked yet"
    }
}

/** Automatic discovery; installation always requires an explicit user action. */
object Updater {
    /** About 2 KB: the newest version for each system. It only says that a version exists; the APK
     *  and its checksum come from that release on GitHub. */
    private const val SITE = "https://secpar.win/releases.json"
    private const val RELEASES = "https://api.github.com/repos/modnite/Secpar/releases"
    private const val PREFS = "updates"
    private const val INSTALLING = "installing"
    private const val JOB = 47_01
    private const val CHANNEL = "updates"
    private val http by lazy { OkHttpClient.Builder().callTimeout(1, java.util.concurrent.TimeUnit.MINUTES).build() }
    /** No limit on a whole download, only on 30 seconds without new data. */
    private val slow by lazy { http.newBuilder().callTimeout(0, java.util.concurrent.TimeUnit.SECONDS).readTimeout(30, java.util.concurrent.TimeUnit.SECONDS).build() }
    /** Open stream screens. Installing closes the app, so it waits for them. */
    private val streams = java.util.concurrent.atomic.AtomicInteger()
    fun streamOpened() { streams.incrementAndGet() }
    fun streamClosed() { streams.decrementAndGet() }
    private val mutableState = kotlinx.coroutines.flow.MutableStateFlow(UpdateState())
    val state: kotlinx.coroutines.flow.StateFlow<UpdateState> = mutableState
    private val pendingConfirmation = kotlinx.coroutines.flow.MutableStateFlow<Intent?>(null)
    val confirmation: kotlinx.coroutines.flow.StateFlow<Intent?> = pendingConfirmation
    fun clearConfirmation() { pendingConfirmation.value = null }
    /** Screenshot tests: show a state without a network. */
    internal fun showForReview(s: UpdateState) { mutableState.value = s }
    internal fun confirm(intent: Intent) { pendingConfirmation.value = intent }
    private val operation = java.util.concurrent.atomic.AtomicBoolean(false)
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    /** GitHub answers a share of anonymous requests with 429 or 5xx in bad spells, so retry a few times. */
    private fun execute(request: Request, pauseMs: Long = 2_000): okhttp3.Response {
        var attempt = 0
        while (true) {
            attempt++
            val response = try {
                http.newCall(request).execute()
            } catch (e: java.io.IOException) {
                if (attempt >= 4) throw e
                Thread.sleep(pauseMs * attempt)
                continue
            }
            if (response.isSuccessful || attempt >= 4 || !(response.code >= 500 || response.code == 429)) return response
            response.close()
            Thread.sleep(pauseMs * attempt)
        }
    }

    /** Select only this product's channel, never desktop/host releases. */
    fun parse(json: String): Release? = runCatching {
        val o = Json.parseToJsonElement(json).jsonObject
        if (o["draft"]?.jsonPrimitive?.content == "true") return null
        val tag = o["tag_name"]!!.jsonPrimitive.content
        if (!Regex("v\\d+\\.\\d+\\.\\d+(?:-secpar-preview\\.\\d+|-r\\d+)?").matches(tag)) return null
        val apk = o["assets"]!!.jsonArray.map { it.jsonObject }
            .first { Regex("Secpar(?:-preview[0-9]+)?\\.apk").matches(it["name"]!!.jsonPrimitive.content) }
        val url = apk["browser_download_url"]!!.jsonPrimitive.content
        val prefix = "https://github.com/modnite/Secpar/releases/download/$tag/"
        if (!url.startsWith(prefix) || url.removePrefix(prefix).contains('/')) return null
        val hash = apk["digest"]!!.jsonPrimitive.content.removePrefix("sha256:")
        if (!Regex("[a-f0-9]{64}").matches(hash)) return null
        val size = apk["size"]!!.jsonPrimitive.content.toLong()
        if (size !in 1..200_000_000) return null
        Release(tag.trimStart('v'), url, hash, size)
    }.getOrNull()

    fun select(json: String, previews: Boolean = true): Release? = runCatching {
        Json.parseToJsonElement(json).jsonArray.mapNotNull { parse(it.toString()) }
            .filter { previews || !it.version.contains("-secpar-preview.") }
            .reduceOrNull { a, b -> if (isNewer(b.version, a.version)) b else a }
    }.getOrNull()

    fun isNewer(latest: String, current: String): Boolean {
        fun v(s: String): List<Long> {
            val clean = s.trimStart('v')
            val base = clean.substringBefore('-').split('.').map { it.toLongOrNull() ?: 0 }
            val preview = clean.substringAfter("-secpar", "").trimStart('-', '.').removePrefix("preview.").toLongOrNull()
            // A revision of a release: 4.2.0-r1 follows 4.2.0 and comes before 4.2.1.
            val revision = Regex("-r(\\d+)$").find(clean)?.groupValues?.get(1)?.toLongOrNull() ?: 0
            return (base + listOf(0L, 0L, 0L)).take(3) + listOf(if (preview == null) 1L else 0L, preview ?: 0, revision)
        }
        val a=v(latest); val b=v(current)
        for (i in a.indices) if (a[i] != b[i]) return a[i] > b[i]
        return false
    }

    /** The tag of the newest Android release in the website's file. */
    internal fun siteTag(json: String): String? = runCatching {
        val version = Json.parseToJsonElement(json).jsonObject["android"]!!.jsonObject["version"]!!.jsonPrimitive.content
        "v$version".takeIf { Regex("v\\d+\\.\\d+\\.\\d+(?:-r\\d+)?").matches(it) }
    }.getOrNull()

    private fun text(url: String): String = execute(Request.Builder().url(url).header("Accept", "application/vnd.github+json, application/json").build()).use {
        if (it.code == 403 || it.code == 429) throw RateLimited()
        check(it.isSuccessful); it.body.string()
    }

    /** The newest release above this version: the website's small file first, then that one release
     *  on GitHub. GitHub's list of every release is asked only when one of them doesn't answer. */
    private fun find(): Release? {
        val previews = BuildConfig.VERSION_NAME.contains("secpar")
        if (!previews) {
            val tag = runCatching { siteTag(text(SITE)) }.getOrNull()
            if (tag != null) {
                if (!isNewer(tag, BuildConfig.VERSION_NAME)) return null
                runCatching { parse(text("$RELEASES/tags/$tag")) }.getOrNull()?.let { return it }
            }
        }
        return select(text("$RELEASES?per_page=100"), previews)?.takeIf { isNewer(it.version, BuildConfig.VERSION_NAME) }
    }

    /** Every hour while the phone has a network, plus once now. Debug builds never self-update. */
    fun schedule(ctx: Context) {
        if (BuildConfig.DEBUG) return
        val js = ctx.getSystemService(JobScheduler::class.java)
        if (js.getPendingJob(JOB) == null) {
            js.schedule(JobInfo.Builder(JOB, ComponentName(ctx, UpdateJob::class.java))
                .setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY)
                .setPeriodic(3600 * 1000L)
                .setPersisted(true)
                .build())
        }
        checkNow(ctx)
    }

    @Volatile private var attempted = 0L

    /** Coming back to the app checks again once the last check is a quarter hour old, so an update
     *  shows without waiting for the hourly job or a restart. Quiet: a failure here says nothing. */
    fun checkIfStale(ctx: Context) {
        if (BuildConfig.DEBUG || state.value.release != null) return
        if (System.currentTimeMillis() - attempted > 15 * 60_000L) checkNow(ctx, quiet = true)
    }

    /** `quiet`: a check nobody asked for; it shows no spinner and keeps a failure to itself. */
    fun checkNow(ctx: Context, quiet: Boolean = false, done: () -> Unit = {}) {
        if (!operation.compareAndSet(false, true)) return done()
        attempted = System.currentTimeMillis()
        if (!quiet) mutableState.value = mutableState.value.copy(message = CHECKING, busy = true, failed = false)
        scope.launch {
            try {
                val newer = find()
                mutableState.value = UpdateState(newer, checkedAt = System.currentTimeMillis())
                // No notification: the Updates pill turning mint is the one sign of an update.
            } catch (e: Exception) {
                if (!quiet) mutableState.value = mutableState.value.copy(
                    message = if (e is RateLimited) RATE_LIMITED else CHECK_FAILED, busy = false, failed = true)
            } finally {
                operation.set(false)
                android.os.Handler(android.os.Looper.getMainLooper()).post { done() }
            }
        }
    }

    private class RateLimited : Exception()

    fun downloadAndInstall(ctx: Context) {
        val r = state.value.release ?: return
        if (Build.VERSION.SDK_INT >= 26 && !ctx.packageManager.canRequestPackageInstalls()) {
            ctx.startActivity(Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:" + ctx.packageName)))
            mutableState.value = state.value.copy(message = "Allow installs from Secpar, then try again", failed = true)
            return
        }
        if (streams.get() > 0) {
            mutableState.value = state.value.copy(message = IN_STREAM, failed = true)
            return
        }
        if (!operation.compareAndSet(false, true)) return
        mutableState.value = state.value.copy(busy = true, failed = false, message = "Installing…", done = 0, total = r.size)
        scope.launch {
            val apk = File(ctx.cacheDir, "secpar-update-${r.version}.apk")
            try {
                // One update is kept, finished or not. "secpar-update.apk" is what 4.4.0 left.
                ctx.cacheDir.listFiles()?.filter { it.name.startsWith("secpar-update") && !it.name.startsWith(apk.name) }?.forEach { it.delete() }
                var shown = 0L
                Download(slow).run(r.apkUrl, r.sha256, r.size, apk) { done ->
                    val now = android.os.SystemClock.elapsedRealtime()
                    if (now - shown >= 100 || done == r.size) { shown = now; mutableState.value = state.value.copy(done = done) }
                }
                mutableState.value = state.value.copy(total = 0)
                val flags = if (Build.VERSION.SDK_INT >= 28) android.content.pm.PackageManager.GET_SIGNING_CERTIFICATES else @Suppress("DEPRECATION") android.content.pm.PackageManager.GET_SIGNATURES
                val downloaded = ctx.packageManager.getPackageArchiveInfo(apk.path, flags) ?: error("Invalid APK")
                val installed = ctx.packageManager.getPackageInfo(ctx.packageName, flags)
                fun version(p: android.content.pm.PackageInfo) = if (Build.VERSION.SDK_INT >= 28) p.longVersionCode else @Suppress("DEPRECATION") p.versionCode.toLong()
                fun signers(p: android.content.pm.PackageInfo) = (if (Build.VERSION.SDK_INT >= 28) p.signingInfo!!.apkContentsSigners else @Suppress("DEPRECATION") p.signatures!!).map { it.toCharsString() }.toSet()
                if (downloaded.packageName != ctx.packageName || version(downloaded) <= version(installed)
                    || signers(installed).isEmpty() || signers(installed) != signers(downloaded)) {
                    apk.delete()
                    error("Wrong app, older update or another signing key")
                }
                // A stream may have been opened during the download. The file stays for the next press.
                if (streams.get() > 0) throw Download.Failed(IN_STREAM)
                install(ctx, apk, r.version)
                apk.delete()
                // Android closes the app now, or answers through UpdateReceiver.
            } catch (e: Exception) {
                mutableState.value = state.value.copy(busy = false, failed = true, total = 0, message = (e as? Download.Failed)?.message ?: NOT_INSTALLED)
            } finally { operation.set(false) }
        }
    }

    /** Android's answer to an install that didn't close the app. */
    internal fun answered(ctx: Context, message: String, failed: Boolean) {
        ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().remove(INSTALLING).apply()
        mutableState.value = state.value.copy(busy = false, failed = failed, message = message)
    }

    /** Whether the version running now was installed without Android's own screen, asked once. */
    internal fun takeInstalled(ctx: Context): Boolean {
        val prefs = ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val version = prefs.getString(INSTALLING, null)
        prefs.edit().remove(INSTALLING).apply()
        return version == BuildConfig.VERSION_NAME
    }

    private fun install(ctx: Context, apk: File, version: String) {
        val pi = ctx.packageManager.packageInstaller
        val params = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL).apply {
            setAppPackageName(ctx.packageName)
            // Update was tapped already. Android may still ask, and then UpdateReceiver shows it.
            if (Build.VERSION.SDK_INT >= 31) setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_NOT_REQUIRED)
        }
        val id = pi.createSession(params)
        pi.openSession(id).use { s ->
            s.openWrite("base.apk", 0, apk.length()).use { out -> apk.inputStream().use { it.copyTo(out) }; s.fsync(out) }
            val status = PendingIntent.getBroadcast(ctx, id, Intent(ctx, UpdateReceiver::class.java),
                PendingIntent.FLAG_UPDATE_CURRENT or (if (Build.VERSION.SDK_INT >= 31) PendingIntent.FLAG_MUTABLE else 0))
            if (Build.VERSION.SDK_INT >= 31) ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putString(INSTALLING, version).commit()
            s.commit(status.intentSender)
        }
    }

    internal fun notify(ctx: Context, text: String, action: Intent) {
        val nm = ctx.getSystemService(NotificationManager::class.java)
        if (Build.VERSION.SDK_INT >= 26) nm.createNotificationChannel(NotificationChannel(CHANNEL, ctx.getString(R.string.pcr_update_channel), NotificationManager.IMPORTANCE_DEFAULT))
        val tap = PendingIntent.getActivity(ctx, 1, action.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK), PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        val b = if (Build.VERSION.SDK_INT >= 26) Notification.Builder(ctx, CHANNEL) else @Suppress("DEPRECATION") Notification.Builder(ctx)
        nm.notify(4702, b.setSmallIcon(android.R.drawable.stat_sys_download_done).setContentTitle(ctx.getString(R.string.pcr_update_title))
            .setContentText(text).setContentIntent(tap).setAutoCancel(true).build())
    }
}

/** Installer results: asks for the one confirmation Android may still want. */
class UpdateReceiver : BroadcastReceiver() {
    override fun onReceive(ctx: Context, intent: Intent) {
        when (intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)) {
            PackageInstaller.STATUS_PENDING_USER_ACTION -> {
                @Suppress("DEPRECATION") val confirm = intent.getParcelableExtra<Intent>(Intent.EXTRA_INTENT) ?: return
                Updater.answered(ctx, "Confirm the install", failed = false)
                Updater.confirm(confirm)
                Updater.notify(ctx, ctx.getString(R.string.pcr_update_tap), confirm)
            }
            PackageInstaller.STATUS_SUCCESS -> {}
            else -> {
                Updater.answered(ctx, NOT_INSTALLED, failed = true)
                Updater.notify(ctx, NOT_INSTALLED, Intent(ctx, UpdatesActivity::class.java))
            }
        }
    }
}

/** After an update that Android installed without its own screen, which would have offered to open
 *  the app again: a notification does. */
class UpdatedReceiver : BroadcastReceiver() {
    override fun onReceive(ctx: Context, intent: Intent) {
        if (intent.action != Intent.ACTION_MY_PACKAGE_REPLACED || !Updater.takeInstalled(ctx)) return
        Updater.notify(ctx, "${BuildConfig.VERSION_NAME.replace('-', ' ')} is installed", Intent(ctx, com.pcremote.MainActivity::class.java))
    }
}

class UpdateJob : JobService() {
    override fun onStartJob(params: JobParameters): Boolean {
        Updater.checkNow(this) { jobFinished(params, false) }
        return true
    }

    override fun onStopJob(params: JobParameters) = true
}
