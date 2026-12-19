package com.pcremote.account

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

class AccountServerTest {
    @Test fun acceptsSecparAndSelfHostedServers() {
        for (good in listOf("https://accounts.secpar.win", "https://secpar.example.com:8443", "http://192.168.1.20:8787", "http://localhost:8787", "http://nas.local", "http://100.101.1.2", "http://10.0.0.5"))
            assertTrue(good, AccountServer.validOrigin(good))
    }

    @Test fun refusesPlainHttpOnTheInternetAndAnythingWithAPath() {
        for (bad in listOf("http://secpar.example.com", "http://8.8.8.8", "https://", "https://a.b/path", "https://a.b/", "https://user@a.b", "ftp://a.b", "https://a.b?x", "https://a.b:0", "https://a.b:99999", "accounts.secpar.win"))
            assertFalse(bad, AccountServer.validOrigin(bad))
    }

    @Test fun typedAddressesBecomeOrigins() {
        assertNull(AccountServer.normalize("  "))
        assertNull(AccountServer.normalize("accounts.secpar.win"))
        assertEquals("https://secpar.example.com", AccountServer.normalize("Secpar.Example.com/"))
        assertEquals("http://192.168.1.20:8787", AccountServer.normalize("http://192.168.1.20:8787"))
        assertThrows(IllegalArgumentException::class.java) { AccountServer.normalize("http://example.com") }
    }

    @Test fun theSessionGoesOnlyToTheServerInUse() {
        try {
            AccountServer.restore("https://secpar.example.com")
            assertTrue(transportAllows("https://secpar.example.com/v1/me"))
            assertFalse(transportAllows("https://accounts.secpar.win/v1/me"))
            assertEquals("wss://secpar.example.com/v1/events", AccountServer.eventsUrl())
            AccountServer.restore("http://192.168.1.20:8787")
            assertTrue(transportAllows("http://192.168.1.20:8787/v1/me"))
            assertFalse(transportAllows("https://192.168.1.20:8787/v1/me"))
            assertEquals("ws://192.168.1.20:8787/v1/events", AccountServer.eventsUrl())
        } finally {
            AccountServer.restore(null)
        }
        assertTrue(transportAllows("https://accounts.secpar.win/v1/me"))
    }
}
