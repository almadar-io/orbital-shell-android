package generated

import android.app.Application
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import generated.patterns.core.AlmadarTheme
import generated.patterns.core.ColorMode
import generated.patterns.core.KernelClientIn
import generated.patterns.core.KernelClientOut
import generated.patterns.core.KernelFrameIdentity
import generated.patterns.core.KernelLegAnswer
import generated.patterns.core.KernelLifecycleEvent
import generated.patterns.core.KernelMountSeed
import generated.patterns.core.KernelEventResponse
import generated.patterns.core.KernelWireException
import generated.patterns.core.KernelFrameApply
import generated.patterns.core.KernelFrameView
import generated.patterns.core.KernelResolvedTheme
import generated.patterns.core.KeystoreSessionStore
import generated.patterns.core.OkHttpAuthTransport
import generated.patterns.core.OrbitalAuth
import generated.patterns.core.OrbitalAuthException
import generated.patterns.core.OrbitalAuthSession
import generated.patterns.core.OrbitalKernel
import generated.patterns.core.OrbitalSessionBinding
import generated.patterns.core.ThemeTokensJson
import generated.patterns.core.orbitalAuthConfig
import generated.patterns.core.orbitalAppOrigin
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Job
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.merge
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonPrimitive
import java.util.UUID

/**
 * Set by `GeneratedActivity` from the launch Intent extras (`ORBITAL_API_BASE_URL`, `ORBITAL_INITIAL_ROUTE`, `ORBITAL_AUTH_EMULATOR_HOST`) BEFORE the view model exists, and only in a
 * debuggable build. `apiBaseUrl == null` =
 * the compiled-in server URL stands.
 */
object DebugLaunch {{
    @Volatile var apiBaseUrl: String? = null
    @Volatile var initialRoute: String? = null
    @Volatile var authToken: String? = null
    @Volatile var authEmulatorHost: String? = null
}}

/**
 * ViewModel that drives the generated Orbital Android client — owns the
 * in-app kernel handle ([OrbitalKernel]) and mirrors
 * `orbital-client/src/client_kernel.rs::ClientKernel::dispatch`'s three-mode
 * circuit (wave B7). Every event PROCESSES locally first; a server leg (when
 * the dispatch mode produces one) is posted afterward and folded back.
 */
class OrbitalViewModel(application: Application) : AndroidViewModel(application) {{
    private val api: OrbitalApi = OrbitalApi(DebugLaunch.apiBaseUrl ?: BASE_URL).also {{ client ->
        DebugLaunch.authToken?.let {{ client.authToken = it }}
    }}

    /** Native sign-in (`OrbitalAuth`): the provider is build-declared (the app origin's `/__/auth.json`, else Firebase); the session lives in the Keystore. */
    val auth = OrbitalAuth(
        orbitalAuthConfig(application, DebugLaunch.authEmulatorHost),
        OkHttpAuthTransport(),
        KeystoreSessionStore(application),
        viewModelScope,
        appOrigin = orbitalAppOrigin(application),
    )
    val session: StateFlow<OrbitalAuthSession?> = auth.session
    private val sessionBinding = OrbitalSessionBinding({{ api.authToken = it }})
    private var feedStream: LiveFeedStream? = null

    fun signOut() {{
        auth.signOut()
    }}

    /** Answers one `host-ask` client effect (`ClientEffect::HostAsk`): `auth/sign-out` ends the session and `auth/sign-in` signs in by email or custom token and returns its answer to `completion`; an ask this host has no action for, or one with arguments it does not take, is refused by name (and fails the ask's failure route). */
    fun answerHostAsk(op: String, args: List<JsonElement>, completion: JsonElement?) {{
        when (op) {{
            "auth/sign-out" -> {{
                if (args.isNotEmpty()) {{
                    android.util.Log.e("Orbital", "host-ask auth/sign-out refused: it takes no arguments")
                    return
                }}
                signOut()
            }}
            "auth/sign-in" -> viewModelScope.launch {{ answerSignIn(args, completion) }}
            "auth/consent" -> {{
                android.util.Log.e("Orbital", "host-ask auth/consent refused: this host has no Custom Tabs authorization flow")
                returnHostAsk(completion, error = "auth/consent: this host has no Custom Tabs authorization flow", kind = "unavailable")
            }}
            else -> {{
                android.util.Log.e("Orbital", "host-ask $op refused: this host has no action for it")
                returnHostAsk(completion, error = "$op: this host has no action for it", kind = "unavailable")
            }}
        }}
    }}

