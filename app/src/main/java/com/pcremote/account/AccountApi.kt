package com.pcremote.account

import com.pcremote.agent.PairUri
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.*
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import java.net.URI
import java.net.URLDecoder
import java.util.concurrent.TimeUnit

/** Only the account server in use ([AccountServer]) receives the account session. No redirects or custom trust manager. */
private const val MAX_BODY = 256 * 1024
private val HEX64 = Regex("[a-f0-9]{64}")
private val IPV4_PORT = Regex("((?:\\d{1,3}\\.){3}\\d{1,3}):(\\d{1,5})")
private val DIRECTORY_QUERY = Regex("q=[a-z0-9_]{1,30}")
private val UUID = Regex("[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}")
private const val UUID_PATTERN = "[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}"
private val PERMISSIONS = setOf("view", "audio", "gamepad", "keyboard", "mouse", "clipboard", "files", "browse", "mic", "cam")
private val REQUEST_STATE = Regex("[a-z_]{1,20}")
private val GRANT_TEXT = Regex("[A-Za-z0-9_.-]{1,4096}")
/** Every path this client calls. The account session is never sent anywhere else on the service. */
private val ALLOWED_PATHS = listOf(
    Regex("/auth/(device|device/token|logout)"),
    // The app's own sign-in, sign-up and recovery forms.
    Regex("/v1/app/(sign-in|two-step|register|verify|resend|forgot|reset|code|email|handle|password)"),
    // Two-step sign-in and Sign out everywhere, from Settings.
    Regex("/v1/me/(security|sign-out-everywhere|two-step/(setup|enable|disable|backup-codes))"),
    // Linked devices: the list and removing one, from Settings.
    Regex("/v1/me/devices(/[a-f0-9]{32})?"),
    Regex("/v1/(me|me/visibility|me/avatar|computers|friends|blocks|directory|requests|friend-computers|owner-pairings)"),
    // One profile photo, by username and version.
    Regex("/v1/avatars/[a-z0-9_]{3,30}/[a-f0-9]{12}"),
    Regex("/v1/friends/by-username/[a-z0-9_]{3,30}(%40[a-z0-9.:-]{3,253})?"),
    Regex("/v1/friends/$UUID_PATTERN(/accept|/settings)?"),
    Regex("/v1/blocks/$UUID_PATTERN"),
    Regex("/v1/requests/$UUID_PATTERN(/approve|/claim|/revoke)?"),
    Regex("/v1/owner-pairings/$UUID_PATTERN"),
    Regex("/v1/computers/$UUID_PATTERN"),
    // Relay credentials for a friend's computer, which has no relay key to ask with.
    Regex("/v1/devices/relay"),
)

/** True for a URL on the account server in use with an allowed path, no fragment, and a query only on the directory. */
internal fun transportAllows(url: String): Boolean {
    val u = try { URI(url) } catch (_: Exception) { return false }
    val path = u.rawPath ?: return false
    val queryOk = u.rawQuery == null || (path == "/v1/directory" && DIRECTORY_QUERY.matches(u.rawQuery))
    return u.scheme == AccountServer.scheme() && u.rawAuthority == AccountServer.authority() && queryOk && u.rawFragment == null &&
        ALLOWED_PATHS.any { it.matches(path) }
}

enum class AccountError { NETWORK, INVALID_RESPONSE, INVALID_ARGUMENT, SIGN_IN_REQUIRED, EXPIRED, PENDING, SLOW_DOWN, UNAVAILABLE, RATE_LIMITED, REQUEST_FAILED,
    FRIEND_UNAVAILABLE, REQUEST_GONE, BAD_NAME, INPUT_NOT_ALLOWED, REQUEST_ANSWERED,
    HOST_NOT_SHARING, GRANT_NOT_AVAILABLE, ACCESS_ENDED }
open class AccountException(val kind: AccountError, detail: String? = null,
    /** The service itself can't be used right now, whatever was asked. */
    val down: Boolean = kind == AccountError.NETWORK) : Exception(detail ?: when (kind) {
    AccountError.NETWORK -> "Can't reach Secpar"
    AccountError.INVALID_RESPONSE -> "Unexpected account response."
    AccountError.INVALID_ARGUMENT -> "Invalid account request."
    AccountError.SIGN_IN_REQUIRED -> "Signed out. Sign in again"
    AccountError.EXPIRED -> "Sign-in expired. Please start again."
    AccountError.PENDING -> "Waiting for browser approval."
    AccountError.SLOW_DOWN -> "Please wait before trying again."
    AccountError.RATE_LIMITED -> "Too many attempts. Please wait and try again."
    AccountError.FRIEND_UNAVAILABLE -> "No one with that username can be added."
    AccountError.REQUEST_GONE -> "This friend request is no longer available."
    AccountError.BAD_NAME -> "Enter a username, or username@server for someone on another server."
    AccountError.INPUT_NOT_ALLOWED -> "This friend may not use the keyboard or mouse."
    AccountError.REQUEST_ANSWERED -> "Request already answered"
    AccountError.HOST_NOT_SHARING -> "That computer is offline, or it needs the latest Secpar."
    AccountError.GRANT_NOT_AVAILABLE -> "This request was already used. Ask again."
    AccountError.ACCESS_ENDED -> "Access ended"
    AccountError.UNAVAILABLE -> "Computer pairing is no longer available."
    AccountError.REQUEST_FAILED -> "The account request failed. Please try again."
})

/** The password was right and the account asks for a code from an authenticator app. */
class TwoStepRequired(val ticket: String) : AccountException(AccountError.REQUEST_FAILED, "Enter the code from your authenticator app.") {
    override fun toString() = "TwoStepRequired(redacted)"
}

/** One app signed in to the account, as Settings > Linked devices shows it. */
data class LinkedDevice(val id: String, val name: String, val platform: String, val created: Long, val lastSeen: Long,
                        val current: Boolean, val computers: List<String>)
/** One line of the pairing history: signed_in, paired (with [computer]), removed or signed_out. */
data class DeviceEvent(val device: String, val event: String, val computer: String, val at: Long)
class LinkedDevices(val devices: List<LinkedDevice>, val history: List<DeviceEvent>)

