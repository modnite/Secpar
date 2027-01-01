package com.pcremote.account

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.autofill.ContentType
import androidx.compose.ui.semantics.contentType
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import com.pcremote.ui.components.*
import com.pcremote.ui.theme.LocalMidnight

enum class SignInStep { SIGN_IN, SIGN_UP, CODE, FORGOT, TWO_STEP, SERVER }

/** One request the form wants sent, and what to check before sending it. Pure, so tests can run it. */
object SignInRules {
    fun emailOk(email: String): Boolean {
        val e = email.trim()
        val at = e.indexOf('@')
        return e.length <= 254 && at > 0 && e.indexOf('.', at) > at + 1 && !e.endsWith(".") && e.none { it.isWhitespace() }
    }
    fun passwordOk(p: String) = p.codePointCount(0, p.length) in 8..256 && p.length <= 256
    fun handleOk(h: String) = h.length in 3..30 && h.all { it.isLetterOrDigit() && it.code < 128 || it == '_' }
    fun codeOf(raw: String) = raw.filterNot { it.isWhitespace() }
    /** Six digits from an authenticator app, or a ten character backup code with or without its dash. */
    fun twoStepOk(raw: String): Boolean {
        val plain = raw.filterNot { it.isWhitespace() || it == '-' }
        return (plain.length == 6 && plain.all { it in '0'..'9' }) || (plain.length == 10 && plain.all { it.isLetterOrDigit() && it.code < 128 })
    }

    /** Plain words for a problem the app can see before asking the service. Null means fine. */
    fun problem(step: SignInStep, reset: Boolean, email: String, password: String, handle: String, code: String, home: Boolean = false): String? = when {
        home && (step == SignInStep.SIGN_IN || step == SignInStep.FORGOT) && !handleOk(email.trim()) -> "Enter your username."
        step == SignInStep.SIGN_IN && !emailOk(email) && !handleOk(email.trim()) -> "Enter your username or email address."
        step == SignInStep.SIGN_IN && password.isEmpty() -> "Enter your password."
        step == SignInStep.SIGN_UP && !home && !emailOk(email) -> "Enter a valid email address."
        step == SignInStep.SIGN_UP && !handleOk(handle.trim()) -> "Use a username of 3 to 30 letters, numbers or underscores."
        step == SignInStep.SIGN_UP && !passwordOk(password) -> "Use a password of 8 to 256 characters."
        step == SignInStep.FORGOT && !home && !emailOk(email) -> "Enter a valid email address."
        step == SignInStep.CODE && !(codeOf(code).length == 6 && codeOf(code).all { it in '0'..'9' }) -> if (home) "Enter the six digit code." else "Enter the six digit code from the email."
        step == SignInStep.CODE && reset && !passwordOk(password) -> "Use a password of 8 to 256 characters."
        step == SignInStep.TWO_STEP && !twoStepOk(code) -> "Enter a code"
        step == SignInStep.SERVER && runCatching { AccountServer.normalize(email) }.isFailure -> "Not a server address."
        else -> null
    }
}

