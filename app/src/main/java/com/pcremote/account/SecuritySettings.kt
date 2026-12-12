package com.pcremote.account

import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.PersistableBundle
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import com.pcremote.ui.components.*
import com.pcremote.ui.theme.LocalMidnight

/** What the Security group can ask of the account. Each callback gets the answer, or the words to show. */
class SecurityActions(
    val status: ((Result<SecurityStatus>) -> Unit) -> Unit = { },
    val setup: ((Result<TwoStepSetup>) -> Unit) -> Unit = { },
    val enable: (String, (Result<List<String>>) -> Unit) -> Unit = { _, _ -> },
    val disable: (String, (Result<Unit>) -> Unit) -> Unit = { _, _ -> },
    val newCodes: (String, (Result<List<String>>) -> Unit) -> Unit = { _, _ -> },
    val signOutEverywhere: ((String?) -> Unit) -> Unit = { },
) {
    companion object {
        fun of(account: AccountController) = SecurityActions(
            status = { done -> account.security({ it.security() }, done) },
            setup = { done -> account.security({ it.twoStepSetup() }, done) },
            enable = { code, done -> account.security({ it.twoStepEnable(code) }, done) },
            disable = { code, done -> account.security({ it.twoStepDisable(code) }, done) },
            newCodes = { code, done -> account.security({ it.newBackupCodes(code) }, done) },
            signOutEverywhere = account::signOutEverywhere,
        )
    }
}

/** The steps the Security group can be in. Only one is open at a time. */
sealed interface SecurityFlow {
    data object Idle : SecurityFlow
    class Setup(val setup: TwoStepSetup) : SecurityFlow
    class Codes(val codes: List<String>) : SecurityFlow
    data object TurnOff : SecurityFlow
    data object NewCodes : SecurityFlow
    data object SignOutEverywhere : SecurityFlow
}

object SecurityRules {
    /** The code as the service takes it, or null with [problem] saying why. Turning on takes only an authenticator code. */
    fun code(raw: String, authenticatorOnly: Boolean): String? {
        val plain = raw.filterNot { it.isWhitespace() }.lowercase()
        val digits = plain.length == 6 && plain.all { it in '0'..'9' }
        val bare = plain.replace("-", "")
        val backup = !authenticatorOnly && bare.length == 10 && bare.all { it.isLetterOrDigit() && it.code < 128 }
        return plain.takeIf { digits || backup }
    }
    fun problem(authenticatorOnly: Boolean) = if (authenticatorOnly) "Enter the six digit code from your authenticator app."
        else "Enter a six digit code from your authenticator app, or a backup code."
    /** The key in groups of four, easier to type into an authenticator app. */
    fun grouped(secret: String) = secret.chunked(4).joinToString(" ")
}

/**
 * Two-step sign-in and Sign out everywhere, in Settings > General while signed in. Same steps and words
 * as the desktop's Security group. On a phone the authenticator app is usually on the same phone, so
 * instead of a QR code there is a button that hands the key to it, and the key to type by hand.
 */