    private suspend fun answerSignIn(args: List<JsonElement>, completion: JsonElement?) {{
        val request = args.singleOrNull() as? JsonObject
        val method = (request?.get("method") as? JsonPrimitive)?.contentOrNull
        if (request == null || method == null) {{
            returnHostAsk(completion, error = "auth/sign-in takes one request object with a method", kind = "invalid")
            return
        }}
        fun text(field: String): String? = (request[field] as? JsonPrimitive)?.contentOrNull?.takeIf {{ it.isNotEmpty() }}
        try {{
            when (method) {{
                "email" -> {{
                    val email = text("email")
                    val password = text("password")
                    if (request.size != 3 || email == null || password == null) {{
                        returnHostAsk(completion, error = "auth/sign-in: email takes an email and a password", kind = "invalid")
                        return
                    }}
                    auth.signInWithPassword(email, password)
                }}
                "customToken" -> {{
                    val token = text("token")
                    if (request.size != 2 || token == null) {{
                        returnHostAsk(completion, error = "auth/sign-in: customToken takes a token", kind = "invalid")
                        return
                    }}
                    auth.signInWithCustomToken(token)
                }}
                "google", "emailLink" -> {{
                    returnHostAsk(completion, error = "auth/sign-in: this host has no $method sign-in", kind = "unavailable")
                    return
                }}
                else -> {{
                    returnHostAsk(completion, error = "auth/sign-in: method must be google, email, emailLink or customToken", kind = "invalid")
                    return
                }}
            }}
            val uid = auth.session.value?.uid
            if (uid == null) {{
                returnHostAsk(completion, error = "auth/sign-in: the provider returned no session", kind = "unavailable")
                return
            }}
            returnHostAsk(completion, ok = mapOf("uid" to JsonPrimitive(uid)))
        }} catch (e: OrbitalAuthException.Provider) {{
            returnHostAsk(completion, error = e.message ?: "sign-in denied", kind = "denied")
        }} catch (e: OrbitalAuthException) {{
            returnHostAsk(completion, error = e.message ?: "sign-in unavailable", kind = "unavailable")
        }}
    }}

    /** Returns a host ask's answer: dispatches the event of the outcome it reached to the asking trait, with the call's key. An ask that declared no route for the outcome fires nothing. */
    private fun returnHostAsk(completion: JsonElement?, ok: Map<String, JsonElement>? = null, error: String = "", kind: String = "") {{
        val declared = completion as? JsonObject ?: return
        val trait = (declared["trait"] as? JsonPrimitive)?.contentOrNull ?: return
        val event = ((if (ok != null) declared["success"] else declared["failure"]) as? JsonPrimitive)?.contentOrNull ?: return
        val payload = (ok ?: mapOf("error" to JsonPrimitive(error), "kind" to JsonPrimitive(kind))).toMutableMap()
        (declared["key"] as? JsonPrimitive)?.contentOrNull?.let {{ payload["key"] = JsonPrimitive(it) }}
        sendEvent(trait, event, JsonObject(payload), (declared["entityId"] as? JsonPrimitive)?.contentOrNull)
    }}

    private fun applyResolvedTheme(theme: KernelResolvedTheme) {{
        themeTokens = theme.tokens
        themeMode = if (theme.mode == "dark") ColorMode.Dark else ColorMode.Light
    }}

    /** The view lifecycle's report that a trait's rendered output entered or left the screen (`[visible]` ticks, EXEC-TICK-4). */
    fun setTraitOnScreen(traitName: String, onScreen: Boolean) {{
        post(KernelClientIn.OnScreen(traitName, onScreen), "$traitName on screen $onScreen")
    }}

    /** The host's `toggleMode` (the web `useTheme()` context): asks the kernel for the opposite mode
     *  (`orbital_kernel_set_theme_mode`) and re-resolves the theme from its snapshot. */
    fun toggleThemeMode() {{
        val live = kernel ?: return
        live.setThemeMode(if (themeMode == ColorMode.Dark) "light" else "dark")
        val snap = try {{
            live.snapshot()
        }} catch (failure: KernelWireException) {{
            android.util.Log.e("Orbital", "kernel snapshot failed: ${{failure.message}}")
            return
        }}
        snap.theme?.let {{ applyResolvedTheme(it) }}
        canvasTheme = snap.canvasTheme
        motion = snap.motion
    }}

    /** A debuggable launch carrying the persona token is authenticated by it (the stored session is kept out in that case). */
    val hasLaunchToken: Boolean get() = DebugLaunch.authToken != null

    private val _states = MutableStateFlow<Map<String, String>>(emptyMap())
    val states: StateFlow<Map<String, String>> = _states.asStateFlow()

    private val _uiSlots = MutableStateFlow<Map<String, JsonElement>>(emptyMap())
    val uiSlots: StateFlow<Map<String, JsonElement>> = _uiSlots.asStateFlow()

    // Per-trait Main-role render, keyed by the SOURCE trait that produced it —
    // resolves `@trait.X` composition (mirrors ClientCore's `trait_content`).
    private val _traitContent = MutableStateFlow<Map<String, JsonElement>>(emptyMap())
    val traitContent: StateFlow<Map<String, JsonElement>> = _traitContent.asStateFlow()

    // Traits with a live Main-role render, in first-write order (a re-render keeps
    // its position; a clear removes only that trait) — the page body stacks them.
    private val _mainOrder = MutableStateFlow<List<String>>(emptyList())
    val mainOrder: StateFlow<List<String>> = _mainOrder.asStateFlow()

