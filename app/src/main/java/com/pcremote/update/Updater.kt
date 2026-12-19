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
const val RATE_LIMITED = "Too many checks, try later"

/** `failed`: the last check that was asked for failed, and `message` says why. `checkedAt`: when a
 *  check last answered, so "Up to date" is only said after one did. */
data class UpdateState(val release: Release? = null, val message: String = "", val busy: Boolean = false,
    val failed: Boolean = false, val checkedAt: Long? = null) {
    /** One line for where updates stand, said the same way in Settings and on the updates screen. */
    fun line(now: Long = System.currentTimeMillis()): String = when {
        busy || failed -> message
        release != null -> "${release.version.replace('-', ' ')} ready"
        checkedAt != null -> "Up to date · " + ago(now - checkedAt)
        else -> "Not checked yet"
    }
}

/** How long ago a check answered, as short as the state line needs. */
internal fun ago(ms: Long): String {
    val m = ms / 60_000
    return when {
        m < 1 -> "just now"
        m < 60 -> "$m min ago"
        else -> "${m / 60} h ago"
    }
}

/** Automatic discovery; installation always requires an explicit user action. */
object Updater {
    private const val LATEST = "https://api.github.com/repos/modnite/Secpar/releases?per_page=100"
    private const val JOB = 47_01
    private const val CHANNEL = "updates"
    private val http by lazy { OkHttpClient.Builder().callTimeout(3, java.util.concurrent.TimeUnit.MINUTES).build() }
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

    /** Every 6 h while the phone has a network, plus once now. Debug builds never self-update. */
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
                val body = execute(Request.Builder().url(LATEST).header("Accept", "application/vnd.github+json").build())
                    .use {
                        if (it.code == 403 || it.code == 429) throw RateLimited()
                        check(it.isSuccessful); it.body.string()
                    }
                val r = select(body, BuildConfig.VERSION_NAME.contains("secpar"))
                val newer = r?.takeIf { isNewer(it.version, BuildConfig.VERSION_NAME) }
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
        if (!operation.compareAndSet(false, true)) return
        mutableState.value = state.value.copy(busy = true, failed = false, message = "Downloading…")
        scope.launch {
            val apk = File(ctx.cacheDir, "secpar-update.apk")
            try {
                val digest = java.security.MessageDigest.getInstance("SHA-256")
                var total = 0L
                execute(Request.Builder().url(r.apkUrl).build()).use { resp ->
                    check(resp.isSuccessful) { "Download failed" }
                    apk.outputStream().use { out -> resp.body.byteStream().use { input ->
                        val buffer = ByteArray(65536)
                        while (true) {
                            val n = input.read(buffer); if (n < 0) break
                            total += n; check(total <= r.size) { "Unexpected download size" }
                            digest.update(buffer, 0, n); out.write(buffer, 0, n)
                        }
                    } }
                }
                check(total == r.size && digest.digest().joinToString("") { "%02x".format(it) } == r.sha256) { "Download verification failed" }
                val flags = if (Build.VERSION.SDK_INT >= 28) android.content.pm.PackageManager.GET_SIGNING_CERTIFICATES else @Suppress("DEPRECATION") android.content.pm.PackageManager.GET_SIGNATURES
                val downloaded = ctx.packageManager.getPackageArchiveInfo(apk.path, flags) ?: error("Invalid APK")
                val installed = ctx.packageManager.getPackageInfo(ctx.packageName, flags)
                fun version(p: android.content.pm.PackageInfo) = if (Build.VERSION.SDK_INT >= 28) p.longVersionCode else @Suppress("DEPRECATION") p.versionCode.toLong()
                fun signers(p: android.content.pm.PackageInfo) = (if (Build.VERSION.SDK_INT >= 28) p.signingInfo!!.apkContentsSigners else @Suppress("DEPRECATION") p.signatures!!).map { it.toCharsString() }.toSet()
                check(downloaded.packageName == ctx.packageName && version(downloaded) > version(installed)) { "Wrong app or older update" }
                check(signers(installed).isNotEmpty() && signers(installed) == signers(downloaded)) { "Update signing key does not match" }
                install(ctx, apk)
                mutableState.value = state.value.copy(busy = false, message = "Confirm the install")
            } catch (_: Exception) {
                mutableState.value = state.value.copy(busy = false, failed = true, message = "Update failed")
            } finally { apk.delete(); operation.set(false) }
        }
    }

    private fun install(ctx: Context, apk: File) {
        val pi = ctx.packageManager.packageInstaller
        val params = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL).apply {
            setAppPackageName(ctx.packageName)
            if (Build.VERSION.SDK_INT >= 31) setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_REQUIRED)
        }
        val id = pi.createSession(params)
        pi.openSession(id).use { s ->
            s.openWrite("base.apk", 0, apk.length()).use { out -> apk.inputStream().use { it.copyTo(out) }; s.fsync(out) }
            val status = PendingIntent.getBroadcast(ctx, id, Intent(ctx, UpdateReceiver::class.java),
                PendingIntent.FLAG_UPDATE_CURRENT or (if (Build.VERSION.SDK_INT >= 31) PendingIntent.FLAG_MUTABLE else 0))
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
                Updater.confirm(confirm)
                Updater.notify(ctx, ctx.getString(R.string.pcr_update_tap), confirm)
            }
            PackageInstaller.STATUS_SUCCESS -> {}
            else -> Updater.notify(ctx, "Update not installed", Intent(ctx, UpdatesActivity::class.java))
        }
    }
}

class UpdateJob : JobService() {
    override fun onStartJob(params: JobParameters): Boolean {
        Updater.checkNow(this) { jobFinished(params, false) }
        return true
    }

    override fun onStopJob(params: JobParameters) = true
}