/** Two-step sign-in, as Settings shows it. */
data class SecurityStatus(val twoStep: Boolean, val backupCodes: Int)
/** The authenticator key, as text and as an otpauth link for the QR code. */
class TwoStepSetup(val secret: String, val uri: String) { override fun toString() = "TwoStepSetup(redacted)" }

/** Transport seam for JVM tests. Request/response string representations never include payloads. */
class AccountRequest(val method: String, val url: String, val bearer: String?, val body: String?,
    /** A JPEG profile photo instead of a JSON body. */
    val image: ByteArray? = null) {
    override fun toString() = "AccountRequest($method, redacted)"
}
class AccountResponse(val status: Int, val body: ByteArray) {
    override fun toString() = "AccountResponse($status, redacted)"
}
/** A device name for an HTTP header: percent-encoded, since headers carry ASCII only. */
internal fun deviceHeader(name: String): String =
    java.net.URLEncoder.encode(name.filterNot { it.isISOControl() }.take(60), "UTF-8").replace("+", "%20")

fun interface AccountTransport { fun execute(request: AccountRequest): AccountResponse }

class OkHttpAccountTransport : AccountTransport {
    private val client = OkHttpClient.Builder().followRedirects(false).followSslRedirects(false)
        .connectTimeout(8, TimeUnit.SECONDS).readTimeout(12, TimeUnit.SECONDS)
        .writeTimeout(12, TimeUnit.SECONDS).callTimeout(20, TimeUnit.SECONDS).build()
    override fun execute(request: AccountRequest): AccountResponse {
        if (!transportAllows(request.url)) throw AccountException(AccountError.INVALID_ARGUMENT)
        val req = Request.Builder().url(request.url).header("Accept", "application/json")
            .apply { request.bearer?.let { header("Authorization", "Bearer $it")
                // Names this phone in the account's Linked devices, kept current on every call.
                header("X-Secpar-Device", deviceHeader("Secpar Android (${android.os.Build.MODEL})"))
                header("X-Secpar-Platform", "android") } }
            .method(request.method, request.image?.toRequestBody("image/jpeg".toMediaType()) ?: requestBody(request.method, request.body)).build()
        return client.newCall(req).execute().use { response ->
            val body = response.body ?: throw AccountException(AccountError.INVALID_RESPONSE)
            if (body.contentLength() > MAX_BODY) throw AccountException(AccountError.INVALID_RESPONSE)
            val output = java.io.ByteArrayOutputStream()
            val source = body.byteStream()
            val buffer = ByteArray(8192)
            while (true) {
                val count = source.read(buffer, 0, minOf(buffer.size, MAX_BODY + 1 - output.size()))
                if (count < 0) break
                output.write(buffer, 0, count)
                if (output.size() > MAX_BODY) throw AccountException(AccountError.INVALID_RESPONSE)
            }
            val bytes = output.toByteArray()
            if (bytes.size > MAX_BODY) throw AccountException(AccountError.INVALID_RESPONSE)
            AccountResponse(response.code, bytes)
        }
    }
}

data class AccountUser(val id: String, val handle: String, val visible: Boolean = false,
    /** The version of their profile photo, or null for the initial. */
    val avatar: String? = null)
/** [input] is "view" or "full" and [connect] is "ask" or "always": what this friend may do on the computers you host. */
@kotlinx.serialization.Serializable
data class Friend(val id: String, val handle: String, val state: String, val requester: String,
    val input: String = "view", val connect: String = "ask",
    /** Keyboard and mouse are set apart. An older service sends only [input], which then decides both. */
    val keyboard: Boolean = input == "full", val mouse: Boolean = input == "full",
    /** Whether this friend may browse your files. An older service leaves it out. */
    val browse: Boolean = false,
    /** Whether this friend may send their microphone to your computers. Null: an older service, so no switch. */
    val mic: Boolean? = null,
    /** The same for their camera. */
    val cam: Boolean? = null,
    val avatar: String? = null) {
    val accepted get() = state == "accepted"
    val pending get() = state == "pending"
}
/** One registered user who chose to appear in search. [relation] is none, requested, incoming or friend. */
data class DirectoryEntry(val handle: String, val cursor: String, val relation: String, val avatar: String? = null)
/** A connection request waiting for this account's answer. */
data class ConnectionRequest(val id: String, val owner: String, val guestHandle: String, val computerName: String?,
    val requested: List<String>, val state: String, val guestAvatar: String? = null)
enum class Answer { ALLOW_CONNECTION, DENY_CONNECTION, ACCEPT_FRIEND, DECLINE_FRIEND }
data class OwnedComputer(val id: String, val name: String, val platform: String, val certificateFp: String?, val linked: Boolean, val online: Boolean,
    /** Who is using it now, as its host reported. An older service leaves this out. */
    val viewers: List<String> = emptyList())
/** A computer of an accepted friend that is online and lets friends connect. */
@kotlinx.serialization.Serializable
data class FriendComputer(val id: String, val name: String, val platform: String, val owner: String, val ownerHandle: String,
    /** What the owner lets this account do there. An older service leaves these out. */
    val connect: String = "ask", val keyboard: Boolean = false, val mouse: Boolean = false,
    /** Whether the owner lets you browse this computer's files. */
    val browse: Boolean = false,
    /** Whether the owner lets you send your microphone there. */
    val mic: Boolean = false,
    /** The same for your camera. */
    val cam: Boolean = false,
    val ownerAvatar: String? = null)
/** A request to use a friend's computer. [expires] is a Unix second. [permissions] is what the Worker kept. */
data class AccessRequest(val id: String, val state: String, val expires: Long, val permissions: List<String>) {
    val approved get() = state == "approved"
    val pending get() = state == "pending"
}
/** The one-time answer to a claim. It works once and for 60 seconds. */
class GuestGrant(val grant: String, val expiresAt: Long, val pc: String, val relay: String, val fingerprint: String?,
    /** TURN for when the two networks cannot reach each other; null when the account has none. */
    val turn: com.pcremote.remote.TurnServer? = null) {
    override fun toString() = "GuestGrant(redacted)"

    companion object {
        /** For a computer this device was on before, which decides by what it last heard of its friends. With what it allowed then. */
        fun withoutAccounts(computer: String): Pair<GuestGrant, Set<String>>? {
            val (pin, met) = com.pcremote.agent.Met.withoutAccounts(computer) ?: return null
            val friend = met.friend ?: return null
            return GuestGrant("", 0, met.pc, friend.relay, pin) to friend.permissions
        }
    }
}
sealed interface SignInPoll {
    class Authorized(val token: String) : SignInPoll {
        override fun toString() = "Authorized(redacted)"
    }
}
data class OwnerPairPending(val id: String, val expires: Long)
sealed interface OwnerPairPoll {
    data class Pending(val id: String, val expires: Long) : OwnerPairPoll
    class Ready(val pairing: PairUri, val certificateFp: String, val expires: Long) : OwnerPairPoll {
        override fun toString() = "OwnerPairReady(redacted)"
    }
}

