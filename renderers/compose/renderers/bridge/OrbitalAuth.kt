package generated.patterns.core

import kotlin.io.encoding.Base64
import kotlin.io.encoding.ExperimentalEncodingApi
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.doubleOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put

/**
 * Where the app's identity provider lives. Declared by the build (`BuildConfig`-style manifest
 * meta-data fed from gradle properties); nothing is inferred.
 */
data class OrbitalAuthConfig(val apiKey: String, val projectId: String, val emulatorHost: String?) {
    val identityToolkitBase: String
        get() = emulatorHost?.let { "http://$it/identitytoolkit.googleapis.com/v1" } ?: "https://identitytoolkit.googleapis.com/v1"
    val secureTokenBase: String
        get() = emulatorHost?.let { "http://$it/securetoken.googleapis.com/v1" } ?: "https://securetoken.googleapis.com/v1"

    companion object {
        /** `null` when the build declares no provider. [emulatorOverride] is the debuggable-build launch override and wins. */
        fun declared(apiKey: String?, projectId: String?, declaredHost: String?, emulatorOverride: String?): OrbitalAuthConfig? {
            if (apiKey.isNullOrEmpty() || projectId.isNullOrEmpty()) return null
            val host = listOf(emulatorOverride, declaredHost).firstOrNull { !it.isNullOrEmpty() }
            return OrbitalAuthConfig(apiKey, projectId, host)
        }
    }
}

/** The publisher's `/__/auth.json` when the app signs in on our own issuer. */
data class OrbitalIssuerConfig(val issuer: String, val app: String, val googleClientId: String) {
    val origin: String get() = issuer.trimEnd('/')
}

/** What `<app origin>/__/auth.json` selects: a 200 is the issuer, a 404 is Firebase; anything else is an error, never a fallback. */
sealed class OrbitalAuthDeclaration {
    data class Issuer(val config: OrbitalIssuerConfig) : OrbitalAuthDeclaration()
    object Firebase : OrbitalAuthDeclaration()

    companion object {
        suspend fun read(appOrigin: String, transport: AuthTransport): OrbitalAuthDeclaration {
            val reply = transport.send("GET", "${appOrigin.trimEnd('/')}/__/auth.json", null)
            if (reply.status == 404) return Firebase
            if (reply.status !in 200..299) throw OrbitalAuthException.Provider("auth/internal-error: /__/auth.json answered ${reply.status}", "auth/internal-error")
            val parsed = runCatching { Json.parseToJsonElement(reply.body).jsonObject }.getOrNull()
                ?: throw OrbitalAuthException.Malformed("/__/auth.json is not a JSON object")
            fun field(name: String) = parsed[name]?.jsonPrimitive?.contentOrNull?.takeIf { it.isNotEmpty() }
                ?: throw OrbitalAuthException.Malformed("/__/auth.json has no $name")
            return Issuer(OrbitalIssuerConfig(field("issuer"), field("app"), field("googleClientId")))
        }
    }
}

@Serializable
data class OrbitalAuthSession(val idToken: String, val refreshToken: String, val expiresAtMs: Long, val uid: String)

sealed class OrbitalAuthException(message: String) : Exception(message) {
    object NotConfigured : OrbitalAuthException("Sign-in is not configured for this build")
    class Provider(message: String, val code: String? = null, val status: Int? = null) : OrbitalAuthException(message)
    class Malformed(what: String) : OrbitalAuthException("Unexpected sign-in response: $what")
}

class AuthReply(val status: Int, val body: String)

interface AuthTransport {
    suspend fun send(method: String, url: String, body: String?): AuthReply
}

interface AuthSessionStore {
    fun read(): String?
    fun write(json: String)
    fun delete()
}

/**
 * Native sign-in against the provider's REST API (Firebase Identity Toolkit and Secure Token, or our
 * issuer), the platform twin of `@almadar/shell-browser/auth`. It performs the provider call, holds the
 * session and reports each change; it never routes, hides or gates anything from auth state.
 * With a build-declared [appOrigin] the provider is what `<appOrigin>/__/auth.json` declares, and every
 * provider call waits for that answer; a failed read refuses sign-in rather than falling back.
 */