/** Sign in, create an account and recover a password, all inside the app. Shared by Computers and Friends. */
@Composable
fun SignInForm(acts: AccountActions, busy: Boolean, modifier: Modifier = Modifier, nearby: (() -> Unit)? = null) {
    val c = LocalMidnight.current
    var step by rememberSaveable { mutableStateOf(SignInStep.SIGN_IN) }
    var reset by rememberSaveable { mutableStateOf(false) }
    var email by rememberSaveable { mutableStateOf("") }
    var password by rememberSaveable { mutableStateOf("") }
    var handle by rememberSaveable { mutableStateOf("") }
    var code by rememberSaveable { mutableStateOf("") }
    var error by rememberSaveable { mutableStateOf("") }
    var info by rememberSaveable { mutableStateOf("") }
    var ticket by rememberSaveable { mutableStateOf("") }
    var server by rememberSaveable { mutableStateOf("") }
    var custom by remember { mutableStateOf(if (AccountServer.custom) AccountServer.origin else null) }
    val home = custom?.let { HomeServer.nameOf(it) } != null
    fun go(next: SignInStep, forReset: Boolean = false) { step = next; reset = forReset; error = ""; info = "" }
    fun signIn() = acts.signIn(email.trim(), password) { note ->
        when {
            note == null -> Unit
            note.startsWith(AccountText.TWO_STEP) -> {
                ticket = note.removePrefix(AccountText.TWO_STEP); code = ""; error = ""
                step = SignInStep.TWO_STEP; info = ""
            }
            else -> { error = note }
        }
    }
    fun twoStep() = acts.twoStep(ticket, code) { note ->
        if (note != null) {
            // A spent or expired sign-in starts again from the password.
            if (note.contains("timed out")) { step = SignInStep.SIGN_IN; ticket = ""; info = "" }
            error = note
        }
    }
    fun send(route: String, body: Map<String, String>, then: (() -> Unit)? = null) =
        acts.auth(route, body) { note ->
            if (note != null) error = note else then?.invoke()
        }
    fun sent(forReset: Boolean) { step = SignInStep.CODE; reset = forReset; code = ""; if (forReset) password = ""; error = ""; info = if (home) "The server's owner has your code" else "Code sent to ${email.trim()}" }
    fun useServer(origin: String?) = acts.setServer(origin) { note ->
        if (note != null) error = note else { custom = origin; go(SignInStep.SIGN_IN) }
    }
    fun submit() {
        if (busy) return
        error = ""
        if (step == SignInStep.SERVER) {
            val bad = SignInRules.problem(step, false, server, "", "", "")
            if (bad != null) error = bad else useServer(AccountServer.normalize(server))
            return
        }
        val bad = SignInRules.problem(step, reset, email, password, handle, code, home)
        if (bad != null) { error = bad; return }
        val mail = email.trim()
        when {
            step == SignInStep.SIGN_IN -> signIn()
            step == SignInStep.TWO_STEP -> twoStep()
            // Nothing to confirm there, so straight in.
            step == SignInStep.SIGN_UP && home -> send("register", mapOf("password" to password, "handle" to handle.trim())) { email = handle.trim(); signIn() }
            step == SignInStep.SIGN_UP -> send("register", mapOf("email" to mail, "password" to password, "handle" to handle.trim())) { sent(false) }
            step == SignInStep.FORGOT -> send("forgot", mapOf("email" to mail)) { sent(true) }
            reset -> send("reset", mapOf("email" to mail, "code" to SignInRules.codeOf(code), "password" to password)) {
                step = SignInStep.SIGN_IN; reset = false; code = ""; error = ""; info = "Password changed"
            }
            else -> send("verify", mapOf("email" to mail, "code" to SignInRules.codeOf(code))) { signIn() }
        }
    }
    // Back steps out of a form the way its own link does, instead of leaving the app.
    androidx.activity.compose.BackHandler(step != SignInStep.SIGN_IN) { ticket = ""; code = ""; go(SignInStep.SIGN_IN) }
    val titles = mapOf(SignInStep.SIGN_IN to "Sign in to Secpar", SignInStep.SIGN_UP to "Create an account", SignInStep.FORGOT to "Reset your password",
        SignInStep.TWO_STEP to "Two-step sign-in", SignInStep.SERVER to "Account server")
    // A readable width in landscape and wide windows instead of fields stretched edge to edge.
    Column(modifier.fillMaxWidth().wrapContentWidth(androidx.compose.ui.Alignment.CenterHorizontally).widthIn(max = 440.dp).fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        // As on the desktop: the title in the display face, and on the first step what an account is for.
        Text(if (step == SignInStep.CODE) (if (reset) "Choose a new password" else "Enter the code") else titles.getValue(step),
            color = c.text, style = com.pcremote.ui.theme.displayStyle(24))
        if (info.isNotEmpty()) Text(info, color = c.textDim, style = MaterialTheme.typography.bodyMedium)
        // Signing in takes the username too; signing up and resetting need the email for the code.
        if (step == SignInStep.SERVER) FlatField(server, { server = it }, "Name or address", Modifier.fillMaxWidth(), keyboardType = KeyboardType.Uri, onGo = ::submit)
        if (step != SignInStep.CODE && step != SignInStep.TWO_STEP && step != SignInStep.SERVER && !(home && step == SignInStep.SIGN_UP)) FlatField(email, { email = it }, if (home) "Username" else if (step == SignInStep.SIGN_IN) "Username or email" else "Email", Modifier.fillMaxWidth().semantics { contentType = if (home) ContentType.Username else ContentType.EmailAddress },
            keyboardType = if (home) KeyboardType.Ascii else KeyboardType.Email, onGo = if (step == SignInStep.FORGOT) ::submit else null)
        if (step == SignInStep.SIGN_UP) FlatField(handle, { handle = it }, "Username", Modifier.fillMaxWidth().semantics { contentType = ContentType.NewUsername })
        if (step == SignInStep.CODE) FlatField(code, { code = it }, "Six digit code", Modifier.fillMaxWidth().semantics { contentType = ContentType.SmsOtpCode },
            keyboardType = KeyboardType.NumberPassword, mono = true, onGo = if (reset) null else ::submit)
        if (step == SignInStep.TWO_STEP) {
            FlatField(code, { code = it }, "Authenticator or backup code", Modifier.fillMaxWidth().semantics { contentType = ContentType.SmsOtpCode },
                keyboardType = KeyboardType.Ascii, mono = true, onGo = ::submit)
        }
        if (step == SignInStep.SIGN_IN || step == SignInStep.SIGN_UP || (step == SignInStep.CODE && reset)) {
            val newPassword = step != SignInStep.SIGN_IN
            FlatField(password, { password = it }, if (step == SignInStep.CODE) "New password" else "Password",
                Modifier.fillMaxWidth().semantics { contentType = if (newPassword) ContentType.NewPassword else ContentType.Password },
                masked = true, keyboardType = KeyboardType.Password, onGo = ::submit)
        }
        if (error.isNotEmpty()) Text(error, color = c.bad, style = MaterialTheme.typography.bodyMedium)
        PrimaryButton(when {
            step == SignInStep.SIGN_IN || step == SignInStep.TWO_STEP -> "Sign in"
            step == SignInStep.SIGN_UP -> "Create account"
            step == SignInStep.FORGOT -> if (home) "Ask for a code" else "Send code"
            step == SignInStep.SERVER -> "Use"
            reset -> "Save password"
            else -> "Confirm"
        }, ::submit, modifier = Modifier.fillMaxWidth(), enabled = !busy)
        // Sign in's links sit at the button's two ends, so they never read as one phrase.
        @OptIn(ExperimentalLayoutApi::class)
        FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = if (step == SignInStep.SIGN_IN) Arrangement.SpaceBetween else Arrangement.spacedBy(16.dp)) {
            fun link(text: String, onClick: () -> Unit) = @Composable {
                Text(text, color = c.accent, style = MaterialTheme.typography.bodyMedium,
                    modifier = Modifier.heightIn(min = 48.dp).wrapContentHeight(androidx.compose.ui.Alignment.CenterVertically).clickable(onClick = onClick))
            }
            when (step) {
                SignInStep.SIGN_IN -> {
                    link("Create an account") { go(SignInStep.SIGN_UP) }()
                    link("Forgot password") { go(SignInStep.FORGOT) }()
                    if (error.contains("not confirmed") && SignInRules.emailOk(email))
                        link("Send a new code") { send("resend", mapOf("email" to email.trim())) { sent(false) } }()
                }
                SignInStep.SIGN_UP, SignInStep.FORGOT -> link("I have an account") { go(SignInStep.SIGN_IN) }()
                SignInStep.TWO_STEP -> link("Back") { ticket = ""; code = ""; go(SignInStep.SIGN_IN) }()
                SignInStep.SERVER -> {
                    link("Back") { go(SignInStep.SIGN_IN) }()
                    if (custom != null) link("Use Secpar's") { useServer(null) }()
                }
                SignInStep.CODE -> {
                    if (if (home) SignInRules.handleOk(email.trim()) else SignInRules.emailOk(email)) link(if (home) "Ask for a new code" else "Send a new code") {
                        if (reset) send("forgot", mapOf("email" to email.trim())) { sent(true) } else send("resend", mapOf("email" to email.trim())) { sent(false) }
                    }()
                    link("Back") { go(SignInStep.SIGN_IN) }()
                }
            }
        }
        if (step == SignInStep.SIGN_IN) {
            val label = custom?.let { "Server: " + AccountServer.shown(it) } ?: "Other server"
            @OptIn(ExperimentalLayoutApi::class)
            FlowRow(horizontalArrangement = Arrangement.spacedBy(20.dp)) {
                Text(label, color = c.textDim, style = MaterialTheme.typography.bodySmall,
                    modifier = Modifier.heightIn(min = 48.dp).wrapContentHeight(androidx.compose.ui.Alignment.CenterVertically).clickable {
                        server = custom?.let { HomeServer.nameOf(it) ?: it.removePrefix("https://") }.orEmpty(); go(SignInStep.SERVER)
                    })
                // Streaming on the same network needs no account.
                if (nearby != null) Text("Computers nearby", color = c.textDim, style = MaterialTheme.typography.bodySmall,
                    modifier = Modifier.heightIn(min = 48.dp).wrapContentHeight(androidx.compose.ui.Alignment.CenterVertically).clickable { nearby() })
            }
        }
    }
}
