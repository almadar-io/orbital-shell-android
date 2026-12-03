package generated

import generated.patterns.core.KernelServerLeg
import io.ktor.client.HttpClient
import io.ktor.client.call.body
import io.ktor.client.engine.okhttp.OkHttp
import io.ktor.client.plugins.contentnegotiation.ContentNegotiation
import io.ktor.client.request.header
import io.ktor.client.request.parameter
import io.ktor.client.request.post
import io.ktor.client.request.setBody
import io.ktor.client.request.url
import io.ktor.http.ContentType
import io.ktor.http.contentType
import io.ktor.serialization.kotlinx.json.json
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import java.util.concurrent.TimeUnit
import okio.source

/** A host's answer to a posted leg: its HTTP status and raw body. */
data class OrbitalAnswer(val status: Int, val body: String)

/**
 * The ONLY transport the generated client speaks: post one server leg (the
 * request `kernel.dispatch` produced) to `/api/orbitals/{{orbital}}/events`,
 * and subscribe to the persistent `/api/events` live-push channel. Every
 * event actually PROCESSES through the in-app kernel (`OrbitalKernel`,
 * `OrbitalKernelBridge.kt`) — this class never decides state, it only moves
 * bytes.
 */
class OrbitalApi(baseUrl: String) {{
    private val baseUrl = baseUrl.trimEnd('/')

    /** Authorization hook: the signed-in session's ID token (`OrbitalAuth`), or the debuggable
     *  build's token. Read on every request and every live-push connect; unset = anonymous. */
    @Volatile var authToken: String? = null

    private val apiJson = Json {{ ignoreUnknownKeys = true; isLenient = true }}

    private val client = HttpClient(OkHttp) {{
        install(ContentNegotiation) {{
            json(apiJson)
        }}
    }}

    /** Raw OkHttp client for the SSE subscription (`okhttp-sse` needs the
     *  underlying `OkHttpClient`, not ktor's wrapper) — `readTimeout = 0`
     *  keeps the long-lived stream connection open. */
    private val plainClient = OkHttpClient()

    private val sseClient = OkHttpClient.Builder()
        .readTimeout(0, TimeUnit.MILLISECONDS)
        .build()

    /**
     * POST one leg the client port asked for to `/api/orbitals/{{orbital}}/events` and hand back the raw answer: its
     * HTTP status and body, undecoded. The kernel reads it (success, refusal, ended session); this never does.
     */
    suspend fun postServerLegAnswer(orbital: String, request: KernelServerLeg): Result<OrbitalAnswer> {{
        return try {{
            val response = client.post {{
                url("$baseUrl/api/orbitals/$orbital/events")
                contentType(ContentType.Application.Json)
                authToken?.let {{ header("Authorization", "Bearer $it") }}
                setBody(apiJson.encodeToString(KernelServerLeg.serializer(), request))
            }}
            Result.success(OrbitalAnswer(response.status.value, response.body()))
        }} catch (e: Throwable) {{
            Result.failure(e)
        }}
    }}

    /**
     * Tell the host the program this client runs (`POST /api/orbitals/register`), streamed from the resolved program file
     * the kernel was made from so the program never becomes a JVM string; the kernel reads the raw answer.
     */
    fun register(programFile: java.io.File): Result<OrbitalAnswer> {{
        val body = object : okhttp3.RequestBody() {{
            override fun contentType() = "application/json".toMediaType()
            override fun writeTo(sink: okio.BufferedSink) {{
                sink.writeUtf8("{{\"schema\":")
                programFile.source().use {{ sink.writeAll(it) }}
                sink.writeUtf8("}}")
            }}
        }}
        val request = Request.Builder().url("$baseUrl/api/orbitals/register").post(body)
        authToken?.let {{ request.header("Authorization", "Bearer $it") }}
        return try {{
            plainClient.newCall(request.build()).execute().use {{ response ->
                Result.success(OrbitalAnswer(response.code, response.body?.string().orEmpty()))
            }}
        }} catch (e: java.io.IOException) {{
            Result.failure(e)
        }}
    }}

    /** Mint a ticket for [clientId]'s live stream (`POST /api/events/ticket`); a refusal or a lost request fails. */
    suspend fun mintFeedTicket(clientId: String): Result<String> {{
        return try {{
            val response = client.post {{
                url("$baseUrl/api/events/ticket")
                parameter("clientId", clientId)
                authToken?.let {{ header("Authorization", "Bearer $it") }}
            }}
            if (response.status.value !in 200..299) {{
                Result.failure(IllegalStateException("ticket refused: ${{response.status.value}}"))
            }} else {{
                Result.success(apiJson.decodeFromString(FeedTicket.serializer(), response.body<String>()).ticket)
            }}
        }} catch (e: Throwable) {{
            Result.failure(e)
        }}
    }}

    /**
     * Open [clientId]'s live stream with [ticket], resuming after [since], and report each frame raw: its SSE id and
     * data text. The client port reads, orders and reopens; this only moves bytes.
     */
    fun openFeed(clientId: String, ticket: String, since: String?, listener: LiveFeedListener): LiveFeedStream {{
        val url = "$baseUrl/api/events".toHttpUrl().newBuilder()
            .addQueryParameter("clientId", clientId)
            .addQueryParameter("ticket", ticket)
            .apply {{ since?.let {{ addQueryParameter("since", it) }} }}
            .build()
        val requestBuilder = Request.Builder().url(url)
        authToken?.let {{ requestBuilder.header("Authorization", "Bearer $it") }}
        val call = sseClient.newCall(requestBuilder.build())
        val stream = LiveFeedStream(call)
        Thread {{
            var opened = false
            try {{
                call.execute().use {{ response ->
                    if (!response.isSuccessful) {{
                        if (!stream.cancelled) listener.closed(refused = true)
                        return@Thread
                    }}
                    opened = true
                    if (!stream.cancelled) listener.opened()
                    val source = response.body?.source() ?: run {{
                        if (!stream.cancelled) listener.closed(refused = false)
                        return@Thread
                    }}
                    var id: String? = null
                    var data: StringBuilder? = null
                    while (true) {{
                        val line = source.readUtf8Line() ?: break
                        when {{
                            line.isEmpty() -> {{
                                val frame = data?.toString()
                                if (!frame.isNullOrEmpty() && !stream.cancelled) listener.frame(id, frame)
                                id = null
                                data = null
                            }}
                            line.startsWith("id:") -> id = line.removePrefix("id:").removePrefix(" ")
                            line.startsWith("data:") -> {{
                                val chunk = line.removePrefix("data:").removePrefix(" ")
                                data = data?.append('\n')?.append(chunk) ?: StringBuilder(chunk)
                            }}
                        }}
                    }}
                    if (!stream.cancelled) listener.closed(refused = false)
                }}
            }} catch (e: java.io.IOException) {{
                if (stream.cancelled) return@Thread
                android.util.Log.e("Orbital", "live feed failed", e)
                listener.closed(refused = !opened)
            }}
        }}.start()
        return stream
    }}
}}

@Serializable
private data class FeedTicket(val ticket: String)

/** What one live stream reports; the caller posts each into the client port. */
interface LiveFeedListener {{
    fun opened()
    fun frame(id: String?, data: String)
    fun closed(refused: Boolean)
}}

/** One `/api/events` stream the client port asked for; [cancel] closes it and silences its reports. */
class LiveFeedStream(private val call: okhttp3.Call) {{
    @Volatile var cancelled = false
        private set

    fun cancel() {{
        cancelled = true
        call.cancel()
    }}
}}