/** One instance belongs to one login generation; never reuse it across sign-in/sign-out. */
interface AccountService {
    /** Signs in with an email and password. The service answers with the session token. */
    suspend fun passwordSignIn(email: String, password: String): SignInPoll.Authorized
    /** The same, naming this device in the "New sign-in" email the owner gets. May throw [TwoStepRequired]. */
    suspend fun passwordSignIn(email: String, password: String, device: String): SignInPoll.Authorized = passwordSignIn(email, password)
    /** The second step: the ticket the password gave and an authenticator or backup code. */
    suspend fun twoStepSignIn(ticket: String, code: String): SignInPoll.Authorized = throw AccountException(AccountError.UNAVAILABLE)
    suspend fun security(): SecurityStatus = throw AccountException(AccountError.UNAVAILABLE)
    suspend fun twoStepSetup(): TwoStepSetup = throw AccountException(AccountError.UNAVAILABLE)
    /** Turns two-step sign-in on with the first authenticator code. Returns the backup codes. */
    suspend fun twoStepEnable(code: String): List<String> = throw AccountException(AccountError.UNAVAILABLE)
    suspend fun twoStepDisable(code: String) { throw AccountException(AccountError.UNAVAILABLE) }
    suspend fun newBackupCodes(code: String): List<String> = throw AccountException(AccountError.UNAVAILABLE)
    /** Ends every session of the account, this one too, and makes its computers forget devices paired through it. */
    suspend fun signOutEverywhere() { throw AccountException(AccountError.UNAVAILABLE) }
    /** Every app signed in to the account, with what each paired with, and the pairing history. */
    suspend fun linkedDevices(): LinkedDevices = throw AccountException(AccountError.UNAVAILABLE)
    /** Signs one other device out; the account's computers forget it at their next check. */
    suspend fun removeDevice(id: String) { throw AccountException(AccountError.UNAVAILABLE) }
    /** Takes a computer that is gone (uninstalled, wiped, sold) off the account for good. */
    suspend fun removeComputer(id: String) { throw AccountException(AccountError.UNAVAILABLE) }
    /** The other forms: register, resend, verify, forgot and reset. Throws with a plain message on a refusal. */
    suspend fun appAuth(route: String, body: Map<String, String>)
    suspend fun me(): AccountUser
    suspend fun computers(): List<OwnedComputer>
    suspend fun beginOwnerPair(computerId: String, deviceName: String): OwnerPairPending
    suspend fun pollOwnerPair(requestId: String): OwnerPairPoll
    suspend fun cancelOwnerPair(requestId: String)
    suspend fun logout()
    suspend fun friends(): List<Friend> = emptyList()
    suspend fun blocks(): List<AccountUser> = emptyList()
    /** One change to the friend or block lists. */
    suspend fun friendAction(action: FriendAction, id: String) {}
    suspend fun directory(query: String): List<DirectoryEntry> = emptyList()
    suspend fun setVisible(visible: Boolean) {}
    /** Null leaves that setting as it is. */
    suspend fun friendSetting(id: String, input: String?, connect: String?) {}
    suspend fun friendInput(id: String, keyboard: Boolean?, mouse: Boolean?) {}
    suspend fun friendBrowse(id: String, browse: Boolean) {}
    suspend fun friendMic(id: String, mic: Boolean) {}
    suspend fun friendCam(id: String, cam: Boolean) {}
    suspend fun requests(): List<ConnectionRequest> = emptyList()
    suspend fun answer(answer: Answer, id: String) {}
    suspend fun friendComputers(): List<FriendComputer> = emptyList()
    /** [preview]: a view-only request for a card thumbnail, which the owner's apps don't announce. */
    suspend fun requestAccess(computer: String, permissions: List<String>, preview: Boolean = false): AccessRequest = throw AccountException(AccountError.UNAVAILABLE)
    suspend fun accessStatus(id: String): AccessRequest = throw AccountException(AccountError.UNAVAILABLE)
    suspend fun claimAccess(id: String): GuestGrant = throw AccountException(AccountError.UNAVAILABLE)
    suspend fun cancelAccess(id: String) {}
    /** Sets the profile photo (a square JPEG, see Avatars.prepare). Answers its version. */
    suspend fun setPhoto(jpeg: ByteArray): String = throw AccountException(AccountError.UNAVAILABLE)
    suspend fun removePhoto() { throw AccountException(AccountError.UNAVAILABLE) }
    /** One person's profile photo, by username and the version a list named. */
    suspend fun photo(handle: String, version: String): ByteArray = throw AccountException(AccountError.UNAVAILABLE)
}

/** The calls the Friends page makes. Paths and verbs match the desktop client. */
enum class FriendAction(val method: String, val collection: String, val suffix: String = "") {
    INVITE("PUT", "friends/by-username"), ACCEPT("POST", "friends", "/accept"), REMOVE("DELETE", "friends"),
    BLOCK("PUT", "blocks"), UNBLOCK("DELETE", "blocks");
    /** [id] is a username for INVITE and an account id for every other action. */
    fun path(id: String) = "/v1/$collection/$id$suffix"
}

