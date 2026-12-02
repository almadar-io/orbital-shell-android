package generated.patterns.core

import kotlin.io.encoding.Base64
import kotlin.io.encoding.ExperimentalEncodingApi
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

private class FakeTransport : AuthTransport {
    val replies = ArrayDeque<AuthReply>()
    val requests = mutableListOf<Triple<String, String, String?>>()
    override suspend fun send(method: String, url: String, body: String?): AuthReply {
        requests += Triple(method, url, body)
        return replies.removeFirst()
    }
}

private class MemoryStore : AuthSessionStore {
    var data: String? = null
    override fun read(): String? = data
    override fun write(json: String) { data = json }
    override fun delete() { data = null }
}

@OptIn(ExperimentalEncodingApi::class)
private fun jwt(claims: String): String =
    "e30." + Base64.UrlSafe.encode(claims.encodeToByteArray()).trimEnd('=') + ".sig"

private fun signInReply(token: String, expiresIn: Int = 3600) =
    AuthReply(200, """{"idToken":"$token","refreshToken":"r1","expiresIn":"$expiresIn"}""")

class OrbitalAuthTest {
    private val emulator = OrbitalAuthConfig("k", "demo-app", "127.0.0.1:9099")
    private val production = OrbitalAuthConfig("k", "app", null)
    private val epochMs = 1_000_000_000L
    private val neverSleep: suspend (Long) -> Unit = { awaitCancellation() }

    private fun auth(
        config: OrbitalAuthConfig?,
        transport: FakeTransport,
        store: MemoryStore = MemoryStore(),
        nowMs: () -> Long = { epochMs },
        sleepMs: suspend (Long) -> Unit = neverSleep,
    ) = OrbitalAuth(config, transport, store, CoroutineScope(Dispatchers.Unconfined), nowMs, sleepMs)

    @Test
    fun email_sign_in_posts_to_the_emulator_and_stores_the_session() = runBlocking {
        val transport = FakeTransport().apply { replies += signInReply(jwt("""{"sub":"u1"}""")) }
        val store = MemoryStore()
        val sut = auth(emulator, transport, store)
        val seen = mutableListOf<OrbitalAuthSession?>()
        sut.onChange = { seen += it }

        sut.signInWithPassword("a@b.c", "pw")

        assertEquals("http://127.0.0.1:9099/identitytoolkit.googleapis.com/v1/accounts:signInWithPassword?key=k", transport.requests.first().second)
        assertEquals("u1", sut.session.value?.uid)
        assertEquals(epochMs + 3_600_000, sut.session.value?.expiresAtMs)
        assertNotNull(store.data)
        assertEquals(1, seen.size)
    }

    @Test
    fun production_sign_in_uses_the_google_hosts_and_a_failure_stores_nothing() = runBlocking {
        val transport = FakeTransport().apply { replies += AuthReply(400, """{"error":{"code":400,"message":"INVALID_PASSWORD"}}""") }
        val store = MemoryStore()
        val sut = auth(production, transport, store)
        var changes = 0
        sut.onChange = { changes++ }

        val failure = runCatching { sut.signInWithPassword("a@b.c", "bad") }.exceptionOrNull()

        assertTrue(failure is OrbitalAuthException.Provider)
        assertEquals("INVALID_PASSWORD", failure?.message)
        assertTrue(transport.requests.first().second.startsWith("https://identitytoolkit.googleapis.com/"))
        assertNull(sut.session.value)
        assertNull(store.data)
        assertEquals(0, changes)
    }

    @Test
    fun unconfigured_build_refuses_without_a_request() = runBlocking {
        val transport = FakeTransport()
        val sut = auth(null, transport)
        assertFalse(sut.isConfigured)
        val failure = runCatching { sut.signInWithPassword("a@b.c", "pw") }.exceptionOrNull()
        assertEquals(OrbitalAuthException.NotConfigured, failure)
        assertTrue(transport.requests.isEmpty())
    }

