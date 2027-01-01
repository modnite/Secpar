package com.pcremote.screens

import android.app.Application
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import com.github.takahirom.roborazzi.captureScreenRoboImage
import com.pcremote.account.*
import com.pcremote.ui.theme.MidnightTheme
import org.junit.After
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** Signing in to an account server inside somebody's app, by its name. SECPAR_SCREENS=1 also saves pictures. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [36], application = Application::class)
class HomeSignInTest {
    @get:Rule val rule = createComposeRule()
    private val sent = mutableListOf<Pair<String, Map<String, String>>>()
    private val signedIn = mutableListOf<String>()
    @After fun back() { AccountServer.restore(null) }

    private fun shot(name: String) { rule.waitForIdle(); if (System.getenv("SECPAR_SCREENS") != null) { System.setProperty("roborazzi.test.record", "true"); captureScreenRoboImage("build/screens/home-sign-in-$name.png") } }

    private fun walk(size: String) {
        val acts = AccountActions(
            signIn = { who, _, done -> signedIn += who; done(null) },
            auth = { route, body, done -> sent += route to body; done(null) },
            setServer = { to, done -> if (to?.contains("nobody") == true) done("No answer from that server.") else { AccountServer.restore(to); done(null) } },
        )
        rule.setContent { MidnightTheme(dark = true) { androidx.compose.material3.Surface(Modifier.fillMaxSize()) { SignInForm(acts, false, Modifier.padding(24.dp), nearby = {}) } } }
        rule.onNodeWithText("Other server").performClick()
        rule.onNode(hasSetTextAction()).performTextInput("no body")
        rule.onNodeWithText("Use").performClick()
        rule.onNodeWithText("Not a server address.").assertExists()
        rule.onNode(hasSetTextAction()).performTextReplacement("nobody")
        rule.onNodeWithText("Use").performClick()
        shot("$size-server-missing")
        rule.onNode(hasSetTextAction()).performTextReplacement("riverside")
        rule.onNodeWithText("Use").performClick()
        rule.onNodeWithText("Server: riverside").assertExists()
        rule.onNodeWithText("Username or email").assertDoesNotExist()
        shot("$size-sign-in")
        rule.onNodeWithText("Create an account").performClick()
        rule.onNodeWithText("Email").assertDoesNotExist()
        shot("$size-create")
        rule.onAllNodes(hasSetTextAction()).run { get(0).performTextInput("sam"); get(1).performTextInput("correct horse") }
        rule.onAllNodes(hasText("Create account") and hasClickAction()).onFirst().performClick()
        rule.waitForIdle()
        assertEquals(listOf("register" to mapOf("password" to "correct horse", "handle" to "sam")), sent)
        assertEquals(listOf("sam"), signedIn)
        rule.onNodeWithText("I have an account").performClick()
        rule.onNodeWithText("Forgot password").performClick()
        shot("$size-forgot")
        rule.onNodeWithText("Ask for a code").performClick()
        assertEquals("forgot" to mapOf("email" to "sam"), sent.last())
        rule.onNodeWithText("The server's owner has your code").assertExists()
        shot("$size-code")
    }
    @Test @Config(qualifiers = "w393dp-h852dp-port-xhdpi") fun phone() = walk("phone")
    @Test @Config(qualifiers = "w320dp-h568dp-port-xhdpi") fun small() = walk("small")
    @Test @Config(qualifiers = "w852dp-h393dp-land-xhdpi") fun landscape() = walk("landscape")
}