class AccountApi(sessionToken: String? = null, private val transport: AccountTransport = OkHttpAccountTransport(),
    private val now: () -> Long = { System.currentTimeMillis() / 1000 }) : AccountService {
    @Volatile private var bearer: String? = null
    init { setSession(sessionToken) }
    fun setSession(token: String?) {
        if (token != null && !HEX64.matches(token)) throw AccountException(AccountError.INVALID_ARGUMENT)
        bearer = token
    }

    override suspend fun passwordSignIn(email: String, password: String) = passwordSignIn(email, password, "an Android device")

    override suspend fun passwordSignIn(email: String, password: String, device: String): SignInPoll.Authorized {
        argument(email.length in 3..254 && password.length in 1..256)
        val name = device.filterNot { it.isISOControl() }.take(60).ifBlank { "an Android device" }
        return session(call("POST", "/v1/app/sign-in", obj("email" to email, "password" to password, "device" to name, "platform" to "android"), authenticated = false, plain = true).objectValue())
    }

    override suspend fun twoStepSignIn(ticket: String, code: String): SignInPoll.Authorized {
        argument(HEX64.matches(ticket) && code.length in 6..20)
        return session(call("POST", "/v1/app/two-step", obj("ticket" to ticket, "code" to code, "platform" to "android"), authenticated = false, plain = true).objectValue())
    }

    override suspend fun security(): SecurityStatus {
        val o = call("GET", "/v1/me/security").objectValue()
        val on = (o["two_step"] as? JsonPrimitive)?.takeIf { !it.isString }?.booleanOrNull ?: invalid()
        return SecurityStatus(on, ((o["backup_codes"] as? JsonPrimitive)?.intOrNull ?: 0).coerceIn(0, 99))
    }

    override suspend fun twoStepSetup(): TwoStepSetup {
        val o = call("POST", "/v1/me/two-step/setup", obj()).objectValue()
        val secret = o.text("secret").also { valid(Regex("[A-Z2-7]{16,64}").matches(it)) }
        val uri = o.text("uri").also { valid(it.startsWith("otpauth://totp/") && it.length <= 400) }
        return TwoStepSetup(secret, uri)
    }

    private fun backupCodes(o: JsonObject): List<String> {
        val codes = (o["backup_codes"] as? JsonArray ?: invalid()).map { (it as? JsonPrimitive)?.takeIf { p -> p.isString }?.content ?: invalid() }
        valid(codes.size in 1..20 && codes.all { it.length <= 16 && safeText(it, 16) })
        return codes
    }
    override suspend fun twoStepEnable(code: String) = backupCodes(call("POST", "/v1/me/two-step/enable", obj("code" to code)).objectValue())
    override suspend fun newBackupCodes(code: String) = backupCodes(call("POST", "/v1/me/two-step/backup-codes", obj("code" to code)).objectValue())
    override suspend fun twoStepDisable(code: String) { call("POST", "/v1/me/two-step/disable", obj("code" to code)) }
    override suspend fun signOutEverywhere() {
        try { call("POST", "/v1/me/sign-out-everywhere", obj()) } finally { bearer = null }
    }

    override suspend fun linkedDevices(): LinkedDevices {
        val o = call("GET", "/v1/me/devices").objectValue()
        fun JsonObject.plain(key: String, max: Int) = ((get(key) as? JsonPrimitive)?.takeIf { it.isString }?.content ?: "").filterNot { it.isISOControl() }.take(max)
        fun JsonObject.number(key: String) = (get(key) as? JsonPrimitive)?.takeIf { !it.isString }?.longOrNull?.coerceAtLeast(0) ?: 0L
        val devices = (o["devices"] as? JsonArray ?: invalid()).take(60).mapNotNull { row ->
            val d = row as? JsonObject ?: return@mapNotNull null
            val id = d.plain("id", 32).takeIf { HEX32.matches(it) } ?: return@mapNotNull null
            LinkedDevice(id, d.plain("name", 60), d.plain("platform", 10), d.number("created"), d.number("last_seen"),
                (d["current"] as? JsonPrimitive)?.takeIf { !it.isString }?.booleanOrNull ?: false,
                (d["computers"] as? JsonArray)?.take(20)?.mapNotNull { (it as? JsonObject)?.plain("name", 60)?.takeIf { n -> n.isNotBlank() } } ?: emptyList())
        }
        val history = (o["history"] as? JsonArray)?.take(50)?.mapNotNull { row ->
            val e = row as? JsonObject ?: return@mapNotNull null
            // A line with no device name says nothing, so it isn't shown.
            DeviceEvent(e.plain("device", 60), e.plain("event", 16), e.plain("computer", 60), e.number("at")).takeIf { it.device.isNotBlank() }
        } ?: emptyList()
        return LinkedDevices(devices, history)
    }

    override suspend fun removeDevice(id: String) {
        argument(HEX32.matches(id))
        call("DELETE", "/v1/me/devices/$id")
    }

    override suspend fun removeComputer(id: String) {
        argument(UUID.matches(id))
        call("DELETE", "/v1/computers/$id")
    }

    private fun session(o: JsonObject): SignInPoll.Authorized {
        val token = o.text("token").also { valid(HEX64.matches(it)) }
        setSession(token)
        return SignInPoll.Authorized(token)
    }

    override suspend fun appAuth(route: String, body: Map<String, String>) {
        argument(route in setOf("register", "resend", "verify", "forgot", "reset"))
        argument(body.size <= 4 && body.all { (k, v) -> k in setOf("email", "password", "handle", "code") && v.length <= 256 })
        call("POST", "/v1/app/$route", buildJsonObject { body.forEach { (k, v) -> put(k, v) } }, authenticated = false, plain = true)
    }

    override suspend fun me(): AccountUser {
        val o = call("GET", "/v1/me").objectValue()
        val visible = (o["visible"] as? JsonPrimitive)?.takeIf { !it.isString }?.booleanOrNull ?: false
        val user = AccountUser(o.text("id").also { valid(UUID.matches(it)) }, o.text("handle").also { valid(safeText(it, 80)) }, visible, o.avatar("avatar"))
        Avatars.note(user.handle, user.avatar)
        return user
    }

    override suspend fun computers(): List<OwnedComputer> {
        val rows = call("GET", "/v1/computers") as? JsonArray ?: invalid()
        valid(rows.size <= 256)
        return rows.map { row ->
            val o = row.objectValue()
            val fp = o["certificate_fp"].let { if (it == JsonNull) null else (it as? JsonPrimitive)?.takeIf { p -> p.isString }?.content ?: invalid() }
            valid(fp == null || HEX64.matches(fp))
            val linked = o.bit("linked")
            valid(!linked || fp != null)
            OwnedComputer(o.text("id").also { valid(UUID.matches(it)) },
                o.text("name").also { valid(safeText(it, 320)) },
                o.text("platform").also { valid(safeText(it, 16)) }, fp, linked, o.bit("online"),
                // Display only: anything malformed is left out rather than failing the list.
                (o["viewers"] as? JsonArray).orEmpty().mapNotNull { v -> (v as? JsonPrimitive)?.takeIf { it.isString }?.content?.takeIf { safeText(it, 64) } }.take(8))
        }
    }

    override suspend fun friends(): List<Friend> {
        val rows = call("GET", "/v1/friends") as? JsonArray ?: invalid()
        valid(rows.size <= 1024)
        return rows.map { row ->
            val o = row.objectValue()
            val state = o.text("state").also { valid(it == "accepted" || it == "pending") }
            val input = o.optionalChoice("input", "view", "full")
            fun flag(key: String) = (o[key] as? JsonPrimitive)?.takeIf { !it.isString }?.booleanOrNull ?: (input == "full")
            Friend(o.text("id").also { valid(UUID.matches(it)) }, o.text("handle").also { valid(safeText(it, 80)) },
                state, o.text("requester").also { valid(UUID.matches(it)) },
                input, o.optionalChoice("connect", "ask", "always"), flag("keyboard"), flag("mouse"),
                (o["browse"] as? JsonPrimitive)?.takeIf { !it.isString }?.booleanOrNull ?: false,
                (o["mic"] as? JsonPrimitive)?.takeIf { !it.isString }?.booleanOrNull,
                (o["cam"] as? JsonPrimitive)?.takeIf { !it.isString }?.booleanOrNull, o.avatar("avatar"))
        }.onEach { Avatars.note(it.handle, it.avatar) }
    }

    override suspend fun directory(query: String): List<DirectoryEntry> {
        val name = query.trim().removePrefix("@").lowercase()
        if (name.length > 30 || !name.all { it in 'a'..'z' || it in '0'..'9' || it == '_' }) return emptyList()
        val rows = call("GET", if (name.isEmpty()) "/v1/directory" else "/v1/directory?q=$name") as? JsonArray ?: invalid()
        valid(rows.size <= 20)
        return rows.map { row ->
            val o = row.objectValue()
            DirectoryEntry(o.text("handle").also { valid(safeText(it, 80)) }, o.text("cursor").also { valid(safeText(it, 80)) },
                o.text("relation").also { valid(it in setOf("none", "requested", "incoming", "friend")) }, o.avatar("avatar"))
        }.onEach { Avatars.note(it.handle, it.avatar) }
    }

    override suspend fun setVisible(visible: Boolean) {
        call("PUT", "/v1/me/visibility", buildJsonObject { put("visible", visible) })
    }

    override suspend fun friendSetting(id: String, input: String?, connect: String?) {
        pathId(id)
        argument(input == null || input == "view" || input == "full")
        argument(connect == null || connect == "ask" || connect == "always")
        argument(input != null || connect != null)
        call("PUT", "/v1/friends/$id/settings", buildJsonObject {
            input?.let { put("input", it) }
            connect?.let { put("connect", it) }
        })
    }

    override suspend fun friendBrowse(id: String, browse: Boolean) {
        pathId(id)
        call("PUT", "/v1/friends/$id/settings", buildJsonObject { put("browse", browse) })
    }

    override suspend fun friendMic(id: String, mic: Boolean) {
        pathId(id)
        call("PUT", "/v1/friends/$id/settings", buildJsonObject { put("mic", mic) })
    }

    override suspend fun friendCam(id: String, cam: Boolean) {
        pathId(id)
        call("PUT", "/v1/friends/$id/settings", buildJsonObject { put("cam", cam) })
    }

    override suspend fun friendInput(id: String, keyboard: Boolean?, mouse: Boolean?) {
        pathId(id)
        argument(keyboard != null || mouse != null)
        call("PUT", "/v1/friends/$id/settings", buildJsonObject {
            keyboard?.let { put("keyboard", it) }
            mouse?.let { put("mouse", it) }
        })
    }

    override suspend fun requests(): List<ConnectionRequest> {
        val rows = call("GET", "/v1/requests") as? JsonArray ?: invalid()
        valid(rows.size <= 1024)
        return rows.map { row ->
            val o = row.objectValue()
            val requested = Json.parseToJsonElement(o.text("requested")) as? JsonArray ?: invalid()
            val name = (o["computer_name"] as? JsonPrimitive)?.takeIf { it.isString }?.content
            ConnectionRequest(o.text("id").also { valid(UUID.matches(it)) }, o.text("owner").also { valid(UUID.matches(it)) },
                o.text("guest_handle").also { valid(safeText(it, 80)) }, name?.takeIf { safeText(it, 320) },
                requested.map { (it as? JsonPrimitive)?.takeIf { p -> p.isString }?.content ?: invalid() }, o.text("state"), o.avatar("guest_avatar"))
        }.onEach { Avatars.note(it.guestHandle, it.guestAvatar) }
    }

    override suspend fun answer(answer: Answer, id: String) {
        pathId(id)
        when (answer) {
            Answer.ACCEPT_FRIEND -> call("POST", "/v1/friends/$id/accept", obj())
            Answer.DECLINE_FRIEND -> call("DELETE", "/v1/friends/$id")
            Answer.DENY_CONNECTION -> call("POST", "/v1/requests/$id/revoke", obj())
            Answer.ALLOW_CONNECTION -> {
                val row = call("GET", "/v1/requests/$id").objectValue()
                val requested = Json.parseToJsonElement(row.text("requested")) as? JsonArray ?: invalid()
                call("POST", "/v1/requests/$id/approve", buildJsonObject { put("permissions", requested) })
            }
        }
    }

    override suspend fun friendComputers(): List<FriendComputer> {
        val rows = call("GET", "/v1/friend-computers") as? JsonArray ?: invalid()
        valid(rows.size <= 256)
        // One computer the app cannot read is left out; the others still show.
        return rows.mapNotNull { row -> runCatching {
            val o = row.objectValue()
            FriendComputer(o.text("id").also { valid(UUID.matches(it)) }, o.text("name").also { valid(safeText(it, 320)) },
                ((o["platform"] as? JsonPrimitive)?.takeIf { it.isString }?.content ?: "").also { valid(it.isEmpty() || safeText(it, 16)) },
                o.text("owner").also { valid(UUID.matches(it)) },
                o.text("owner_handle").also { valid(safeText(it, 80)) },
                o.optionalChoice("connect", "ask", "always"),
                (o["keyboard"] as? JsonPrimitive)?.takeIf { !it.isString }?.booleanOrNull ?: false,
                (o["mouse"] as? JsonPrimitive)?.takeIf { !it.isString }?.booleanOrNull ?: false,
                (o["browse"] as? JsonPrimitive)?.takeIf { !it.isString }?.booleanOrNull ?: false,
                (o["mic"] as? JsonPrimitive)?.takeIf { !it.isString }?.booleanOrNull ?: false,
                (o["cam"] as? JsonPrimitive)?.takeIf { !it.isString }?.booleanOrNull ?: false, o.avatar("owner_avatar"))
        }.getOrNull() }.onEach { Avatars.note(it.ownerHandle, it.ownerAvatar) }
    }

    override suspend fun setPhoto(jpeg: ByteArray): String {
        argument(jpeg.size in 1..Avatars.MAX_UPLOAD)
        return call("PUT", "/v1/me/avatar", image = jpeg).objectValue().text("avatar").also { valid(Avatars.VERSION.matches(it)) }
    }

    override suspend fun removePhoto() { call("DELETE", "/v1/me/avatar") }

    override suspend fun photo(handle: String, version: String): ByteArray = withContext(Dispatchers.IO) {
        argument(AccountText.cleanUsername(handle) == handle && Avatars.VERSION.matches(version))
        val token = bearer ?: throw AccountException(AccountError.SIGN_IN_REQUIRED)
        val response = try { transport.execute(AccountRequest("GET", "${AccountServer.origin}/v1/avatars/$handle/$version", token, null)) }
            catch (e: AccountException) { throw e } catch (_: java.io.IOException) { throw AccountException(AccountError.NETWORK) }
        if (response.status !in 200..299 || response.body.isEmpty() || response.body.size > Avatars.MAX_UPLOAD) throw AccountException(AccountError.REQUEST_FAILED)
        response.body
    }

    override suspend fun requestAccess(computer: String, permissions: List<String>, preview: Boolean): AccessRequest {
        pathId(computer)
        argument(permissions.isNotEmpty() && permissions.all { it in PERMISSIONS } && permissions.toSet().size == permissions.size)
        val body = buildJsonObject {
            put("computer", computer)
            put("permissions", JsonArray(permissions.map { JsonPrimitive(it) }))
            if (preview) put("preview", true)
        }
        val o = call("POST", "/v1/requests", body).objectValue()
        val state = o.text("state").also { valid(it == "pending" || it == "approved") }
        // The Worker answers with expires_in (seconds from now). The docs say expires (a Unix second). Both work.
        val expires = o.optionalPositive("expires") ?: (now() + (o.optionalPositive("expires_in") ?: 300))
        val kept = (o["permissions"] as? JsonArray)?.mapNotNull { (it as? JsonPrimitive)?.takeIf { p -> p.isString }?.content?.takeIf { p -> p in PERMISSIONS } }
        return AccessRequest(o.text("id").also { valid(UUID.matches(it)) }, state, minOf(expires, now() + 900), kept ?: permissions)
    }

    override suspend fun accessStatus(id: String): AccessRequest {
        pathId(id)
        val o = call("GET", "/v1/requests/$id").objectValue()
        valid(o.text("id") == id)
        val state = o.text("state").also { valid(REQUEST_STATE.matches(it)) }
        val list = ((o["approved"] as? JsonPrimitive)?.takeIf { it.isString }?.content ?: (o["requested"] as? JsonPrimitive)?.takeIf { it.isString }?.content)
            ?.let { runCatching { Json.parseToJsonElement(it) as? JsonArray }.getOrNull() }
            ?.mapNotNull { (it as? JsonPrimitive)?.takeIf { p -> p.isString }?.content?.takeIf { p -> p in PERMISSIONS } }.orEmpty()
        return AccessRequest(id, state, minOf(o.positive("expires"), now() + 900), list)
    }

    override suspend fun claimAccess(id: String): GuestGrant {
        pathId(id)
        val o = call("POST", "/v1/requests/$id/claim", obj()).objectValue()
        val host = o["host"] as? JsonObject ?: invalid()
        val pc = host.text("pc"); val relay = host.text("relay")
        valid(com.pcremote.guest.GuestRelay.socketUrl(relay, pc) != null)
        val fp = (host["fingerprint"] as? JsonPrimitive)?.takeIf { it.isString }?.content
        valid(fp == null || HEX64.matches(fp))
        // Without a relay a friend behind a strict NAT gets no video at all, so a failed call here is
        // tried again and logged rather than quietly joining without one.
        val turn = guestTurn()
        return GuestGrant(o.text("grant").also { valid(GRANT_TEXT.matches(it)) }, o.positive("expires_at"), pc, relay, fp, turn)
    }

    /** Relay (TURN) credentials for joining a friend's computer: three tries, each failure logged. */
    private suspend fun guestTurn(): com.pcremote.remote.TurnServer? {
        for (attempt in 1..3) {
            try {
                val t = call("POST", "/v1/devices/relay", obj()).objectValue()
                val server = t.text("server"); val host = server.substringBeforeLast(':')
                val port = server.substringAfterLast(':', "").toIntOrNull()?.takeIf { it in 1..65535 }
                if (port != null) {
                    if (attempt > 1) note("guest relay credentials on try $attempt")
                    val secpar = com.pcremote.remote.TurnServer(host, port, t.text("username"), t.text("credential"), host, 443)
                    val community = communityRelays(t)
                    if (community.isEmpty()) return secpar
                    val chosen = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) { com.pcremote.remote.RelayPick.pick(secpar, community) }
                    note(if (chosen === secpar) "Secpar's relay, ${community.size} community relays slower" else "a community relay of ${community.size}")
                    return chosen
                }
                note("guest relay try $attempt: answer not understood")
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                note("guest relay try $attempt: ${e.javaClass.simpleName} ${e.message.orEmpty().take(120)}")
            }
            if (attempt < 3) kotlinx.coroutines.delay(700L * attempt)
        }
        note("no relay credentials, joining without the relay")
        return null
    }

    /** Community relays listed beside Secpar's: a plain `a.b.c.d:port` and credentials, at most eight. */
    internal fun communityRelays(t: JsonObject): List<com.pcremote.remote.TurnServer> =
        (t["relays"] as? kotlinx.serialization.json.JsonArray).orEmpty().take(8).mapNotNull { e ->
            val r = e as? JsonObject ?: return@mapNotNull null
            fun text(k: String) = (r[k] as? JsonPrimitive)?.takeIf { it.isString }?.content?.takeIf { it.isNotEmpty() && it.length <= 512 }
            val server = text("server") ?: return@mapNotNull null
            val m = IPV4_PORT.matchEntire(server) ?: return@mapNotNull null
            val port = m.groupValues[2].toInt().takeIf { it in 1..65535 } ?: return@mapNotNull null
            if (m.groupValues[1].split('.').any { it.toInt() > 255 }) return@mapNotNull null
            com.pcremote.remote.TurnServer(m.groupValues[1], port, text("username") ?: return@mapNotNull null, text("credential") ?: return@mapNotNull null)
        }

    /** A line in the app log, which Send logs includes. Unit tests have no Android log. */
    private fun note(line: String) { runCatching { android.util.Log.w("SecparAccount", line) } }

    override suspend fun cancelAccess(id: String) {
        pathId(id)
        call("POST", "/v1/requests/$id/revoke", obj())
    }

    override suspend fun blocks(): List<AccountUser> {
        val rows = call("GET", "/v1/blocks") as? JsonArray ?: invalid()
        valid(rows.size <= 1024)
        return rows.map { row ->
            val o = row.objectValue()
            AccountUser(o.text("id").also { valid(UUID.matches(it)) }, o.text("handle").also { valid(safeText(it, 80)) })
        }
    }

    override suspend fun friendAction(action: FriendAction, id: String) {
        // The value goes into the URL path, so only a clean username or an account id gets through.
        val clean = if (action == FriendAction.INVITE) AccountText.cleanUsername(id.replace("%40", "@")) == id else UUID.matches(id)
        if (!clean) throw AccountException(AccountError.BAD_NAME)
        call(action.method, action.path(id))
    }

    override suspend fun beginOwnerPair(computerId: String, deviceName: String): OwnerPairPending {
        pathId(computerId); inputName(deviceName, 80)
        val o = call("POST", "/v1/owner-pairings", obj("computer" to computerId, "device" to deviceName)).objectValue()
        valid(o.text("state") == "pending")
        return OwnerPairPending(o.text("id").also { valid(UUID.matches(it)) }, o.positive("expires"))
    }

    override suspend fun pollOwnerPair(requestId: String): OwnerPairPoll {
        pathId(requestId)
        val o = call("GET", "/v1/owner-pairings/$requestId").objectValue()
        valid(o.text("id") == requestId)
        val expires = o.positive("expires")
        if ((o["state"] as? JsonPrimitive)?.content == "pending") return OwnerPairPoll.Pending(requestId, expires)
        val fp = o.text("certificate_fp").also { valid(HEX64.matches(it)) }
        val pair = checkedPair(o.text("link"), fp)
        return OwnerPairPoll.Ready(pair, fp, expires)
    }

    override suspend fun cancelOwnerPair(requestId: String) {
        pathId(requestId)
        valid(call("DELETE", "/v1/owner-pairings/$requestId").objectValue()["cancelled"] == JsonPrimitive(true))
    }

    /** Clears the in-memory bearer even if server revocation cannot be reached. */
    override suspend fun logout() {
        try { if (bearer != null) call("POST", "/auth/logout", obj()) }
        finally { bearer = null }
    }

    private suspend fun call(method: String, path: String, body: JsonObject? = null, authenticated: Boolean = true, plain: Boolean = false, image: ByteArray? = null): JsonElement = withContext(Dispatchers.IO) {
        val token = if (authenticated) bearer ?: throw AccountException(AccountError.SIGN_IN_REQUIRED) else null
        try {
            val response = transport.execute(AccountRequest(method, AccountServer.origin + path, token, body?.toString(), image))
            valid(response.body.size <= MAX_BODY)
            val data = if (response.body.isEmpty()) JsonNull else Json.parseToJsonElement(response.body.decodeToString(throwOnInvalidSequence = true))
            if (response.status !in 200..299) {
                val code = (data as? JsonObject)?.get("error")?.let { it as? JsonPrimitive }?.content
                if (code == "two_step_required") {
                    val ticket = (data as? JsonObject)?.get("ticket")?.let { it as? JsonPrimitive }?.takeIf { it.isString }?.content
                    throw TwoStepRequired(ticket?.takeIf { HEX64.matches(it) } ?: invalid())
                }
                when (code) {
                    "wrong_code" -> throw AccountException(AccountError.REQUEST_FAILED, "That code is wrong. Use the newest code from your authenticator app, or a backup code.")
                    "two_step_already_on" -> throw AccountException(AccountError.REQUEST_FAILED, "Two-step sign-in is already on.")
                    "two_step_off" -> throw AccountException(AccountError.REQUEST_FAILED, "Two-step sign-in is off.")
                    "two_step_not_set_up" -> throw AccountException(AccountError.REQUEST_FAILED, "Start again with Turn on.")
                    "unsupported_image", "invalid_image_size" -> throw AccountException(AccountError.REQUEST_FAILED, "Can't use that picture")
                    "request_too_large" -> throw AccountException(AccountError.REQUEST_FAILED, "That picture is too large")
                }
                // The sign-in forms get the service's own plain words when they are short and safe to show.
                val words = (data as? JsonObject)?.get("message")?.let { it as? JsonPrimitive }?.takeIf { it.isString }?.content
                if (plain && code != null && words != null && words.length <= 200 && words.none { it.isISOControl() })
                    throw AccountException(AccountError.REQUEST_FAILED, words)
                throw AccountException(when {
                    code == "authorization_pending" -> AccountError.PENDING
                    code == "slow_down" -> AccountError.SLOW_DOWN
                    // Only the service's own words end a sign-in, never a bare 401 from something in between.
                    code == "session_expired" || code == "sign_in_required" -> AccountError.SIGN_IN_REQUIRED
                    code == "account_unavailable" -> AccountError.FRIEND_UNAVAILABLE
                    code == "input_not_allowed" -> AccountError.INPUT_NOT_ALLOWED
                    code == "host_not_sharing" -> AccountError.HOST_NOT_SHARING
                    code == "grant_not_available" -> AccountError.GRANT_NOT_AVAILABLE
                    code == "access_expired_or_revoked" || code == "friend_access_required" -> AccountError.ACCESS_ENDED
                    code == "request_not_pending" || code == "request_not_found" -> AccountError.REQUEST_ANSWERED
                    code == "incoming_request_not_found" -> AccountError.REQUEST_GONE
                    code == "device_code_expired_or_used" -> AccountError.EXPIRED
                    code == "pairing_request_unavailable" || code == "pairing_result_unavailable" || code == "computer_not_found" -> AccountError.UNAVAILABLE
                    response.status == 429 -> AccountError.RATE_LIMITED
                    else -> AccountError.REQUEST_FAILED
                }, down = response.status >= 500)
            }
            data
        } catch (e: CancellationException) { throw e }
        catch (e: AccountException) { throw e }
        catch (_: java.io.IOException) { throw AccountException(AccountError.NETWORK) }
        catch (_: Exception) { throw AccountException(AccountError.INVALID_RESPONSE) }
    }
}