    // Bumped on every fold; the page reports each generation once it is drawn.
    private val _paintGeneration = MutableStateFlow(0L)
    val paintGeneration: StateFlow<Long> = _paintGeneration.asStateFlow()

    // Predicted skeletons (`AwaitRenders`) of round trips that have outlasted the theme's busy
    // delay: by the trait whose content they stand in for, and by any other slot name.
    private val _awaitingMain = MutableStateFlow<Map<String, AwaitRender>>(emptyMap())
    private val _awaitingSlots = MutableStateFlow<Map<String, AwaitRender>>(emptyMap())
    private val awaitingPending = mutableSetOf<Long>()
    private val awaitingRaised = mutableMapOf<Long, List<AwaitRender>>()

    /** `traitContent`, with a `skeleton` node for an awaiting trait that has not rendered yet. */
    val contentWithAwaiting: StateFlow<Map<String, JsonElement>> = combine(_traitContent, _awaitingMain, _paintGeneration) {{ content, awaiting, _ ->
        val painted = paintedRowSets(content)
        painted + awaiting.filterKeys {{ it !in painted }}.mapValues {{ skeletonNode(it.value) }}
    }}.stateIn(viewModelScope, SharingStarted.Eagerly, emptyMap())

    /**
     * `content` with every row-set marker replaced by the rows the kernel's one resolver answers now, re-checked for
     * the signed-in viewer (EXEC-RENDER-3). The paint generation is a source of the flows below, so a rows-changed
     * repaint (which re-applies an equal render) re-resolves too. A reference the kernel cannot resolve paints that slot
     * as an `error-state` node carrying the typed failure.
     */
    private suspend fun paintedRowSets(content: Map<String, JsonElement>): Map<String, JsonElement> {{
        val k = kernel ?: return content
        return withContext(Dispatchers.Default) {{
            content.mapValues {{
                try {{ k.resolvingRowSets(it.value) }}
                catch (e: KernelWireException) {{ errorStateNode(e.message ?: e.toString()) }}
            }}
        }}
    }}

    /** `uiSlots`, with a `skeleton` node in an awaiting slot that is still empty. */
    val slotsWithAwaiting: StateFlow<Map<String, JsonElement>> = combine(_uiSlots, _awaitingSlots, _paintGeneration) {{ slots, awaiting, _ ->
        val painted = paintedRowSets(slots)
        painted + awaiting.filterKeys {{ it !in painted }}.mapValues {{ skeletonNode(it.value) }}
    }}.stateIn(viewModelScope, SharingStarted.Eagerly, emptyMap())

    /** `mainOrder`, then awaiting traits that own no content yet and are not embedded. */
    val mainOrderWithAwaiting: StateFlow<List<String>> = combine(_mainOrder, _traitContent, _awaitingMain) {{ order, content, awaiting ->
        order + awaiting.keys.filter {{ it !in order && it !in content && it !in EMBEDDED_TRAITS }}.sorted()
    }}.stateIn(viewModelScope, SharingStarted.Eagerly, emptyList())

    private val _lastMainWriter = MutableStateFlow<String?>(null)
    val lastMainWriter: StateFlow<String?> = _lastMainWriter.asStateFlow()

    private val _entityData = MutableStateFlow<Map<String, List<JsonElement>>>(emptyMap())
    val entityData: StateFlow<Map<String, List<JsonElement>>> = _entityData.asStateFlow()

    /** The kernel's frames as last painted, with the version of its record they are at (EXEC-DIST-7); `fields` mirrors them by frame key. */
    private val frameView = KernelFrameView()
    private val _fields = MutableStateFlow<Map<String, JsonObject>>(emptyMap())
    val fields: StateFlow<Map<String, JsonObject>> = _fields.asStateFlow()

    private val _navigationEvents = MutableSharedFlow<String>()
    val navigationEvents = _navigationEvents
    private val _rootReplacements = MutableSharedFlow<String>()
    /** Routes that replace the NavHost's whole back stack (the debug launch's initial route), never push. */
    val rootReplacements = _rootReplacements

    private val _notifications = MutableSharedFlow<String>()
    val notifications = _notifications

    /** True once the kernel is loaded and its first snapshot has been
     *  folded — the generated `App.kt` gates the nav host behind this. */
    var isReady: Boolean by mutableStateOf(false)
        private set

    // Seeded from `ThemeTokensJson.fallback` until the kernel snapshot
    // (loaded off the main thread at construction) resolves `@currentTheme`.
    var themeTokens: ThemeTokensJson by mutableStateOf(ThemeTokensJson.fallback)
        private set
    var themeMode: ColorMode by mutableStateOf(ColorMode.Light)
        private set
    /** The kernel's `canvasTheme` (orbital-core `canvas_theme`): what the Rust-drawn canvases paint with. */
    var canvasTheme: JsonElement? by mutableStateOf(null)
    /** The kernel's resolved `motion` (orbital-core `resolve_motion`): what entries and surfaces animate. */
    var motion: JsonElement? by mutableStateOf(null)
        private set