    @Test
    fun custom_token_sign_in_adopts_the_session() = runBlocking {
        val transport = FakeTransport().apply { replies += signInReply(jwt("""{"sub":"p-1","role":"admin"}""")) }
        val sut = auth(emulator, transport)

        sut.signInWithCustomToken("ct")

        assertTrue(transport.requests[0].second.contains("accounts:signInWithCustomToken"))
        assertEquals("p-1", sut.session.value?.uid)
    }

    @Test
    fun refresh_runs_only_when_the_token_is_near_expiry() = runBlocking {
        val transport = FakeTransport().apply {
            replies += signInReply(jwt("""{"sub":"u1"}"""), expiresIn = 30)
            replies += AuthReply(200, """{"id_token":"${jwt("""{"sub":"u1"}""")}","refresh_token":"r2","expires_in":"3600"}""")
        }
        val sut = auth(emulator, transport)
        sut.signInWithPassword("a@b.c", "pw")

        sut.refreshIfNeeded()

        assertTrue(transport.requests[1].second.contains("securetoken.googleapis.com/v1/token?key=k"))
        assertEquals("r2", sut.session.value?.refreshToken)
        assertEquals(epochMs + 3_600_000, sut.session.value?.expiresAtMs)

        sut.refreshIfNeeded()
        assertEquals("a fresh token must not be refreshed again", 2, transport.requests.size)
    }

    @Test
    fun a_session_schedules_its_refresh_a_minute_before_expiry_and_the_refresh_adopts_the_new_token() = runBlocking {
        val transport = FakeTransport().apply {
            replies += signInReply(jwt("""{"sub":"u1"}"""), expiresIn = 3600)
            replies += AuthReply(200, """{"id_token":"${jwt("""{"sub":"u1"}""")}","refresh_token":"r2","expires_in":"3600"}""")
        }
        var clock = epochMs
        val waits = mutableListOf<Long>()
        val refreshed = CompletableDeferred<Unit>()
        val sut = auth(emulator, transport, nowMs = { clock }, sleepMs = { ms ->
            waits += ms
            if (waits.size > 1) awaitCancellation()
            clock += ms
        })
        sut.onChange = { if (it?.refreshToken == "r2") refreshed.complete(Unit) }

        sut.signInWithPassword("a@b.c", "pw")
        withTimeout(2000) { refreshed.await() }

        assertEquals(3_540_000L, waits.first())
        assertEquals("r2", sut.session.value?.refreshToken)
    }

    @Test
    fun sign_out_clears_the_stored_session_and_reports_null() = runBlocking {
        val transport = FakeTransport().apply { replies += signInReply(jwt("""{"sub":"u1"}""")) }
        val store = MemoryStore()
        val sut = auth(emulator, transport, store)
        sut.signInWithPassword("a@b.c", "pw")
        var reported: OrbitalAuthSession? = OrbitalAuthSession("x", "x", 0, "x")
        sut.onChange = { reported = it }

        sut.signOut()

        assertNull(sut.session.value)
        assertNull(store.data)
        assertNull(reported)
    }

    @Test
    fun stored_session_is_adopted_the_stored_session_and_an_empty_store_restores_nothing() = runBlocking {
        val transport = FakeTransport().apply { replies += signInReply(jwt("""{"sub":"u1"}""")) }
        val store = MemoryStore()
        auth(emulator, transport, store).signInWithPassword("a@b.c", "pw")

        val restored = auth(emulator, FakeTransport(), store).also { it.loadStoredSession() }
        assertEquals("u1", restored.session.value?.uid)

        val empty = auth(emulator, FakeTransport()).also { it.loadStoredSession() }
        assertNull(empty.session.value)
    }

