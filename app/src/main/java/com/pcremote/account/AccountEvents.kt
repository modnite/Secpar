package com.pcremote.account

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import java.util.concurrent.TimeUnit

/**
 * The account's live channel. The service sends "changed" whenever something this account sees
 * changes, and [onChanged] fetches the lists again. Polling stays as the fallback.
 */
object AccountEvents {

    /** True while the channel is connected: background polling then waits ten minutes. */
    @Volatile var live = false; private set
    /** Counts changes, so a waiting poll can look at once. */
    val changes = java.util.concurrent.atomic.AtomicInteger()
    const val POLL_MS = 15_000L
    const val LIVE_POLL_MS = 120_000L

    /** Waits for the open home screen's next poll. Losing the channel cuts a long wait short. */
    suspend fun untilNextPoll(live: () -> Boolean = { this.live }) {
        var waited = 0L
        while (waited < (if (live()) LIVE_POLL_MS else POLL_MS)) { delay(5_000); waited += 5_000 }
    }
    private val client by lazy {
        OkHttpClient.Builder().followRedirects(false).readTimeout(0, TimeUnit.MILLISECONDS).build()
    }

    fun start(scope: CoroutineScope, token: String, onChanged: () -> Unit): Job = scope.launch(Dispatchers.IO) {
        var wait = 1_000L
        while (isActive) {
            val opened = System.currentTimeMillis()
            val closed = CompletableDeferred<Unit>()
            val answered = java.util.concurrent.atomic.AtomicBoolean(true)
            val socket = client.newWebSocket(Request.Builder().url(AccountServer.eventsUrl()).header("Authorization", "Bearer $token").build(),
                object : WebSocketListener() {
                    // Anything missed while the channel was down.
                    override fun onOpen(webSocket: WebSocket, response: Response) { live = true; changes.incrementAndGet(); onChanged() }
                    override fun onMessage(webSocket: WebSocket, text: String) { answered.set(true); if (text == "changed") { changes.incrementAndGet(); onChanged() } }
                    override fun onClosing(webSocket: WebSocket, code: Int, reason: String) { webSocket.close(1000, null); closed.complete(Unit) }
                    override fun onClosed(webSocket: WebSocket, code: Int, reason: String) { closed.complete(Unit) }
                    override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) { closed.complete(Unit) }
                })
            try {
                // A ping every 30 seconds keeps the route open; the service answers without waking up.
                // No answer by the next one: the route is dead even if the socket says otherwise.
                while (!closed.isCompleted) {
                    if (withTimeoutOrNull(30_000) { closed.await() } != null) break
                    if (!answered.getAndSet(false) || !socket.send("ping")) break
                }
            } finally { socket.cancel(); live = false }
            if (System.currentTimeMillis() - opened > 60_000) wait = 1_000L
            delay(wait)
            wait = (wait * 2).coerceAtMost(30_000L)
        }
    }
}