    /** Per-launch id — the live-broadcast origin-exclusion key AND the
     * kernel's own client id (mirrors `ClientKernel::next_client_id`). */
    private val clientId = UUID.randomUUID().toString()

    private var kernel: OrbitalKernel? = null
    /** The resolved program file the kernel was made from; `register` posts it as it is. */
    private var programFile: java.io.File? = null
    private val kernelReady = CompletableDeferred<Unit>()

    /** What each posted input was, for its failure notice only. */
    private val posted = mutableMapOf<Long, String>()
    private var wake: Job? = null

    private val effectHandlers = EffectHandlers(_uiSlots, _traitContent, _mainOrder, _lastMainWriter, EMBEDDED_TRAITS, _navigationEvents, _notifications, this::answerHostAsk) {{
        trait, event, payload -> sendEvent(trait, event, payload)
    }}

    init {{
        // Every navigation tells the kernel the route it opens; the kernel decides what that posts (EXEC-SEED-2).
        viewModelScope.launch {{
            merge(_navigationEvents, _rootReplacements).collect {{ route ->
                post(KernelClientIn.Mount(route = route, seeds = emptyList()), "open $route")
            }}
        }}
        viewModelScope.launch(Dispatchers.IO) {{
            // The program can be tens of MB: it is streamed to a file the native kernel reads, never held as a JVM string.
            val schemaFile = runCatching {{
                val app = getApplication<Application>()
                val target = java.io.File(app.noBackupFilesDir, RESOLVED_SCHEMA_ASSET)
                app.assets.open(RESOLVED_SCHEMA_ASSET).use {{ input ->
                    target.outputStream().use {{ output -> input.copyTo(output) }}
                }}
                target
            }}.getOrElse {{ e ->
                android.util.Log.e("Orbital", "failed to read $RESOLVED_SCHEMA_ASSET", e)
                return@launch
            }}
            val language = runCatching {{
                getApplication<Application>().assets.open(LANGUAGE_ASSET).bufferedReader().use {{ it.readText() }}
            }}.getOrElse {{ e ->
                android.util.Log.e("Orbital", "failed to read $LANGUAGE_ASSET", e)
                return@launch
            }}
            OrbitalKernel.installLanguage(language)?.let {{ refusal ->
                android.util.Log.e("Orbital", refusal)
                return@launch
            }}
            val created = OrbitalKernel.createFromFile(schemaFile.absolutePath, clientId)
            if (created == null) {{
                android.util.Log.e("Orbital", "kernel init failed from $RESOLVED_SCHEMA_ASSET: ${{OrbitalKernel.initError}}")
                return@launch
            }}
            kernel = created
            programFile = schemaFile
            val snap = try {{
                created.snapshot()
            }} catch (failure: KernelWireException) {{
                android.util.Log.e("Orbital", "kernel snapshot failed: ${{failure.message}}")
                return@launch
            }}
            withContext(Dispatchers.Main) {{
                if (snap.states.isNotEmpty()) {{
                    _states.value = _states.value + snap.states
                }}
                snap.theme?.let {{ applyResolvedTheme(it) }}
                canvasTheme = snap.canvasTheme
                motion = snap.motion
                isReady = true
            }}
            adoptStoredSession()
            postKept()
            post(KernelClientIn.FeedStart, "feed start")
            kernelReady.complete(Unit)
        }}
    }}

    /** The stored session (Keystore) is adopted before the first INIT so the first requests are signed.
     *  A debuggable launch carrying the persona token keeps it instead. */
    private fun adoptStoredSession() {{
        if (DebugLaunch.authToken == null) {{
            auth.loadStoredSession()
            sessionBinding.apply(auth.session.value)
        }}
        auth.onChange = {{ next -> viewModelScope.launch(Dispatchers.Main) {{ applySession(next) }} }}
    }}

    /** Binds the session's token; the server verifies it and binds the identity. A different identity re-enters
     *  the app under it, as the web does: the live-push channel reconnects signed and every trait INITs again.
     *  A token refresh of the same identity changes neither. */
    private fun applySession(next: OrbitalAuthSession?) {{
        val identityChanged = sessionBinding.apply(next)
        if (!identityChanged || !isReady) return
        post(KernelClientIn.FeedStop, "feed stop")
        post(KernelClientIn.FeedStart, "feed start")
        mountGeneration += 1
        initAllTraits()
    }}

    /** Refreshes the ID token when the app returns to the foreground. */
    fun refreshSession() {{
        viewModelScope.launch {{ runCatching {{ auth.refreshIfNeeded() }} }}
    }}

    /**
     * Routes a renderer-dispatched [NAVIGATE_EVENT] envelope (`actionPayload.url`) into the same
     * `navigationEvents` sink the kernel `navigate` effect emits to.
     */
    fun navigate(envelope: JsonElement?) {{
        val url = ((envelope as? JsonObject)?.get("actionPayload") as? JsonObject)
            ?.get("url")?.jsonPrimitive?.contentOrNull
        if (url.isNullOrEmpty()) {{
            android.util.Log.e("Orbital", "NAVIGATE dropped: no actionPayload.url")
            return
        }}
        viewModelScope.launch {{ _navigationEvents.emit(url) }}
    }}