    @Test
    fun config_needs_key_and_project_and_the_debug_override_wins() {
        assertEquals("env:9099", OrbitalAuthConfig.declared("k", "p", "manifest:9099", "env:9099")?.emulatorHost)
        assertEquals("manifest:9099", OrbitalAuthConfig.declared("k", "p", "manifest:9099", null)?.emulatorHost)
        assertNull(OrbitalAuthConfig.declared("", "p", null, null))
        assertNull(OrbitalAuthConfig.declared("k", null, null, null))
        assertNull(OrbitalAuthConfig.declared("k", "p", null, null)?.emulatorHost)
    }

    private val issuer = OrbitalIssuerConfig("https://auth.example.io/", "kflow", "gid.apps.googleusercontent.com")

    private fun issuerReply(token: String, refresh: String = "r1", expiresIn: Int = 3600) =
        AuthReply(200, """{"idToken":"$token","refreshToken":"$refresh","expiresIn":$expiresIn,"user":{"uid":"u1"}}""")

    private fun issuerAuth(transport: FakeTransport, store: MemoryStore = MemoryStore(), nowMs: () -> Long = { epochMs }) =
        OrbitalAuth(null, transport, store, CoroutineScope(Dispatchers.Unconfined), nowMs, neverSleep, issuer)

    @Test
    fun a_200_declaration_selects_the_issuer_and_a_404_selects_firebase() = runBlocking {
        val ok = FakeTransport().apply { replies += AuthReply(200, """{"issuer":"https://auth.example.io","app":"kflow","googleClientId":"g"}""") }
        val declared = OrbitalAuthDeclaration.read("https://kflow.example.io/", ok)
        assertEquals(OrbitalAuthDeclaration.Issuer(OrbitalIssuerConfig("https://auth.example.io", "kflow", "g")), declared)
        assertEquals("https://kflow.example.io/__/auth.json", ok.requests.first().second)

        val missing = FakeTransport().apply { replies += AuthReply(404, "") }
        assertEquals(OrbitalAuthDeclaration.Firebase, OrbitalAuthDeclaration.read("https://kflow.example.io", missing))
    }

    @Test
    fun control_any_other_answer_or_a_malformed_declaration_is_an_error_not_a_fallback() = runBlocking {
        val server = FakeTransport().apply { replies += AuthReply(500, "") }
        assertTrue(runCatching { OrbitalAuthDeclaration.read("https://a.io", server) }.exceptionOrNull() is OrbitalAuthException.Provider)
        val malformed = FakeTransport().apply { replies += AuthReply(200, """{"issuer":"https://auth.example.io"}""") }
        assertTrue(runCatching { OrbitalAuthDeclaration.read("https://a.io", malformed) }.exceptionOrNull() is OrbitalAuthException.Malformed)
    }

    private val declaration = AuthReply(200, """{"issuer":"https://auth.example.io","app":"kflow","googleClientId":"g"}""")

    private fun declaredAuth(config: OrbitalAuthConfig?, transport: FakeTransport, appOrigin: String?) =
        OrbitalAuth(config, transport, MemoryStore(), CoroutineScope(Dispatchers.Unconfined), { epochMs }, neverSleep, appOrigin = appOrigin)

    @Test
    fun a_declared_app_origin_whose_auth_json_answers_200_signs_in_on_the_issuer() = runBlocking {
        val transport = FakeTransport().apply { replies += declaration; replies += issuerReply(jwt("""{"sub":"u1"}""")) }
        val sut = declaredAuth(production, transport, "https://kflow.example.io/")
        sut.signInWithPassword("a@b.c", "pw")
        assertEquals(listOf("GET https://kflow.example.io/__/auth.json", "POST https://auth.example.io/v1/password/sign-in"), transport.requests.map { "${it.first} ${it.second}" })
        assertEquals(OrbitalIssuerConfig("https://auth.example.io", "kflow", "g"), sut.issuerConfig.value)
    }