class OrbitalAuth(
    private val config: OrbitalAuthConfig?,
    private val transport: AuthTransport,
    private val store: AuthSessionStore,
    private val scope: CoroutineScope,
    private val nowMs: () -> Long = System::currentTimeMillis,
    private val sleepMs: suspend (Long) -> Unit = { delay(it) },
    issuer: OrbitalIssuerConfig? = null,
    appOrigin: String? = null,
) {
    private val json = Json { ignoreUnknownKeys = true }
    private val lock = Any()
    private var refreshJob: Job? = null
    private val _session = MutableStateFlow<OrbitalAuthSession?>(null)
    val session: StateFlow<OrbitalAuthSession?> = _session.asStateFlow()

    /** Fired after every change of the session: sign-in, refresh, restore, sign-out (`null`). */
    @Volatile var onChange: ((OrbitalAuthSession?) -> Unit)? = null

    private val _issuer = MutableStateFlow(issuer)
    /** The issuer this host signs in on: the constructor's, or the one `/__/auth.json` declared; `null` is Firebase. */
    val issuerConfig: StateFlow<OrbitalIssuerConfig?> = _issuer.asStateFlow()
    private val declaration = CompletableDeferred<Unit>()
    @Volatile private var declarationFailure: OrbitalAuthException? = null

    init {
        if (appOrigin.isNullOrEmpty() || issuer != null) declaration.complete(Unit)
        else scope.launch {
            try {
                val declared = OrbitalAuthDeclaration.read(appOrigin, transport)
                if (declared is OrbitalAuthDeclaration.Issuer) _issuer.value = declared.config
            } catch (e: OrbitalAuthException) {
                declarationFailure = e
            } catch (e: java.io.IOException) {
                declarationFailure = OrbitalAuthException.Provider("auth/network-request-failed: /__/auth.json could not be read", "auth/network-request-failed")
            }
            declaration.complete(Unit)
        }
    }

    val isConfigured: Boolean get() = config != null || _issuer.value != null

    private suspend fun declaredIssuer(): OrbitalIssuerConfig? {
        declaration.await()
        declarationFailure?.let { throw it }
        return _issuer.value
    }

    fun loadStoredSession() {
        val stored = store.read()?.let { runCatching { json.decodeFromString(OrbitalAuthSession.serializer(), it) }.getOrNull() } ?: return
        adopt(stored, persist = false)
    }

    suspend fun signInWithPassword(email: String, password: String) {
        val issuer = declaredIssuer()
        if (issuer != null) return adopt(sessionFromSignIn(issuerPost(issuer, "/v1/password/sign-in", buildJsonObject { put("app", issuer.app); put("email", email); put("password", password) })), persist = true)
        val cfg = requireConfig()
        val body = buildJsonObject { put("email", email); put("password", password); put("returnSecureToken", true) }
        val reply = post("${cfg.identityToolkitBase}/accounts:signInWithPassword?key=${cfg.apiKey}", body)
        adopt(sessionFromSignIn(reply), persist = true)
    }

    suspend fun signUpWithPassword(email: String, password: String, name: String? = null) {
        val iss = requireIssuer()
        val body = buildJsonObject { put("app", iss.app); put("email", email); put("password", password); if (name != null) put("name", name) }
        adopt(sessionFromSignIn(issuerPost(iss, "/v1/password/sign-up", body)), persist = true)
    }

    /** [googleIdToken] is the Google ID token the native Google sign-in yielded. */
    suspend fun signInWithGoogle(googleIdToken: String) {
        val iss = requireIssuer()
        adopt(sessionFromSignIn(issuerPost(iss, "/v1/google", buildJsonObject { put("app", iss.app); put("idToken", googleIdToken) })), persist = true)
    }

    suspend fun sendSignInLink(email: String, continueUrl: String) {
        val iss = requireIssuer()
        issuerPost(iss, "/v1/link/send", buildJsonObject { put("app", iss.app); put("email", email); put("continueUrl", continueUrl) })
    }

    suspend fun signInWithEmailLink(email: String, code: String) {
        val iss = requireIssuer()
        adopt(sessionFromSignIn(issuerPost(iss, "/v1/link/complete", buildJsonObject { put("app", iss.app); put("email", email); put("code", code) })), persist = true)
    }

    suspend fun completePasswordSet(email: String, code: String, password: String) {
        val iss = requireIssuer()
        adopt(sessionFromSignIn(issuerPost(iss, "/v1/password/set", buildJsonObject { put("app", iss.app); put("email", email); put("code", code); put("password", password) })), persist = true)
    }

    suspend fun signInWithCustomToken(customToken: String) {
        if (declaredIssuer() != null) throw OrbitalAuthException.Provider("auth/operation-not-allowed: custom-token sign-in is not offered by the issuer", "auth/operation-not-allowed")
        val cfg = requireConfig()
        val body = buildJsonObject { put("token", customToken); put("returnSecureToken", true) }
        val reply = post("${cfg.identityToolkitBase}/accounts:signInWithCustomToken?key=${cfg.apiKey}", body)
        adopt(sessionFromSignIn(reply), persist = true)
    }

    /** Refreshes the ID token when [marginMs] or less remains. */
    suspend fun refreshIfNeeded(marginMs: Long = 60_000) {
        val held = _session.value ?: return
        if (held.expiresAtMs - nowMs() > marginMs) return
        val issuer = declaredIssuer()
        if (issuer != null) {
            val reply = try {
                issuerPost(issuer, "/v1/refresh", buildJsonObject { put("app", issuer.app); put("refreshToken", held.refreshToken) })
            } catch (e: OrbitalAuthException.Provider) {
                if (e.status == 401) signOut()
                throw e
            }
            adopt(sessionFromSignIn(reply), persist = true)
            return
        }
        val cfg = requireConfig()
        val body = buildJsonObject { put("grant_type", "refresh_token"); put("refresh_token", held.refreshToken) }
        val reply = post("${cfg.secureTokenBase}/token?key=${cfg.apiKey}", body)
        val idToken = reply["id_token"]?.jsonPrimitive?.contentOrNull
        val refreshToken = reply["refresh_token"]?.jsonPrimitive?.contentOrNull
        val expiresIn = reply["expires_in"]?.jsonPrimitive?.doubleOrNull
        if (idToken == null || refreshToken == null || expiresIn == null) throw OrbitalAuthException.Malformed("token refresh")
        val uid = claimsOf(idToken)["sub"]?.jsonPrimitive?.contentOrNull ?: held.uid
        adopt(OrbitalAuthSession(idToken, refreshToken, nowMs() + (expiresIn * 1000).toLong(), uid), persist = true)
    }

    /** Revokes the refresh token at the issuer, then signs out locally; the local sign-out happens even when the revocation fails. */
    suspend fun revokeAndSignOut() {
        val held = _session.value
        signOut()
        val issuer = if (held != null) declaredIssuer() else null
        if (held != null && issuer != null) issuerPost(issuer, "/v1/sign-out", buildJsonObject { put("refreshToken", held.refreshToken) })
    }

    fun signOut() {
        synchronized(lock) {
            refreshJob?.cancel()
            refreshJob = null
            _session.value = null
        }
        store.delete()
        onChange?.invoke(null)
    }

    private suspend fun requireIssuer(): OrbitalIssuerConfig = declaredIssuer() ?: throw OrbitalAuthException.NotConfigured

    private suspend fun issuerPost(iss: OrbitalIssuerConfig, path: String, body: JsonObject): JsonObject {
        val reply = try {
            transport.send("POST", "${iss.origin}$path", body.toString())
        } catch (e: java.io.IOException) {
            throw OrbitalAuthException.Provider("auth/network-request-failed", "auth/network-request-failed")
        }
        val parsed = runCatching { json.parseToJsonElement(reply.body).jsonObject }.getOrNull()
        if (reply.status !in 200..299) {
            val name = parsed?.get("error")?.jsonPrimitive?.contentOrNull ?: "status-${reply.status}"
            val linkStep = path == "/v1/link/complete" || path == "/v1/password/set"
            val code = ISSUER_ERROR_CODES[name]
                ?: if (linkStep && reply.status < 500) "auth/invalid-action-code" else if (reply.status >= 500) "auth/internal-error" else "auth/$name"
            throw OrbitalAuthException.Provider(code, code, reply.status)
        }
        return parsed ?: throw OrbitalAuthException.Malformed("non-JSON body (${reply.status})")
    }

    private fun requireConfig(): OrbitalAuthConfig = config ?: throw OrbitalAuthException.NotConfigured

    private fun adopt(next: OrbitalAuthSession, persist: Boolean) {
        if (persist) store.write(json.encodeToString(OrbitalAuthSession.serializer(), next))
        val wait = maxOf(next.expiresAtMs - nowMs() - 60_000, 0)
        synchronized(lock) {
            _session.value = next
            refreshJob?.cancel()
            refreshJob = scope.launch {
                sleepMs(wait)
                runCatching { refreshIfNeeded() }
            }
        }
        onChange?.invoke(next)
    }

    private suspend fun post(url: String, body: JsonObject): JsonObject {
        val reply = transport.send("POST", url, body.toString())
        val parsed = runCatching { json.parseToJsonElement(reply.body).jsonObject }.getOrNull()
            ?: throw OrbitalAuthException.Malformed("non-JSON body (${reply.status})")
        if (reply.status !in 200..299) {
            val message = (parsed["error"] as? JsonObject)?.get("message")?.jsonPrimitive?.contentOrNull
            throw OrbitalAuthException.Provider(message ?: "sign-in failed (${reply.status})")
        }
        return parsed
    }

    private fun sessionFromSignIn(reply: JsonObject): OrbitalAuthSession {
        val idToken = reply["idToken"]?.jsonPrimitive?.contentOrNull
        val refreshToken = reply["refreshToken"]?.jsonPrimitive?.contentOrNull
        val expiresIn = reply["expiresIn"]?.jsonPrimitive?.doubleOrNull
        if (idToken == null || refreshToken == null || expiresIn == null) throw OrbitalAuthException.Malformed("sign-in")
        val uid = claimsOf(idToken)["sub"]?.jsonPrimitive?.contentOrNull ?: throw OrbitalAuthException.Malformed("id token has no subject")
        return OrbitalAuthSession(idToken, refreshToken, nowMs() + (expiresIn * 1000).toLong(), uid)
    }

    companion object {
        private val ISSUER_ERROR_CODES = mapOf(
            "wrong-credentials" to "auth/invalid-credential",
            "password-reset-required" to "auth/password-reset-required",
            "email-taken" to "auth/email-already-in-use",
            "invalid-refresh-token" to "auth/invalid-refresh-token",
        )

        /** The ID token's payload claims. The server verifies the token; the client only reads it, as the web does. */
        @OptIn(ExperimentalEncodingApi::class)
        fun claimsOf(idToken: String): JsonObject {
            val parts = idToken.split('.')
            if (parts.size != 3) throw OrbitalAuthException.Malformed("id token is not a JWT")
            val padded = parts[1] + "=".repeat((4 - parts[1].length % 4) % 4)
            val payload = runCatching { Base64.UrlSafe.decode(padded).decodeToString() }.getOrNull()
                ?: throw OrbitalAuthException.Malformed("id token payload")
            return runCatching { Json.parseToJsonElement(payload).jsonObject }.getOrNull()
                ?: throw OrbitalAuthException.Malformed("id token payload")
        }

    }
}

/**
 * Applies a session to the `Authorization: Bearer` plumbing every request reads. The host passes the
 * credential through as data and never names a viewer; the server verifies it and binds the identity
 * (EXEC-IDENTITY-4). It only reports whether the signed-in identity changed; what an identity change
 * repaints is the host's call, never inferred here.
 */
class OrbitalSessionBinding(private val setToken: (String?) -> Unit) {
    private var uid: String? = null

    fun apply(session: OrbitalAuthSession?): Boolean {
        setToken(session?.idToken)
        val changed = uid != session?.uid
        uid = session?.uid
        return changed
    }
}