    /**
     * `ORBITAL_INITIAL_ROUTE` (a debug launch) replaces the back stack's root with that page, as a
     * web `page.goto` replaces the page: no pushed destination, no back affordance. Consumed once;
     * the start route needs no replacement.
     */
    fun openInitialRoute(startRoute: String) {{
        val route = DebugLaunch.initialRoute?.takeIf {{ it.isNotEmpty() }} ?: return
        DebugLaunch.initialRoute = null
        if (route != startRoute) viewModelScope.launch {{ _rootReplacements.emit(route) }}
    }}

    /**
     * Seeds `states[trait]` from the declared initial state if not already
     * set (before the kernel snapshot lands). No dispatch: `INIT` fires
     * exactly once per trait, at app mount, via `initAllTraits`.
     */
    fun initTrait(trait: String) {{
        if (_states.value[trait] == null) {{
            _states.value = _states.value + (trait to (INITIAL_STATES[trait] ?: "idle"))
        }}
    }}

    /**
     * Fire `INIT` once for every trait that declares it, in declaration
     * order, so every `@trait.X` peer's content is indexed into
     * `traitContent` before any page reads it — mirrors
     * `ClientCore::init_all_traits_blocking`. Called once at app mount;
     * awaits the kernel so a fast-mounting Compose tree never races it.
     */
    fun initAllTraits() {{
        viewModelScope.launch {{
            kernelReady.await()
            enteredTraits.clear()
            enteredTraits += TRAITS_WITH_INIT
            post(KernelClientIn.Enter(mountKey = mountKey(), traits = enteredTraits.toList()), "enter")
            TRAITS_WITH_INIT.forEach {{ initTrait(it) }}
            post(KernelClientIn.Mount(seeds = TRAITS_WITH_INIT.map {{ KernelMountSeed(it, KernelLifecycleEvent.INIT) }}), "mount")
        }}
    }}

    /** The traits this app's page holds: every INIT trait, then each gated page's traits once its viewer is admitted. */
    private val enteredTraits = linkedSetOf<String>()
    /** Bumped when the identity changes, so the app re-enters as a new mount and every trait INITs afresh. */
    private var mountGeneration = 0
    private fun mountKey() = "app#$mountGeneration"

    /** Viewer each gated trait was last INITed for: a new viewer re-INITs it (the web keys the page by viewer). */
    private val gatedInitViewer = mutableMapOf<String, String>()

    /**
     * Mount a gated page's circuit for an authenticated [viewer] — the twin of the web
     * `PageAccessHost` mounting the page only once its viewer is authenticated. Its gated-only
     * traits join the mount and INIT once per viewer.
     */
    fun mountGatedPage(path: String, viewer: String) {{
        viewModelScope.launch {{
            kernelReady.await()
            val pending = GATED_PAGE_TRAITS[path].orEmpty().filter {{ gatedInitViewer[it] != viewer }}
            if (pending.isEmpty()) return@launch
            enteredTraits += pending
            post(KernelClientIn.Enter(mountKey = mountKey(), traits = enteredTraits.toList()), "enter $path")
            pending.forEach {{ trait ->
                gatedInitViewer[trait] = viewer
                initTrait(trait)
            }}
            post(KernelClientIn.Mount(seeds = pending.map {{ KernelMountSeed(it, KernelLifecycleEvent.INIT) }}), "mount $path")
        }}
    }}

    /** Post one event into the client port; the kernel runs it, posts its legs and orders them (EXEC-DIST-10). */
    fun sendEvent(
        trait: String,
        event: String,
        payload: JsonElement? = null,
        entityId: String? = null
    ) {{
        post(KernelClientIn.Dispatch(trait = trait, entityId = entityId, event = event, payload = payload), "$trait/$event")
    }}

    /**
     * Post [input] in call order, run the port off the main thread, then act on what it asks. The kernel owns the jobs,
     * their order, the session revival and the rollbacks; this only moves bytes and paints.
     */
    private fun post(input: KernelClientIn, label: String) {{
        viewModelScope.launch {{
            val k = kernel
            if (k == null) {{
                android.util.Log.e("Orbital", "post before kernel ready: $label")
                return@launch
            }}
            val number = try {{
                k.post(input)
            }} catch (failure: KernelWireException) {{
                android.util.Log.e("Orbital", "post refused: $label: ${{failure.message}}")
                _notifications.emit("Event failed ($label): ${{failure.message}}")
                return@launch
            }}
            posted[number] = label
            runAndDrain(k)
        }}
    }}

    private suspend fun runAndDrain(k: OrbitalKernel) {{
        val outs = try {{
            withContext(Dispatchers.Default) {{
                k.run(android.os.SystemClock.uptimeMillis())
                k.take()
            }}
        }} catch (failure: KernelWireException) {{
            android.util.Log.e("Orbital", "the port's outs were not read: ${{failure.message}}")
            _notifications.emit(failure.message ?: "the port's outs were not read")
            return
        }}
        outs.forEach {{ act(k, it) }}
    }}

