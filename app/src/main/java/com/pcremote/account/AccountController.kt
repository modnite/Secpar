package com.pcremote.account

import com.pcremote.agent.PairUri
import com.pcremote.agent.PairedPc
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

data class AccountUi(
    val ready: Boolean = false,
    val user: AccountUser? = null,
    val busy: Boolean = false,
    /** Signed in, and the service has not answered with the lists yet: empty ones say nothing. */
    val loading: Boolean = false,
    val computers: List<OwnedComputer> = emptyList(),
    val connecting: String? = null,
    val error: String? = null,
    val friends: List<Friend> = emptyList(),
    val blocked: List<AccountUser> = emptyList(),
    /** A short confirmation for the Friends page, such as "Friend request sent". */
    val note: String? = null,
    /** A friend change is in flight. */
    val working: Boolean = false,
    /** Registered users who chose to appear in search, for the current search text. */
    val people: List<DirectoryEntry> = emptyList(),
    /** The search text [people] answers. Null: no answer yet. */
    val peopleFor: String? = null,
    /** Connection requests for this account's computers and for this account's own attempts. */
    val requests: List<ConnectionRequest> = emptyList(),
    /** Computers of accepted friends that are online and let friends connect. */
    val friendComputers: List<FriendComputer> = emptyList(),
    /** The request to use a friend's computer that is in progress. */
    val guest: GuestProgress? = null,
)

/** How long an in-app notice stays before it clears itself (desktop uses the same). */
const val NOTICE_MS = 8_000L

/** Wording shared with the desktop client. */
object AccountText {
    const val SIGN_OUT_FAILED = "Couldn't sign out"
    const val SIGNED_OUT_OFFLINE = "Signed out here only"
    const val UNREACHABLE = "Can't reach the account service"
    const val REQUEST_SENT = "Friend request sent"
    /** After Block the person leaves every list at once. */
    const val BLOCKED = "Blocked"
    /** [AccountController.signIn] answers with this and a ticket when the account asks for a code. */
    const val TWO_STEP = "two-step:"
    const val SIGNED_OUT_EVERYWHERE = "Signed out everywhere"
    const val NO_BROWSER = "No browser is available. Open accounts.secpar.win/activate and enter the code."
    val UUID_ID = Regex("[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}")
    private val USERNAME = Regex("[a-z0-9_]{3,30}")

    private val SERVER = Regex("(?![.:-])[a-z0-9.:-]{3,253}")

    /**
     * A username as the server expects it: trimmed, one leading @ removed, lower case. Null when it is not valid.
     * Someone on another Secpar server is `name@server`; the `@` goes into the path as `%40`.
     */
    fun cleanUsername(raw: String): String? {
        val name = raw.trim().removePrefix("@").lowercase()
        val user = name.substringBefore('@')
        val server = name.substringAfter('@', "").takeIf { '@' in name }
        if (!USERNAME.matches(user)) return null
        if (server == null) return user
        val serverOk = SERVER.matches(server) && ('.' in server || server.startsWith("localhost"))
        return if (serverOk) "$user%40$server" else null
    }
}