    @Test
    fun control_a_declared_app_origin_whose_auth_json_answers_404_signs_in_on_firebase() = runBlocking {
        val transport = FakeTransport().apply { replies += AuthReply(404, ""); replies += signInReply(jwt("""{"sub":"u1"}""")) }
        val sut = declaredAuth(production, transport, "https://kflow.example.io")
        sut.signInWithPassword("a@b.c", "pw")
        assertTrue(transport.requests[1].second.startsWith("https://identitytoolkit.googleapis.com/v1/accounts:signInWithPassword"))
        assertNull(sut.issuerConfig.value)
    }

    @Test
    fun control_no_declared_app_origin_reads_no_declaration() = runBlocking {
        val transport = FakeTransport().apply { replies += signInReply(jwt("""{"sub":"u1"}""")) }
        declaredAuth(production, transport, null).signInWithPassword("a@b.c", "pw")
        assertEquals(1, transport.requests.size)
        assertTrue(transport.requests[0].second.startsWith("https://identitytoolkit.googleapis.com/"))
    }

    @Test
    fun a_declaration_that_cannot_be_read_refuses_sign_in_and_never_falls_back_to_firebase() = runBlocking {
        val transport = FakeTransport().apply { replies += AuthReply(500, "") }
        val sut = declaredAuth(production, transport, "https://kflow.example.io")
        val failure = runCatching { sut.signInWithPassword("a@b.c", "pw") }.exceptionOrNull() as OrbitalAuthException.Provider
        assertEquals("auth/internal-error", failure.code)
        assertEquals(1, transport.requests.size)
    }

    @Test
    fun a_build_with_no_firebase_config_is_configured_by_its_declared_issuer() = runBlocking {
        val issuerOnly = declaredAuth(null, FakeTransport().apply { replies += declaration }, "https://kflow.example.io")
        assertTrue(issuerOnly.isConfigured)
        val firebaseDeclared = declaredAuth(null, FakeTransport().apply { replies += AuthReply(404, "") }, "https://kflow.example.io")
        assertFalse("control: a 404 with no Firebase config leaves sign-in unconfigured", firebaseDeclared.isConfigured)
    }

    @Test
    fun a_google_id_token_is_posted_to_the_issuer_and_the_session_is_adopted() = runBlocking {
        val transport = FakeTransport().apply { replies += issuerReply(jwt("""{"sub":"u1"}""")) }
        val store = MemoryStore()
        val sut = issuerAuth(transport, store)
        assertTrue(sut.isConfigured)

        sut.signInWithGoogle("google-id-token")

        assertEquals("https://auth.example.io/v1/google", transport.requests.first().second)
        assertEquals("""{"app":"kflow","idToken":"google-id-token"}""", transport.requests.first().third)
        assertEquals("u1", sut.session.value?.uid)
        assertNotNull(store.data)
    }

    @Test
    fun password_and_link_sign_in_reach_their_issuer_endpoints() = runBlocking {
        val transport = FakeTransport().apply { repeat(5) { replies += issuerReply(jwt("""{"sub":"u1"}""")) }; replies.add(1, AuthReply(200, """{"sent":true}""")) }
        val sut = issuerAuth(transport)
        sut.signInWithPassword("a@b.c", "pw")
        sut.sendSignInLink("a@b.c", "https://kflow.example.io/")
        sut.signInWithEmailLink("a@b.c", "code1")
        sut.signUpWithPassword("a@b.c", "pw", "A")
        sut.completePasswordSet("a@b.c", "code2", "pw2")
        assertEquals(
            listOf("/v1/password/sign-in", "/v1/link/send", "/v1/link/complete", "/v1/password/sign-up", "/v1/password/set"),
            transport.requests.map { it.second.removePrefix("https://auth.example.io") },
        )
    }