    /** One thing the port asks: raw HTTP for `register` and `post`, paint for `local` and `done`, one timer for `nextWake`. */
    private suspend fun act(k: OrbitalKernel, out: KernelClientOut) {{
        when (out) {{
            is KernelClientOut.Register -> viewModelScope.launch {{
                val file = programFile ?: return@launch
                val answer = withContext(Dispatchers.IO) {{ api.register(file) }}.toLegAnswer()
                post(KernelClientIn.Registered(answer), "register")
            }}
            is KernelClientOut.Post -> viewModelScope.launch {{
                val answer = withContext(Dispatchers.IO) {{ api.postServerLegAnswer(out.orbital, out.leg) }}.toLegAnswer()
                post(KernelClientIn.Answer(out.ask, answer), "answer ${{out.ask}} (${{out.orbital}}/${{out.leg.event}})")
            }}
            is KernelClientOut.Local -> {{
                out.responses.forEach {{ foldResponse(it) }}
                raiseAwaiting(out.input, out.awaiting.flatMap {{ AwaitRenders.matching(it) }})
            }}
            is KernelClientOut.Mounted -> {{
                out.seeds.forEach {{ foldResponse(it.response) }}
                raiseAwaiting(out.input, out.awaiting.flatMap {{ AwaitRenders.matching(it) }})
            }}
            is KernelClientOut.Awaiting -> raiseAwaiting(out.input, out.awaiting.flatMap {{ AwaitRenders.matching(it) }})
            is KernelClientOut.Entered -> {{
                if (out.left.isNotEmpty()) android.util.Log.i("Orbital", "left the page: ${{out.left.joinToString()}}")
                if (out.seeds.isNotEmpty()) post(KernelClientIn.Mount(seeds = out.seeds), "mount entered")
            }}
            is KernelClientOut.Folded -> foldResponse(out.response)
            is KernelClientOut.Done -> {{
                val label = posted.remove(out.input) ?: "input ${{out.input}}"
                out.responses.forEach {{ foldResponse(it) }}
                out.rejections.forEach {{ rejection ->
                    android.util.Log.w("Orbital", "$label: ${{rejection.code}} trait=${{rejection.trait}} event=${{rejection.event}} from=${{rejection.from}}")
                }}
                clearAwaiting(out.input)
            }}
            is KernelClientOut.Failed -> {{
                val label = posted.remove(out.input) ?: "input ${{out.input}}"
                val where = out.orbital?.let {{ " on $it" }}.orEmpty()
                clearAwaiting(out.input)
                android.util.Log.e("Orbital", "failed: $label$where: ${{out.message}}")
                _notifications.emit("Event failed ($label$where): ${{out.message}}")
            }}
            is KernelClientOut.KeepIdentity -> kept.edit().apply {{
                val identity = out.identity
                if (identity == null) remove(KEPT_IDENTITY) else putString(KEPT_IDENTITY, keptJson.encodeToString(KernelFrameIdentity.serializer(), identity))
            }}.apply()
            is KernelClientOut.KeepLocale -> kept.edit().apply {{
                val locale = out.locale
                if (locale == null) remove(KEPT_LOCALE) else putString(KEPT_LOCALE, locale)
            }}.apply()
            is KernelClientOut.OpenFeed -> openFeed(out.since)
            is KernelClientOut.CloseFeed -> {{
                feedStream?.cancel()
                feedStream = null
            }}
            is KernelClientOut.NextWake -> {{
                wake?.cancel()
                wake = out.inMs?.let {{ delayMs ->
                    viewModelScope.launch {{
                        delay(delayMs)
                        post(KernelClientIn.Wake, "wake")
                    }}
                }}
            }}
        }}
    }}

    /** What the kernel asked to keep from an earlier start (`keepIdentity`/`keepLocale`), in the app's private store. */
    private val kept by lazy {{ getApplication<Application>().getSharedPreferences(KEPT_STORE, android.content.Context.MODE_PRIVATE) }}
    private val keptJson = Json {{ ignoreUnknownKeys = true }}

    /** Hand the kernel what it kept at the last start; it takes them only while no server frame set them. */
    private fun postKept() {{
        val identity = kept.getString(KEPT_IDENTITY, null)?.let {{ raw ->
            runCatching {{ keptJson.decodeFromString(KernelFrameIdentity.serializer(), raw) }}
                .onFailure {{ android.util.Log.e("Orbital", "the kept identity is not a KernelFrameIdentity: ${{it.message}}") }}
                .getOrNull()
        }}
        val locale = kept.getString(KEPT_LOCALE, null)
        if (identity != null || locale != null) post(KernelClientIn.Kept(identity, locale), "kept")
    }}