@Composable
fun ColumnScope.SecurityGroup(acts: SecurityActions) {
    val c = LocalMidnight.current
    val ctx = LocalContext.current
    var status by remember { mutableStateOf<SecurityStatus?>(null) }
    var flow by remember { mutableStateOf<SecurityFlow>(SecurityFlow.Idle) }
    var code by remember { mutableStateOf("") }
    var error by remember { mutableStateOf("") }
    var busy by remember { mutableStateOf(false) }
    LaunchedEffect(Unit) { acts.status { r -> r.onSuccess { status = it }.onFailure { error = it.message.orEmpty() } } }
    fun <T> call(start: ((Result<T>) -> Unit) -> Unit, then: (T) -> Unit) {
        busy = true; error = ""
        start { r -> busy = false; r.onSuccess(then).onFailure { error = it.message.orEmpty() } }
    }
    fun open(next: SecurityFlow) { flow = next; code = ""; error = "" }
    fun muted(text: String) = @Composable {
        Text(text, color = c.textDim, style = MaterialTheme.typography.bodySmall, modifier = Modifier.padding(end = 8.dp, bottom = 6.dp))
    }
    fun codeField(hint: String, keyboard: KeyboardType) = @Composable {
        FlatField(code, { code = it; error = "" }, hint, Modifier.fillMaxWidth().padding(end = 8.dp), mono = true, keyboardType = keyboard)
    }

    val on = status?.twoStep == true
    SettingRow("Two-step sign-in") {
        when {
            status == null -> Text("Checking…", color = c.textDim, style = MaterialTheme.typography.bodyMedium)
            // While a step below is open, its own buttons act; the row only says where things are.
            flow != SecurityFlow.Idle -> Text(if (on) "On" else "Off", color = if (on) c.ok else c.textDim, style = MaterialTheme.typography.bodyMedium)
            on -> {
                Text("On", color = c.ok, style = MaterialTheme.typography.bodyMedium, modifier = Modifier.padding(end = 10.dp))
                GhostButton("Turn off", { open(SecurityFlow.TurnOff) }, compact = true, enabled = !busy)
            }
            else -> PrimaryButton("Turn on", { call(acts.setup) { open(SecurityFlow.Setup(it)) } }, compact = true, enabled = !busy)
        }
    }
    when (val f = flow) {
        SecurityFlow.Idle -> if (on) SettingRow("Backup codes: ${status?.backupCodes ?: 0} left") {
            GhostButton("New codes", { open(SecurityFlow.NewCodes) }, compact = true, enabled = !busy)
        } else if (status != null) muted("Asks for a code from an authenticator app after your password, so a stolen password alone can't reach your computers.")()
        is SecurityFlow.Setup -> {
            muted("Add Secpar to an authenticator app, such as Google Authenticator, Microsoft Authenticator or 1Password. Or type the key into it.")()
            SelectionContainer { Text(SecurityRules.grouped(f.setup.secret), color = c.text, fontFamily = FontFamily.Monospace,
                style = MaterialTheme.typography.bodyMedium, modifier = Modifier.padding(bottom = 6.dp)) }
            GhostButton("Open authenticator app", {
                runCatching { ctx.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(f.setup.uri)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) }
                    .onFailure { error = "No authenticator app is installed. Type the key into one instead." }
            }, compact = true)
            Spacer(Modifier.height(8.dp))
            codeField("Six digit code", KeyboardType.NumberPassword)()
            Spacer(Modifier.height(8.dp))
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                PrimaryButton("Turn on", {
                    val ok = SecurityRules.code(code, authenticatorOnly = true)
                    if (ok == null) error = SecurityRules.problem(true)
                    else call<List<String>>({ acts.enable(ok, it) }) { codes ->
                        status = SecurityStatus(true, codes.size); open(SecurityFlow.Codes(codes))
                    }
                }, compact = true, enabled = !busy)
                GhostButton("Cancel", { open(SecurityFlow.Idle) }, compact = true, enabled = !busy)
            }
        }
        is SecurityFlow.Codes -> {
            muted("Save these backup codes somewhere safe. Each one signs you in once without your phone. Without them and your authenticator app, the account can't be recovered.")()
            SelectionContainer { Column(Modifier.padding(bottom = 8.dp)) {
                f.codes.chunked(2).forEach { pair ->
                    Row { pair.forEach { Text(it, color = c.text, fontFamily = FontFamily.Monospace, style = MaterialTheme.typography.bodyMedium,
                        modifier = Modifier.width(130.dp).padding(vertical = 2.dp)) } }
                }
            } }
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                GhostButton("Copy codes", { copySecret(ctx, f.codes.joinToString("\n")) }, compact = true)
                PrimaryButton("Done", { open(SecurityFlow.Idle) }, compact = true)
            }
        }
        SecurityFlow.TurnOff, SecurityFlow.NewCodes -> {
            val off = f == SecurityFlow.TurnOff
            muted("Enter a code from your authenticator app, or a backup code.")()
            codeField("Code", KeyboardType.Ascii)()
            Spacer(Modifier.height(8.dp))
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                val submit: () -> Unit = {
                    val ok = SecurityRules.code(code, authenticatorOnly = false)
                    when {
                        ok == null -> error = SecurityRules.problem(false)
                        off -> call<Unit>({ acts.disable(ok, it) }) { status = SecurityStatus(false, 0); open(SecurityFlow.Idle) }
                        else -> call<List<String>>({ acts.newCodes(ok, it) }) { codes ->
                            status = SecurityStatus(true, codes.size); open(SecurityFlow.Codes(codes))
                        }
                    }
                }
                if (off) GhostButton("Turn off", submit, tint = c.bad, compact = true, enabled = !busy)
                else PrimaryButton("Make new codes", submit, compact = true, enabled = !busy)
                GhostButton("Cancel", { open(SecurityFlow.Idle) }, compact = true, enabled = !busy)
            }
        }
        SecurityFlow.SignOutEverywhere -> Unit
    }
    if (error.isNotEmpty()) Text(error, color = c.bad, style = MaterialTheme.typography.bodySmall, modifier = Modifier.padding(top = 4.dp, end = 8.dp))
    Spacer(Modifier.height(6.dp))
    if (flow == SecurityFlow.SignOutEverywhere) {
        muted("Every device signs out, this one too, and your computers forget the devices that were paired through your account. Your own devices pair again when you sign back in.")()
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.padding(bottom = 6.dp)) {
            GhostButton("Sign out everywhere", {
                busy = true; error = ""
                acts.signOutEverywhere { note -> busy = false; if (note != null) error = note }
            }, tint = c.bad, compact = true, enabled = !busy)
            GhostButton("Cancel", { open(SecurityFlow.Idle) }, compact = true, enabled = !busy)
        }
    } else SettingRow("Sign out of every device") {
        GhostButton("Sign out everywhere", { open(SecurityFlow.SignOutEverywhere) }, compact = true, enabled = !busy && flow == SecurityFlow.Idle)
    }
}

/** Copies backup codes, marked sensitive so the keyboard's clipboard preview hides them. */
private fun copySecret(ctx: Context, text: String) {
    val cm = ctx.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
    val clip = ClipData.newPlainText("Secpar backup codes", text)
    clip.description.extras = PersistableBundle().apply {
        putBoolean(if (Build.VERSION.SDK_INT >= 33) ClipDescription.EXTRA_IS_SENSITIVE else "android.content.extra.IS_SENSITIVE", true)
    }
    cm.setPrimaryClip(clip)
}