    @Test
    fun control_issuer_failures_carry_firebase_shaped_codes_and_store_nothing() = runBlocking {
        val transport = FakeTransport().apply {
            replies += AuthReply(401, """{"error":"wrong-credentials"}""")
            replies += AuthReply(403, """{"error":"password-reset-required"}""")
            replies += AuthReply(409, """{"error":"email-taken"}""")
            replies += AuthReply(400, """{"error":"nope"}""")
        }
        val store = MemoryStore()
        val sut = issuerAuth(transport, store)
        suspend fun code(block: suspend () -> Unit) = (runCatching { block() }.exceptionOrNull() as OrbitalAuthException.Provider).code
        assertEquals("auth/invalid-credential", code { sut.signInWithPassword("a@b.c", "x") })
        assertEquals("auth/password-reset-required", code { sut.signInWithPassword("a@b.c", "x") })
        assertEquals("auth/email-already-in-use", code { sut.signUpWithPassword("a@b.c", "x") })
        assertEquals("auth/invalid-action-code", code { sut.signInWithEmailLink("a@b.c", "bad") })
        assertNull(store.data)
    }

    @Test
    fun the_issuer_refresh_rotates_the_pair_and_a_401_signs_the_user_out() = runBlocking {
        val transport = FakeTransport().apply {
            replies += issuerReply(jwt("""{"sub":"u1"}"""), expiresIn = 30)
            replies += issuerReply(jwt("""{"sub":"u1"}"""), refresh = "r2")
        }
        val store = MemoryStore()
        val sut = issuerAuth(transport, store)
        sut.signInWithPassword("a@b.c", "pw")
        sut.refreshIfNeeded()
        assertEquals("https://auth.example.io/v1/refresh", transport.requests[1].second)
        assertEquals("""{"app":"kflow","refreshToken":"r1"}""", transport.requests[1].third)
        assertEquals("r2", sut.session.value?.refreshToken)

        var clock = epochMs
        val expiring = FakeTransport().apply {
            replies += issuerReply(jwt("""{"sub":"u1"}"""), expiresIn = 30)
            replies += AuthReply(401, """{"error":"invalid-refresh-token"}""")
        }
        val out = issuerAuth(expiring, store, nowMs = { clock })
        out.signInWithPassword("a@b.c", "pw")
        val failure = runCatching { out.refreshIfNeeded() }.exceptionOrNull()
        assertEquals("auth/invalid-refresh-token", (failure as OrbitalAuthException.Provider).code)
        assertNull(out.session.value)
        assertNull(store.data)
    }

    @Test
    fun the_issuer_does_not_offer_custom_tokens() = runBlocking {
        val transport = FakeTransport()
        val failure = runCatching { issuerAuth(transport).signInWithCustomToken("ct") }.exceptionOrNull() as OrbitalAuthException.Provider
        assertEquals("auth/operation-not-allowed", failure.code)
        assertTrue(transport.requests.isEmpty())
    }

    private fun session(uid: String, token: String = jwt("""{"sub":"$uid","role":"admin"}""")) =
        OrbitalAuthSession(token, "r", 2_000_000_000L, uid)

    @Test
    fun a_session_attaches_its_token_and_sign_out_clears_it() {
        val tokens = mutableListOf<String?>()
        val binding = OrbitalSessionBinding({ tokens += it })
        val signedIn = session("u1")

        assertTrue(binding.apply(signedIn))
        assertEquals(listOf<String?>(signedIn.idToken), tokens)

        assertTrue(binding.apply(null))
        assertNull(tokens.last())
    }

    @Test
    fun a_refresh_of_the_same_identity_is_not_an_identity_change() {
        val binding = OrbitalSessionBinding({})
        assertTrue(binding.apply(session("u1")))
        assertFalse(binding.apply(session("u1", jwt("""{"sub":"u1","iat":2}"""))))
        assertTrue(binding.apply(session("u2")))
    }

    @Test
    fun signing_out_when_nobody_is_signed_in_changes_nothing() {
        assertFalse(OrbitalSessionBinding({}).apply(null))
    }
}