    /** Open the stream the port asked for and post what it reports, raw; the port reads, dedupes and reopens it. */
    private fun openFeed(since: String?) {{
        feedStream?.cancel()
        feedStream = null
        viewModelScope.launch {{
            val ticket = withContext(Dispatchers.IO) {{ api.mintFeedTicket(clientId) }}.getOrElse {{ e ->
                android.util.Log.e("Orbital", "live feed ticket failed: ${{e.message}}")
                post(KernelClientIn.FeedClosed(refused = true), "feed closed")
                return@launch
            }}
            feedStream = api.openFeed(clientId, ticket, since, object : LiveFeedListener {{
                override fun opened() {{ viewModelScope.launch {{ post(KernelClientIn.FeedOpened, "feed opened") }} }}
                override fun frame(id: String?, data: String) {{ viewModelScope.launch {{ post(KernelClientIn.FeedFrame(id, data), "feed frame ${{id.orEmpty()}}") }} }}
                override fun closed(refused: Boolean) {{ viewModelScope.launch {{ post(KernelClientIn.FeedClosed(refused), "feed closed") }} }}
            }})
        }}
    }}

    private fun Result<OrbitalAnswer>.toLegAnswer(): KernelLegAnswer = fold(
        onSuccess = {{ KernelLegAnswer.Answered(it.status, it.body) }},
        onFailure = {{ KernelLegAnswer.Unreachable(it.message ?: it.toString()) }},
    )

    /** Raise `predicted` once input [input]'s legs outlast the theme's busy delay (never when the theme turns the awaiting skeleton off); an input that later awaits more adds to what it raised. */
    private fun raiseAwaiting(input: Long, predicted: List<AwaitRender>) {{
        val motion = AlmadarTheme.resolve(themeTokens, themeMode, AlmadarTheme.fallback).motion
        if (!motion.awaitingSkeleton || predicted.isEmpty()) return
        awaitingPending += input
        viewModelScope.launch {{
            delay(motion.busyDelayMs.toLong())
            if (input !in awaitingPending) return@launch
            awaitingRaised[input] = awaitingRaised[input].orEmpty() + predicted
            predicted.forEach {{ render ->
                if (framesTrait(render)) _awaitingMain.value = _awaitingMain.value + (render.trait to render)
                else _awaitingSlots.value = _awaitingSlots.value + (render.slot to render)
            }}
        }}
    }}

    /** Input [input] settled or failed: clear the skeletons it raised. */
    private fun clearAwaiting(input: Long) {{
        awaitingPending -= input
        awaitingRaised.remove(input)?.forEach {{ render ->
            if (framesTrait(render)) _awaitingMain.value = _awaitingMain.value - render.trait
            else _awaitingSlots.value = _awaitingSlots.value - render.slot
        }}
    }}

    /** A `main` render, or any render of an embedded trait (its host's frame), stands in as the
     *  trait's content; any other slot's stands in that slot. */
    private fun framesTrait(render: AwaitRender): Boolean = render.slot == "main" || render.trait in EMBEDDED_TRAITS

    private fun skeletonNode(render: AwaitRender): JsonElement =
        JsonObject(mapOf("type" to JsonPrimitive("skeleton"), "spec" to render.skeleton))

    private fun errorStateNode(message: String): JsonElement =
        JsonObject(mapOf("type" to JsonPrimitive("error-state"), "message" to JsonPrimitive(message)))

    /** The app left the foreground: the tick clock stops (ticks and their phase kept) and the page is away. */
    fun framePause() {{
        post(KernelClientIn.Pause, "pause")
        post(KernelClientIn.Presence(away = true), "away")
    }}

    /** The app is back: the clock restarts (the paused span never counted) and the page is present again. */
    fun frameResume() {{
        post(KernelClientIn.Resume, "resume")
        post(KernelClientIn.Presence(away = false), "present")
    }}

    /**
     * Fold a [KernelEventResponse] into view-model
     * state: merge `states`, land `data` and the `frames` delta, and route every
     * `clientEffectsByTrait` entry's `effect` through [effectHandlers]
     * attributed by its own `traitName`. A `success = false` response surfaces
     * `error`/`guardFailed` as a notification — read for the message only,
     * never as the success/failure switch (`success` already is that).
     */
    private suspend fun foldResponse(response: KernelEventResponse) {{
        if (response.states.isNotEmpty()) {{
            _states.value = _states.value + response.states
        }}
        response.data?.let {{ data -> _entityData.value = _entityData.value + data }}
        response.frames?.let {{ delta ->
            if (frameView.apply(delta) == KernelFrameApply.GAP) {{
                kernel?.let {{ k ->
                    try {{
                        frameView.apply(k.framesSince(frameView.version))
                    }} catch (failure: KernelWireException) {{
                        _notifications.emit(failure.message ?: "frames resync failed")
                    }}
                }}
            }}
            _fields.value = frameView.frames
        }}
        response.clientEffectsByTrait.orEmpty().forEach {{ entry ->
            effectHandlers.apply(entry.effect, entry.traitName)
        }}
        if (!response.success) {{
            _notifications.emit(response.error ?: response.guardFailed ?: "Event failed")
        }}
        _paintGeneration.value += 1
    }}