/** OkHttp refuses a POST or PUT without a body, so friend invites, accepts and blocks send an empty one. */
internal fun requestBody(method: String, body: String?): okhttp3.RequestBody? =
    if (body == null && method in setOf("POST", "PUT", "PATCH")) "".toRequestBody(null)
    else body?.toRequestBody("application/json".toMediaType())

private val HEX32 = Regex("[a-f0-9]{32}")
private fun invalid(): Nothing = throw AccountException(AccountError.INVALID_RESPONSE)
private fun valid(value: Boolean) { if (!value) invalid() }
private fun argument(value: Boolean) { if (!value) throw AccountException(AccountError.INVALID_ARGUMENT) }
private fun pathId(id: String) = argument(UUID.matches(id))
private fun safeText(value: String, max: Int) = value.isNotBlank() && value.length <= max && value.none { it < ' ' || it == '\u007f' }
private fun inputName(value: String, max: Int) = argument(safeText(value, max))
private fun JsonElement.objectValue() = this as? JsonObject ?: invalid()
private fun JsonObject.text(key: String) = (get(key) as? JsonPrimitive)?.takeIf { it.isString }?.content ?: invalid()
private fun JsonObject.positive(key: String) = (get(key) as? JsonPrimitive)?.takeIf { !it.isString }?.longOrNull?.takeIf { it > 0 } ?: invalid()
/** A photo version, or null for none. Anything else is left out rather than failing the list. */
private fun JsonObject.avatar(key: String) = (get(key) as? JsonPrimitive)?.takeIf { it.isString }?.content?.takeIf { Avatars.VERSION.matches(it) }
private fun JsonObject.optionalPositive(key: String) = (get(key) as? JsonPrimitive)?.takeIf { !it.isString }?.longOrNull?.takeIf { it > 0 }
private fun JsonObject.optionalChoice(key: String, default: String, other: String): String {
    val value = (get(key) as? JsonPrimitive)?.takeIf { it.isString }?.content ?: return default
    valid(value == default || value == other)
    return value
}
private fun JsonObject.bit(key: String): Boolean {
    val value = (get(key) as? JsonPrimitive)?.takeIf { !it.isString }?.intOrNull ?: invalid()
    valid(value == 0 || value == 1)
    return value == 1
}
private fun obj(vararg values: Pair<String, String>) = buildJsonObject { values.forEach { put(it.first, it.second) } }