/** Main-dispatcher controller. Every asynchronous operation belongs to one login generation. */
class AccountController(
    private val store: AccountStore,
    private val scope: CoroutineScope,
    private val deviceName: String,
    private val apiFactory: (String?) -> AccountService = { AccountApi(it) },
    private val pair: suspend (PairUri) -> PairedPc,
    private val io: CoroutineDispatcher = Dispatchers.IO,
    private val now: () -> Long = { System.currentTimeMillis() / 1000 },
    private val elapsed: () -> Long = { System.nanoTime() / 1_000_000 },
    /** Joins a friend's computer with the claimed grant and returns the route of the session. Null disables Connect. */
    private val guestOpen: (suspend (GuestGrant, FriendComputer, Set<String>, String) -> String)? = null,
) {
    private val mutable = MutableStateFlow(AccountUi())
    val state: StateFlow<AccountUi> = mutable
    private val thumbs = MutableStateFlow<Map<String, androidx.compose.ui.graphics.ImageBitmap>>(emptyMap())
    /** Live pictures for the cards of friends who let you connect at any time, by computer id. */
    val friendThumbs: StateFlow<Map<String, androidx.compose.ui.graphics.ImageBitmap>> = thumbs
    /** Computers and Friends are on screen: only then do friends' computers take pictures. */
    private val picturesSeen = MutableStateFlow(false)
    fun picturesSeen(on: Boolean) { picturesSeen.value = on }
    private val previewJobs = mutableMapOf<String, Job>()
    private val changes = MutableStateFlow(0L)
    val revision: StateFlow<Long> = changes
    private val transition = Mutex()
    private var generation = 0L
    private var session: AccountSession? = null
    private var api: AccountService? = null
    private var loginJob: Job? = null
    private var refreshJob: Job? = null
    private var pairJob: Job? = null
    private var pairGeneration = 0L
    private var guestJob: Job? = null
    private var searchJob: Job? = null
    private var guestGeneration = 0L

    /** Does again what the shown error says failed. */
    private var again: (() -> Unit)? = null
    /** The shown error came from [refresh], so the next refresh that works clears it. Others stay until dismissed. */
    private var refreshFailed = false

    private fun fail(text: String, retry: (() -> Unit)? = null) {
        again = retry; refreshFailed = false
        mutable.value = state.value.copy(error = text)
    }

    /** The error banner's Retry: the failed action once more, or the lists. */
    fun retry() {
        val action = again
        dismissError()
        if (action != null) action() else refresh()
    }

    init {
        scope.launch {
            val saved = withContext(io) { store.session() }
            session = saved
            api = saved?.let { apiFactory(it.token) }
            // The computers this phone already has keys for show at once, and still connect on this
            // network when the account service cannot be reached; the service's list replaces them.
            val known = saved?.let { s -> withContext(io) { store.owned(s) }.map {
                OwnedComputer(it.computerId, it.pc.name, "", it.pc.fingerprint, linked = true, online = true)
            } } ?: emptyList()
            val friends = saved?.let { s -> withContext(io) { store.friends(s) } } ?: KnownFriends()
            mutable.value = AccountUi(ready = true, user = saved?.user, loading = saved != null, computers = known,
                friends = friends.friends, friendComputers = friends.computers)
            changes.value++
            refresh()
        }
    }

    /**
     * Signs in with an email and password. [done] gets null on success, or the words to show. When the
     * account uses two-step sign-in, [done] gets [AccountText.TWO_STEP] followed by the ticket for [twoStep].
     */
    fun signIn(email: String, password: String, done: (String?) -> Unit = {}) =
        adopt(done) { it.passwordSignIn(email.trim(), password, deviceName) }

    /** The second step of a sign-in: the ticket [signIn] gave and an authenticator or backup code. */
    fun twoStep(ticket: String, code: String, done: (String?) -> Unit = {}) =
        adopt(done) { it.twoStepSignIn(ticket, code.filterNot { c -> c.isWhitespace() }.lowercase()) }

    private fun adopt(done: (String?) -> Unit, attempt: suspend (AccountService) -> SignInPoll.Authorized) {
        if (!state.value.ready || state.value.busy || session != null) return
        val epoch = ++generation
        mutable.value = state.value.copy(busy = true, error = null)
        loginJob = scope.launch {
            val service = apiFactory(null)
            var authorized = false
            var adopted = false
            try {
                val result = attempt(service)
                if (epoch != generation) return@launch
                authorized = true
                val user = service.me()
                val saved = AccountSession(user, result.token)
                // A cancel/sign-out during Keystore I/O must not leave a persisted login.
                withContext(NonCancellable) {
                    transition.withLock {
                        if (epoch == generation) {
                            withContext(io) { store.saveSession(saved) }
                            if (epoch != generation) withContext(io) { store.clearSession(saved) }
                            else {
                                session = saved; api = service; adopted = true
                                mutable.value = AccountUi(ready = true, user = user, loading = true)
                                changes.value++
                            }
                        }
                    }
                }
                if (adopted) { done(null); refresh() }
            } catch (e: CancellationException) { throw e }
            catch (e: TwoStepRequired) {
                if (epoch == generation) {
                    mutable.value = state.value.copy(busy = false, error = null)
                    done(AccountText.TWO_STEP + e.ticket)
                }
            }
            catch (e: Exception) {
                if (epoch == generation) {
                    mutable.value = state.value.copy(busy = false, error = null)
                    done(message(e))
                }
            } finally {
                if (authorized && !adopted) withContext(NonCancellable) { runCatching { service.logout() } }
            }
        }
    }

    /**
     * Runs one Security settings call with the signed-in session. [done] gets the answer, or the words to show.
     * Sign out everywhere also ends this session, so the phone signs out here afterwards.
     */
    fun <T> security(call: suspend (AccountService) -> T, done: (Result<T>) -> Unit) {
        val service = api ?: return done(Result.failure(AccountException(AccountError.SIGN_IN_REQUIRED)))
        val epoch = generation
        scope.launch {
            val result = try { Result.success(call(service)) }
                catch (e: CancellationException) { throw e }
                catch (e: Exception) { Result.failure(AccountException(AccountError.REQUEST_FAILED, message(e))) }
            if (epoch == generation) done(result)
        }
    }

    /** Ends every session of the account. This phone signs out too, with a note saying what happened. */
    fun signOutEverywhere(done: (String?) -> Unit) {
        security({ it.signOutEverywhere() }) { result ->
            result.fold(onSuccess = {
                // The service already ended this session with the others.
                endSession(AccountText.SIGNED_OUT_EVERYWHERE, revoke = false)
                done(null)
            }, onFailure = { done(it.message) })
        }
    }

    /** Register, resend, verify, forgot and reset. [done] gets null on success, or the words to show. */
    fun auth(route: String, body: Map<String, String>, done: (String?) -> Unit) {
        if (!state.value.ready || state.value.busy || session != null) return
        val epoch = generation
        mutable.value = state.value.copy(busy = true, error = null)
        scope.launch {
            try {
                apiFactory(null).appAuth(route, body)
                if (epoch == generation) { mutable.value = state.value.copy(busy = false); done(null) }
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) {
                if (epoch == generation) { mutable.value = state.value.copy(busy = false); done(message(e)) }
            }
        }
    }

    /** Use another account server (null: Secpar's). It is saved only once it answers like one. */
    fun setServer(server: String?, done: (String?) -> Unit) {
        if (!state.value.ready || state.value.busy || session != null) return
        mutable.value = state.value.copy(busy = true, error = null)
        scope.launch {
            val ok = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) { (server ?: AccountServer.DEFAULT).let { HomeServer.forget(it); serverAnswers(HomeServer.base(it)) } }
            if (ok) AccountServer.use(server)
            mutable.value = state.value.copy(busy = false)
            done(if (ok) null else "Can't reach that server.")
        }
    }

    fun cancelSignIn() {
        if (session != null) return
        generation++
        loginJob?.cancel()
        mutable.value = state.value.copy(busy = false, error = null)
    }

    fun signOut() = endSession(null, revoke = true)

    /** The service ended the session: signs out here and says so. */
    private fun expired() = endSession(AccountException(AccountError.SIGN_IN_REQUIRED).message, revoke = false)

    /** Signs out here. [note] shows in the banner afterwards; [revoke] also ends the session at the service. */
    private fun endSession(note: String?, revoke: Boolean) {
        if (!state.value.ready) return
        val service = api.takeIf { revoke }
        val epoch = ++generation
        loginJob?.cancel(); refreshJob?.cancel(); pairJob?.cancel()
        guestGeneration++; guestJob?.cancel()
        stopPreviews()
        session = null; api = null; again = null; refreshFailed = false; refreshAgain = false
        Avatars.clear()
        com.pcremote.agent.Met.forgetAll()
        mutable.value = AccountUi(ready = true, busy = true)
        changes.value++
        scope.launch {
            val cleared = runCatching {
                transition.withLock { withContext(io) { store.clearSavedSession() } }
            }.isSuccess
            changes.value++ // Readers must also invalidate after durable credential removal.
            if (epoch == generation) mutable.value = AccountUi(ready = true,
                error = if (cleared) note else AccountText.SIGN_OUT_FAILED)
            // This API is detached from any future login. Local sign-out does not depend on network.
            if (service != null) {
                val revoked = runCatching { service.logout() }.isSuccess
                if (!revoked && note == null && epoch == generation) mutable.value = state.value.copy(
                    error = AccountText.SIGNED_OUT_OFFLINE)
            }
        }
    }

    /** The signed-in session's token, for the live channel only. */
    fun liveToken(): String? = session?.token

    @Volatile private var refreshAgain = false

    fun refresh() {
        val saved = session ?: return
        val service = api ?: return
        // A change announced while a refresh runs is fetched right after it, not dropped.
        if (refreshJob?.isActive == true) { refreshAgain = true; return }
        val epoch = generation
        refreshJob = scope.launch {
            try {
                // All five at once: the lists show after one round trip, not five.
                val (computers, friends, blocked, requests, shared, me) = kotlinx.coroutines.coroutineScope {
                    fun <T> optional(call: suspend () -> T) = async { runCatching { call() }.onFailure { if (it is CancellationException) throw it }.getOrNull() }
                    val computers = async { service.computers() }
                    val friends = optional { service.friends() }
                    val blocked = optional { service.blocks() }
                    val requests = optional { service.requests() }
                    val shared = optional { service.friendComputers() }
                    // The profile too, so a photo set on another device shows here.
                    val me = optional { service.me() }
                    Refreshed(computers.await(), friends.await(), blocked.await(), requests.await(), shared.await(), me.await())
                }
                if (epoch != generation) return@launch
                val removed = withContext(io) {
                    store.owned(saved).filter { access -> computers.none {
                        it.id == access.computerId && it.linked && it.certificateFp == access.pc.fingerprint
                    } }.onEach { store.forgetOwned(saved, it.computerId) }.isNotEmpty()
                }
                if (epoch != generation) return@launch
                mutable.value = state.value.copy(computers = computers, loading = false,
                    error = state.value.error.takeUnless { refreshFailed },
                    user = me?.takeIf { it.id == state.value.user?.id } ?: state.value.user,
                    friends = friends ?: state.value.friends, blocked = blocked ?: state.value.blocked,
                    requests = requests ?: state.value.requests, friendComputers = shared ?: state.value.friendComputers)
                withContext(io) { store.saveFriends(saved, state.value.friends, state.value.friendComputers) }
                if (epoch != generation) return@launch
                if (removed) changes.value++
                if (shared != null) syncPreviews(service, shared)
                Avatars.fetchMissing(scope, service)
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) {
                if (epoch == generation) {
                    if (e is AccountException && e.kind == AccountError.SIGN_IN_REQUIRED) expired()
                    // Known computers stay listed and connect with their saved keys. What an action said stays too.
                    else if (state.value.error == null || refreshFailed) {
                        fail(if (state.value.computers.isNotEmpty()) AccountText.UNREACHABLE else message(e))
                        refreshFailed = true
                    }
                }
            }
        }
        // Only once this one is over: started from inside it, the next would see it running and stop.
        refreshJob?.invokeOnCompletion { if (epoch == generation && refreshAgain) { refreshAgain = false; refresh() } }
    }

    fun connect(computer: OwnedComputer, onReady: (String) -> Unit) {
        val saved = session ?: return
        val service = api ?: return
        if (pairJob?.isActive == true || !computer.linked || computer.certificateFp == null) return
        val epoch = generation
        val attempt = ++pairGeneration
        mutable.value = state.value.copy(connecting = computer.id, error = null)
        pairJob = scope.launch {
            var requestId: String? = null
            try {
                val cached = withContext(io) { store.owned(saved).firstOrNull {
                    it.computerId == computer.id && it.pc.fingerprint == computer.certificateFp
                } }
                if (epoch != generation || attempt != pairGeneration) return@launch
                if (cached != null) { onReady(OwnedPcAccess.routeFor(cached.computerId)); return@launch }
                withTimeout(125_000) {
                    val pending = service.beginOwnerPair(computer.id, deviceName.take(80))
                    requestId = pending.id
                    while (now() < pending.expires) {
                        delay(2000)
                        when (val result = service.pollOwnerPair(pending.id)) {
                            is OwnerPairPoll.Pending -> Unit
                            is OwnerPairPoll.Ready -> {
                                requestId = null // Server consumed the single-use result.
                                if (epoch != generation || attempt != pairGeneration) return@withTimeout
                                if (result.expires <= now() || result.certificateFp != computer.certificateFp ||
                                    result.pairing.fingerprint != computer.certificateFp)
                                    throw AccountException(AccountError.INVALID_RESPONSE)
                                val pc = pair(result.pairing)
                                if (epoch != generation || attempt != pairGeneration) return@withTimeout
                                if (pc.fingerprint != computer.certificateFp ||
                                    (result.pairing.pcId != null && pc.id != result.pairing.pcId))
                                    throw AccountException(AccountError.INVALID_RESPONSE)
                                val committed = withContext(io) { store.saveOwned(saved, OwnedAccess(computer.id, pc)) }
                                if (epoch == generation && attempt == pairGeneration && committed) { changes.value++; onReady(OwnedPcAccess.routeFor(computer.id)) }
                                return@withTimeout
                            }
                        }
                    }
                    throw AccountException(AccountError.UNAVAILABLE)
                }
            } catch (e: TimeoutCancellationException) {
                if (epoch == generation && attempt == pairGeneration) fail("Computer didn't respond") { connect(computer, onReady) }
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) {
                if (epoch == generation && attempt == pairGeneration) fail(message(e)) { connect(computer, onReady) }
            } finally {
                if (epoch == generation && attempt == pairGeneration) mutable.value = state.value.copy(connecting = null)
                requestId?.let { id -> withContext(NonCancellable) { runCatching { service.cancelOwnerPair(id) } } }
            }
        }
    }

    /**
     * Asks to use a friend's computer, waits for the owner (every 2 seconds, until the answer or the expiry),
     * claims the one-time grant, joins the computer and calls [onReady] with the route of the session.
     */
    fun connectFriend(computer: FriendComputer, permissions: List<String>, onReady: (String) -> Unit) {
        val service = api ?: return
        val open = guestOpen ?: return
        if (session == null || guestJob?.isActive == true) return
        val epoch = generation
        val attempt = ++guestGeneration
        fun current() = epoch == generation && attempt == guestGeneration
        fun phase(p: GuestPhase) { if (current()) mutable.value = state.value.copy(guest = GuestProgress(computer.id, computer.ownerHandle, p)) }
        mutable.value = state.value.copy(guest = GuestProgress(computer.id, computer.ownerHandle, GuestPhase.ASKING), error = null)
        guestJob = scope.launch {
            var cancelable = true // the request is still ours to cancel
            var requestId: String? = null
            var failure: String? = null
            try {
                val first = service.requestAccess(computer.id, permissions)
                requestId = first.id
                if (!current()) return@launch
                phase(GuestPhase.WAITING)
                when (GuestApproval.wait(service, first, now)) {
                    Approval.Approved -> Unit
                    is Approval.Ended -> { cancelable = false; failure = FriendsConnect.declined(computer.ownerHandle); return@launch }
                    Approval.Expired -> { failure = FriendsConnect.noAnswer(computer.ownerHandle); return@launch }
                }
                if (!current()) return@launch
                phase(GuestPhase.OPENING)
                val grant = service.claimAccess(first.id)
                val route = open(grant, computer, first.permissions.toSet(), first.id)
                cancelable = false
                if (current()) onReady(route)
                else { com.pcremote.guest.GuestSessions.find(route)?.conn?.close(); com.pcremote.guest.GuestSessions.remove(route) }
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) {
                // The service is down. A computer this device was on before lets it in without it.
                val grant = if (e is AccountException && e.down && current()) GuestGrant.withoutAccounts(computer.id) else null
                if (grant != null) try {
                    cancelable = false
                    phase(GuestPhase.OPENING)
                    val route = open(grant.first, computer, grant.second, "met-${computer.id}")
                    if (current()) onReady(route)
                    else { com.pcremote.guest.GuestSessions.find(route)?.conn?.close(); com.pcremote.guest.GuestSessions.remove(route) }
                    return@launch
                } catch (e: CancellationException) { throw e } catch (e: Exception) { failure = message(e); return@launch }
                failure = if (e is AccountException && e.kind == AccountError.INPUT_NOT_ALLOWED) FriendsConnect.viewOnly(computer.ownerHandle) else message(e)
                if (e is AccountException && e.kind == AccountError.SIGN_IN_REQUIRED && current()) { failure = null; expired() }
            } finally {
                if (current()) {
                    mutable.value = state.value.copy(guest = null)
                    failure?.let { fail(it) { connectFriend(computer, permissions, onReady) } }
                }
                // A request nobody answered, or one we could not use, would stay open for the owner to allow later.
                requestId?.takeIf { cancelable }?.let { id -> withContext(NonCancellable) { runCatching { service.cancelAccess(id) } } }
            }
        }
    }

    /** Starts a preview for each friend computer that may be watched without asking, and stops the others. */
    private fun syncPreviews(service: AccountService, computers: List<FriendComputer>) {
        val open = guestOpen ?: return
        val wanted = computers.filter { it.connect == "always" }
        previewJobs.keys.filter { id -> wanted.none { it.id == id } }.forEach { id -> previewJobs.remove(id)?.cancel(); thumbs.value = thumbs.value - id }
        wanted.forEach { c ->
            if (previewJobs[c.id]?.isActive != true) previewJobs[c.id] = scope.launch { watchPreview(service, open, c) }
        }
    }

    private fun stopPreviews() {
        previewJobs.values.forEach { it.cancel() }
        previewJobs.clear()
        thumbs.value = emptyMap()
    }

    /**
     * One friend computer's preview: a view-only session that subscribes to thumbnails. The host ends it when a
     * real connection comes, and the loop starts again after a pause that grows while nothing works.
     */
    private suspend fun watchPreview(service: AccountService, open: suspend (GuestGrant, FriendComputer, Set<String>, String) -> String, c: FriendComputer) {
        var wait = 10_000L
        while (true) {
            picturesSeen.first { it }
            val started = elapsed()
            var route: String? = null
            try {
                val first = service.requestAccess(c.id, listOf("view"), preview = true)
                if (first.approved) {
                    route = open(service.claimAccess(first.id), c, first.permissions.toSet(), first.id)
                    val conn = com.pcremote.guest.GuestSessions.find(route)?.conn
                    if (conn != null && (conn.state.value as? com.pcremote.agent.AgentState.Online)?.caps?.contains("thumb") == true) {
                        coroutineScope {
                            // The last picture stays while nobody looks; the computer takes no new ones.
                            val asking = launch { picturesSeen.collect { conn.send(com.pcremote.agent.Msg.ThumbSub(it)) } }
                            val reader = launch {
                                conn.binary.collect { b ->
                                    com.pcremote.home.Thumbs.decode(b)?.let { thumbs.value = thumbs.value + (c.id to it) }
                                }
                            }
                            conn.state.first { it !is com.pcremote.agent.AgentState.Online }
                            reader.cancel(); asking.cancel()
                        }
                    } else wait = 300_000L // The computer gives no thumbnails.
                } else wait = 300_000L // The owner now wants to be asked.
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) {
                if (e is AccountException && e.kind == AccountError.SIGN_IN_REQUIRED) return
            } finally {
                thumbs.value = thumbs.value - c.id
                route?.let { com.pcremote.guest.GuestSessions.find(it)?.conn?.close(); com.pcremote.guest.GuestSessions.remove(it) }
            }
            if (elapsed() - started > 60_000) wait = 10_000L
            delay(wait)
            wait = minOf(300_000L, wait * 2)
        }
    }

    fun cancelFriendConnection() {
        guestGeneration++
        guestJob?.cancel()
        mutable.value = state.value.copy(guest = null)
    }

    fun dismissError() { again = null; mutable.value = state.value.copy(error = null) }

    fun showError(text: String, retry: (() -> Unit)? = null) = fail(text, retry)

    fun showNote(text: String) { mutable.value = state.value.copy(note = text); fadeNote() }

    /** Notes clear themselves after a while, like the other in-app notices. */
    private fun fadeNote() {
        val note = state.value.note ?: return
        scope.launch {
            delay(NOTICE_MS)
            if (state.value.note == note) mutable.value = state.value.copy(note = null)
        }
    }

    /** Add by username, accept a request, or change the lists. Refreshes the lists afterwards. */
    fun friendAction(action: FriendAction, rawId: String) {
        val service = api ?: return
        if (session == null || state.value.working) return
        val id = if (action == FriendAction.INVITE) AccountText.cleanUsername(rawId) else rawId.trim().lowercase().takeIf { AccountText.UUID_ID.matches(it) }
        if (id == null) { fail(AccountException(AccountError.BAD_NAME).message.orEmpty()); return }
        val epoch = generation
        mutable.value = state.value.copy(working = true, error = null, note = null)
        scope.launch {
            try {
                service.friendAction(action, id)
                val friends = service.friends()
                val blocked = service.blocks()
                if (epoch != generation) return@launch
                mutable.value = state.value.copy(friends = friends, blocked = blocked, working = false,
                    note = when (action) { FriendAction.INVITE -> AccountText.REQUEST_SENT; FriendAction.BLOCK -> AccountText.BLOCKED; else -> null })
                fadeNote()
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) {
                if (epoch != generation) return@launch
                if (e is AccountException && e.kind == AccountError.SIGN_IN_REQUIRED) expired()
                else { mutable.value = state.value.copy(working = false); fail(message(e)) { friendAction(action, rawId) } }
            }
        }
    }

    /** Takes a computer that is gone (uninstalled, wiped, sold) off the account, and its saved access here with it. */
    fun removeComputer(computer: OwnedComputer) {
        val service = api ?: return
        val saved = session ?: return
        if (state.value.working || !AccountText.UUID_ID.matches(computer.id)) return
        val epoch = generation
        mutable.value = state.value.copy(working = true, error = null, note = null,
            computers = state.value.computers.filterNot { it.id == computer.id })
        scope.launch {
            try {
                service.removeComputer(computer.id)
                withContext(io) { store.forgetOwned(saved, computer.id) }
                if (epoch != generation) return@launch
                mutable.value = state.value.copy(working = false)
                changes.value++
                refresh()
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) {
                if (epoch != generation) return@launch
                if (e is AccountException && e.kind == AccountError.SIGN_IN_REQUIRED) expired()
                else { mutable.value = state.value.copy(working = false); fail(message(e)) { removeComputer(computer) }; refresh() }
            }
        }
    }

    /** The directory of users who chose to appear. An empty [query] lists the first names. */
    fun search(query: String) {
        val service = api ?: return
        if (session == null) return
        val epoch = generation
        // A slow answer to an earlier text must not replace the newest one.
        searchJob?.cancel()
        searchJob = scope.launch {
            try {
                val people = service.directory(query)
                if (epoch == generation) { mutable.value = state.value.copy(people = people, peopleFor = query); Avatars.fetchMissing(scope, service) }
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) {
                if (epoch != generation) return@launch
                if (e is AccountException && e.kind == AccountError.SIGN_IN_REQUIRED) expired()
                else { mutable.value = state.value.copy(people = emptyList(), peopleFor = null); fail(message(e)) { search(query) } }
            }
        }
    }

    /** [done] gets null, or the words to show beside the switch. */
    fun setVisible(visible: Boolean, done: (String?) -> Unit = {}) {
        val service = api ?: return
        val user = state.value.user ?: return
        if (session == null) return
        val epoch = generation
        mutable.value = state.value.copy(user = user.copy(visible = visible), error = null)
        scope.launch {
            try { service.setVisible(visible); if (epoch == generation) done(null) }
            catch (e: CancellationException) { throw e }
            catch (e: Exception) {
                if (epoch != generation) return@launch
                if (e is AccountException && e.kind == AccountError.SIGN_IN_REQUIRED) expired()
                else { mutable.value = state.value.copy(user = state.value.user?.copy(visible = !visible)); done(message(e)) }
            }
        }
    }

    /** Sets the profile photo: [jpeg] from Avatars.prepare, or null to remove it. [done] gets null or the words to show. */
    fun setPhoto(jpeg: ByteArray?, done: (String?) -> Unit = {}) {
        val service = api ?: return
        val user = state.value.user ?: return
        if (session == null) return
        val epoch = generation
        mutable.value = state.value.copy(working = true, error = null)
        scope.launch {
            try {
                val version = if (jpeg == null) { service.removePhoto(); null } else service.setPhoto(jpeg)
                if (epoch != generation) return@launch
                // Kept at once, so it shows without a download.
                if (jpeg != null && version != null) withContext(io) { Avatars.store(user.handle, version, jpeg) }
                Avatars.note(user.handle, version)
                mutable.value = state.value.copy(user = state.value.user?.copy(avatar = version), working = false)
                done(null)
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) {
                if (epoch != generation) return@launch
                if (e is AccountException && e.kind == AccountError.SIGN_IN_REQUIRED) expired()
                else { mutable.value = state.value.copy(working = false); done(message(e)) }
            }
        }
    }

    /** Allows or blocks keyboard and mouse for one friend, each on its own. */
    fun friendInput(id: String, keyboard: Boolean?, mouse: Boolean?) {
        val service = api ?: return
        if (session == null || state.value.working) return
        val epoch = generation
        mutable.value = state.value.copy(working = true, error = null, note = null)
        scope.launch {
            try {
                service.friendInput(id, keyboard, mouse)
                val friends = service.friends()
                if (epoch == generation) mutable.value = state.value.copy(friends = friends, working = false)
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) {
                if (epoch != generation) return@launch
                if (e is AccountException && e.kind == AccountError.SIGN_IN_REQUIRED) expired()
                else { mutable.value = state.value.copy(working = false); fail(message(e)) { friendInput(id, keyboard, mouse) } }
            }
        }
    }

    fun friendBrowse(id: String, browse: Boolean) {
        val service = api ?: return
        if (session == null || state.value.working) return
        val epoch = generation
        mutable.value = state.value.copy(working = true, error = null, note = null)
        scope.launch {
            try {
                service.friendBrowse(id, browse)
                val friends = service.friends()
                if (epoch == generation) mutable.value = state.value.copy(friends = friends, working = false)
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) {
                if (epoch != generation) return@launch
                if (e is AccountException && e.kind == AccountError.SIGN_IN_REQUIRED) expired()
                else { mutable.value = state.value.copy(working = false); fail(message(e)) { friendBrowse(id, browse) } }
            }
        }
    }

    fun friendMic(id: String, mic: Boolean) {
        val service = api ?: return
        if (session == null || state.value.working) return
        val epoch = generation
        mutable.value = state.value.copy(working = true, error = null, note = null)
        scope.launch {
            try {
                service.friendMic(id, mic)
                val friends = service.friends()
                if (epoch == generation) mutable.value = state.value.copy(friends = friends, working = false)
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) {
                if (epoch != generation) return@launch
                if (e is AccountException && e.kind == AccountError.SIGN_IN_REQUIRED) expired()
                else { mutable.value = state.value.copy(working = false); fail(message(e)) { friendMic(id, mic) } }
            }
        }
    }

    /** Whether this friend may send their camera to your computers. */
    fun friendCam(id: String, cam: Boolean) {
        val service = api ?: return
        if (session == null || state.value.working) return
        val epoch = generation
        mutable.value = state.value.copy(working = true, error = null, note = null)
        scope.launch {
            try {
                service.friendCam(id, cam)
                val friends = service.friends()
                if (epoch == generation) mutable.value = state.value.copy(friends = friends, working = false)
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) {
                if (epoch != generation) return@launch
                if (e is AccountException && e.kind == AccountError.SIGN_IN_REQUIRED) expired()
                else { mutable.value = state.value.copy(working = false); fail(message(e)) { friendCam(id, cam) } }
            }
        }
    }

    /** Keyboard and mouse ("view" or "full") and connect policy ("ask" or "always") for one friend. */
    fun friendSetting(id: String, input: String?, connect: String?) {
        val service = api ?: return
        if (session == null || state.value.working) return
        val epoch = generation
        mutable.value = state.value.copy(working = true, error = null, note = null)
        scope.launch {
            try {
                service.friendSetting(id, input, connect)
                val friends = service.friends()
                if (epoch == generation) mutable.value = state.value.copy(friends = friends, working = false)
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) {
                if (epoch != generation) return@launch
                if (e is AccountException && e.kind == AccountError.SIGN_IN_REQUIRED) expired()
                else { mutable.value = state.value.copy(working = false); fail(message(e)) { friendSetting(id, input, connect) } }
            }
        }
    }

    /** Allow or deny a connection request, or accept or decline a friend. Refreshes the lists afterwards. */
    fun answerRequest(answer: Answer, id: String) {
        if (session == null || state.value.working) return
        mutable.value = state.value.copy(working = true, error = null, note = null)
        scope.launch {
            val ok = answerNow(answer, id)
            mutable.value = state.value.copy(working = false, note = if (ok) null else state.value.note)
        }
    }

    /** Waits for the saved login to load, answers, then reloads the lists. False when it failed. */
    suspend fun answerNow(answer: Answer, id: String): Boolean {
        state.first { it.ready }
        val service = api ?: return false
        val epoch = generation
        return try {
            service.answer(answer, id)
            val friends = runCatching { service.friends() }.getOrNull()
            val requests = runCatching { service.requests() }.getOrNull()
            if (epoch == generation) mutable.value = state.value.copy(friends = friends ?: state.value.friends,
                requests = requests ?: state.value.requests)
            true
        } catch (e: CancellationException) { throw e }
        catch (e: Exception) {
            if (epoch == generation) {
                if (e is AccountException && e.kind == AccountError.SIGN_IN_REQUIRED) expired()
                else fail(message(e)) { answerRequest(answer, id) }
            }
            false
        }
    }

    /** Friends and connection requests as the account service has them now, or null when signed out or offline. */
    suspend fun poll(): Pair<List<Friend>, List<ConnectionRequest>>? {
        state.first { it.ready }
        val service = api ?: return null
        val epoch = generation
        return try {
            val friends = service.friends()
            val requests = service.requests()
            if (epoch == generation) mutable.value = state.value.copy(friends = friends, requests = requests)
            friends to requests
        } catch (e: CancellationException) { throw e }
        catch (e: Exception) {
            if (epoch == generation && e is AccountException && e.kind == AccountError.SIGN_IN_REQUIRED) expired()
            null
        }
    }

    fun cancelConnection() {
        pairGeneration++
        pairJob?.cancel()
        mutable.value = state.value.copy(connecting = null)
    }

    private fun message(e: Exception) = (e as? AccountException)?.message ?: (e as? com.pcremote.guest.GuestException)?.message
        ?: "Connection failed"
}

private data class Refreshed(val computers: List<OwnedComputer>, val friends: List<Friend>?, val blocked: List<AccountUser>?, val requests: List<ConnectionRequest>?, val shared: List<FriendComputer>?, val me: AccountUser?)