    companion object {{
        /** The event a renderer emits for a `navigatesTo` action or a nav item; `SlotContent` routes it to [navigate] before kernel dispatch. */
        const val NAVIGATE_EVENT = "NAVIGATE"
        /** The host's own sign-in route (`HOST_SIGN_IN_ROUTE`): no page declares it, the NavHost renders `OrbitalSignInScreen`. */
        const val HOST_SIGN_IN_ROUTE = "{host_sign_in_route}"
        private const val RESOLVED_SCHEMA_ASSET = "resolved_schema.json"
        private const val KEPT_STORE = "orbital.kept"
        private const val KEPT_IDENTITY = "identity"
        private const val KEPT_LOCALE = "locale"
        private const val LANGUAGE_ASSET = "language.json"
        private const val BASE_URL = "{base_url}"
        private val INITIAL_STATES: Map<String, String> = {initial_states}
        private val TRAITS_WITH_INIT: Set<String> = {traits_with_init}
        private val GATED_PAGE_TRAITS: Map<String, List<String>> = {gated_page_traits}
        /** Traits embedded via `@trait.X` by a sibling: indexed in `traitContent` for the splice, never a `main` owner. */
        private val EMBEDDED_TRAITS: Set<String> = {embedded_traits}
    }}
}}

/**
 * The trait name in a `@trait.X`[.slot] leaf — the prefix up to the next
 * `.`, mirroring `orbital_core::ir::OirBindingRoot::Trait`
 * (`orbital-client`'s `recurse.rs::trait_ref_name`).
 */
fun traitRefName(s: String): String? {{
    if (!s.startsWith("@trait.")) return null
    val rest = s.removePrefix("@trait.")
    val dot = rest.indexOf('.')
    val name = if (dot >= 0) rest.substring(0, dot) else rest
    return name.ifEmpty {{ null }}
}}

/**
 * Resolve every `@trait.X` leaf in `node` against `traitContent` — the
 * mirror of `orbital-client`'s `recurse.rs::child_patterns` +
 * `helpers.rs::render_children`; Compose's generated renderers recurse
 * blindly through `children` (an unspliced ref would render as literal
 * text), so this must run before content reaches `CorePatternRegistry`. A
 * `children`-array ref that fails to resolve is dropped; any other prop's
 * ref becomes null. Every "type" node is stamped with the nearest
 * ancestor's source trait (its own if already present); a trait already on
 * the splice stack is dropped (cycle guard).
 */
fun spliceContent(
    node: JsonElement,
    traitContent: Map<String, JsonElement>,
    ambientSource: String,
    seen: Set<String> = emptySet()
): JsonElement = when (node) {{
    is JsonObject -> {{
        val hasType = node.containsKey("type")
        val own = if (hasType) {{
            (node["sourceTrait"] as? JsonPrimitive)?.contentOrNull ?: ambientSource
        }} else {{
            ambientSource
        }}
        val out = LinkedHashMap<String, JsonElement>()
        for ((key, value) in node) {{
            if (key == "sourceTrait") continue
            out[key] = if (key == "children") {{
                spliceChildren(value, traitContent, own, seen)
            }} else {{
                spliceProp(value, traitContent, own, seen)
            }}
        }}
        if (hasType) out["sourceTrait"] = JsonPrimitive(own)
        JsonObject(out)
    }}
    is JsonArray -> JsonArray(node.map {{ spliceProp(it, traitContent, ambientSource, seen) }})
    else -> node
}}

private fun spliceChildren(
    value: JsonElement,
    traitContent: Map<String, JsonElement>,
    ambientSource: String,
    seen: Set<String>
): JsonElement {{
    val arr = value as? JsonArray
        ?: return spliceProp(value, traitContent, ambientSource, seen).takeIf {{ it !is JsonNull }} ?: JsonArray(emptyList())
    val out = mutableListOf<JsonElement>()
    for (child in arr) {{
        if (child is JsonNull) continue
        val ref = (child as? JsonPrimitive)?.takeIf {{ it.isString }}?.let {{ traitRefName(it.content) }}
        if (ref != null) {{
            if (ref in seen) continue
            val refContent = traitContent[ref] ?: continue
            out.add(spliceContent(refContent, traitContent, ref, seen + ref))
        }} else {{
            out.add(spliceContent(child, traitContent, ambientSource, seen))
        }}
    }}
    return JsonArray(out)
}}

private fun spliceProp(
    value: JsonElement,
    traitContent: Map<String, JsonElement>,
    ambientSource: String,
    seen: Set<String>
): JsonElement {{
    if (value is JsonPrimitive && value.isString) {{
        val ref = traitRefName(value.content)
        if (ref != null) {{
            if (ref in seen) return JsonNull
            val refContent = traitContent[ref] ?: return JsonNull
            return spliceContent(refContent, traitContent, ref, seen + ref)
        }}
        return value
    }}
    return spliceContent(value, traitContent, ambientSource, seen)
}}
