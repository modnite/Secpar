package com.pcremote.account

import org.junit.After
import org.junit.Assert.*
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Test

class HomeServerTest {
    private val keep = HomeServer.meeting
    @Before fun fresh() { HomeServer.reset(); HomeServer.persist = {} }
    @After fun back() { HomeServer.meeting = keep; HomeServer.reset(); AccountServer.restore(null) }

    @Test fun oneWordIsAServerInsideAnApp() {
        assertEquals("https://riverside.home.secpar.win", AccountServer.normalize(" Riverside "))
        assertEquals("riverside", HomeServer.nameOf("https://riverside.home.secpar.win"))
        assertEquals("riverside", AccountServer.shown("https://riverside.home.secpar.win"))
        assertEquals("https://nas.lan", AccountServer.normalize("nas.lan"))
        assertEquals("https://secpar.example.com", AccountServer.normalize("secpar.example.com"))
        for (bad in listOf("ab", "-abc", "abc-", "a--b", "secpar", "a_b", "x".repeat(31))) assertFalse(bad, HomeServer.nameOk(bad))
        for (not in listOf("https://a.b.home.secpar.win", "http://riverside.home.secpar.win", "https://accounts.secpar.win")) assertNull(HomeServer.nameOf(not))
    }

    @Test fun requestsGoToAPortOnThisPhone() {
        AccountServer.restore("https://riverside.home.secpar.win")
        assertTrue(AccountServer.home)
        assertTrue(AccountServer.base.startsWith("http://127.0.0.1:"))
        assertEquals(AccountServer.base, AccountServer.base)
        assertTrue(transportAllows(AccountServer.base + "/v1/me"))
        assertFalse(transportAllows("https://riverside.home.secpar.win/v1/me"))
        assertTrue(AccountServer.eventsUrl().startsWith("ws://127.0.0.1:"))
        AccountServer.restore(null)
        assertEquals("https://accounts.secpar.win", AccountServer.base)
    }

    @Test fun whatIsKnownSurvivesARestart() {
        var saved = ""
        HomeServer.persist = { saved = it }
        HomeServer.know("riverside", HomeServer.Known("ab", listOf("1.2.3.4:5", "[::1]:6")))
        HomeServer.reset()
        HomeServer.restore(saved)
        assertEquals(HomeServer.Known("ab", listOf("1.2.3.4:5", "[::1]:6")), HomeServer.known("riverside"))
        HomeServer.forget("https://riverside.home.secpar.win")
        assertEquals("{}", saved)
        HomeServer.restore("not json"); HomeServer.restore(null)
    }

    @Test fun peopleThereHaveAUsernameAndNoEmail() {
        fun p(step: SignInStep, email: String, handle: String = "sam") = SignInRules.problem(step, false, email, "long enough", handle, "123456", home = true)
        assertNull(p(SignInStep.SIGN_UP, ""))
        assertNull(p(SignInStep.FORGOT, "sam"))
        assertEquals("Enter your username.", p(SignInStep.FORGOT, "sam@example.com"))
        assertEquals("Enter your username.", p(SignInStep.SIGN_IN, ""))
    }

    /** Against the real server: `a_server_to_try` in crates/secpar-host-core/src/home/tests.rs. */
    @Test fun theRealServer() = kotlinx.coroutines.runBlocking<Unit> {
        val point = System.getenv("SECPAR_HOME_MEETING")
        assumeTrue(point != null)
        HomeServer.meeting = point!!
        val origin = HomeServer.origin("riverside")
        assertTrue(serverAnswers(HomeServer.base(origin)))
        AccountServer.restore(origin)
        val name = "phone_" + System.nanoTime() % 1_000_000
        val api = AccountApi()
        api.appAuth("register", mapOf("handle" to name, "password" to "correct horse battery"))
        val session = api.passwordSignIn(name, "correct horse battery", "Phone")
        assertNotNull(session)
        // It said where it is, so now it is found without the meeting point.
        val until = System.currentTimeMillis() + 10_000
        while (HomeServer.known("riverside")!!.ways.isEmpty() && System.currentTimeMillis() < until) Thread.sleep(50)
        HomeServer.meeting = "ws://127.0.0.1:9"
        HomeServer.dial("riverside").also { assertTrue(it.direct) }.socket.close()
        assertTrue(serverAnswers(HomeServer.base(origin)))
        // And another server under this name is refused.
        HomeServer.know("riverside", HomeServer.known("riverside")!!.copy(certificate = "00".repeat(32)))
        assertThrows(java.io.IOException::class.java) { HomeServer.dial("riverside") }
    }
}