/** Strict account bootstrap links: no duplicate fields, DNS names or hidden URL components. */
private fun checkedPair(link: String, fp: String): PairUri {
    valid(link.length <= 8192)
    return try {
        val uri = URI(link)
        valid(uri.scheme == "secpar" && uri.rawAuthority == "pair" && uri.rawPath.isNullOrEmpty() && uri.rawFragment == null)
        val params = query(uri.rawQuery ?: invalid())
        valid(params.keys.all { it in setOf("n", "h", "p", "fp", "t", "r", "pc") })
        valid(params["fp"] == fp)
        val pair = PairUri.parse(link) ?: invalid()
        valid(pair.fingerprint == fp && pair.otp.length <= 256 && pair.otp.none { it < ' ' || it == '\u007f' })
        valid(pair.hosts.size <= 16 && pair.hosts.all(::numericIp))
        pair.relayUrl?.let { relay ->
            val u = URI(relay)
            valid((u.scheme == "wss" || u.scheme == "ws" && AccountServer.localHost(u.host.orEmpty().lowercase())) && !u.host.isNullOrEmpty() && u.userInfo == null && u.fragment == null && u.path == "/v1/phone")
            valid(!pair.pcId.isNullOrBlank() && query(u.rawQuery ?: invalid())["pc"] == pair.pcId)
        }
        pair
    } catch (e: AccountException) { throw e }
    catch (_: Exception) { invalid() }
}
private fun query(raw: String): Map<String, String> {
    val result = linkedMapOf<String, String>()
    raw.split('&').forEach { field ->
        val i = field.indexOf('='); valid(i > 0)
        val key = URLDecoder.decode(field.substring(0, i), "UTF-8")
        val value = URLDecoder.decode(field.substring(i + 1), "UTF-8")
        valid(!result.containsKey(key)); result[key] = value
    }
    return result
}
private fun numericIp(value: String): Boolean {
    if (':' in value) return value.matches(Regex("[0-9a-fA-F:.]+")) && runCatching { java.net.InetAddress.getByName(value) is java.net.Inet6Address }.getOrDefault(false)
    val parts = value.split('.')
    return parts.size == 4 && parts.all { it.isNotEmpty() && it.length <= 3 && it.all { ch -> ch in '0'..'9' } && (it.toIntOrNull() ?: 256) <= 255 }
}
