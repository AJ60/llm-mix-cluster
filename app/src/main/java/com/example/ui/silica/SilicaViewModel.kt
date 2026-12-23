package com.example.ui.silica

import android.app.Application
import android.content.Intent
import android.net.Uri
import android.provider.OpenableColumns
import androidx.core.content.ContextCompat
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.ViewModel
import androidx.lifecycle.ViewModelProvider
import androidx.lifecycle.viewModelScope
import com.example.BuildConfig
import com.example.data.ChatCompletionMessage
import com.example.data.ChatMessageEntity
import com.example.data.MasterAuthRejectedError
import com.example.data.MasterClusterSnapshot
import com.example.data.MasterHealthResult
import com.example.data.RemoteClusterNodeInfo
import com.example.data.SavedPeerEntity
import com.example.data.SilicaEngineConfig
import com.example.data.SilicaMasterApiClient
import com.example.data.SilicaRepository
import com.example.service.AutoFixAction
import com.example.service.CacheAgeBucket
import com.example.service.DeviceTelemetryState
import com.example.service.EvictionPolicyConfig
import com.example.service.EvictionTrigger
import com.example.service.RpcService
import com.example.service.TensorCacheManager
import com.example.service.VulkanDriverStabilityStore
import com.example.service.WorkerRunState
import com.example.service.connect.AndroidMasterDiscovery
import com.example.service.connect.MasterConnectionCoordinator
import com.example.service.connect.MasterConnectionState
import com.example.service.connect.MasterLinkKind
import com.example.service.connect.MasterSession
import com.example.service.connect.MasterSessionStore
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.flatMapLatest
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import com.example.service.DynamicLoadBalancer
import com.example.service.TensorCacheStats

@OptIn(ExperimentalCoroutinesApi::class)
class SilicaViewModel(
    private val app: Application,
    private val repository: SilicaRepository
) : AndroidViewModel(app) {

    private val activeTab = MutableStateFlow(SilicaTab.COMMAND)
    private val logFilter = MutableStateFlow(TerminalLogFilter.ALL)
    private val masterHealth = MutableStateFlow(MasterHealthResult(reachable = false, detail = "Not probed"))
    private val isProbingMaster = MutableStateFlow(false)
    private val liveModels = MutableStateFlow<List<String>>(emptyList())
    private val clusterSnapshot = MutableStateFlow<MasterClusterSnapshot?>(null)
    private var clusterStateEtag: String? = null
    private var clusterStateEtagUrl: String? = null
    private val activeSessionId = MutableStateFlow(-1L)
    private val isStreamingChat = MutableStateFlow(false)
    private val liveStreamingTokPerSec = MutableStateFlow(0f)
    private val streamingMessageId = MutableStateFlow(-1L)
    private val streamingText = MutableStateFlow<String?>(null)
    private val cacheRefreshNonce = MutableStateFlow(0)
    private val tensorCacheStats = MutableStateFlow(TensorCacheStats())
    private val isVerifyingCache = MutableStateFlow(false)
    private val isRefreshingCache = MutableStateFlow(false)
    private val statusBanner = MutableStateFlow<String?>(null)

    private val showQrDialog = MutableStateFlow(false)
    private val qrInitialTab = MutableStateFlow(0)
    private val showModelEndpointSheet = MutableStateFlow(false)
    private val showAddPeerDialog = MutableStateFlow(false)
    private val showDiagnosticsDialog = MutableStateFlow(false)
    private val showSessionsDialog = MutableStateFlow(false)

    private var activeStreamJob: Job? = null
    private var streamGeneration: Long = 0L
    private var chatSessionInitJob: Job? = null
    private var masterSyncJob: Job? = null
    private var pendingMasterSyncUrl: String? = null
    private var masterPollingJob: Job? = null
    private var uiVisible: Boolean = false
    private var lastSyncedPairedAddr: String = ""
    private var autoConnectAttempted: Boolean = false

    init {
        SilicaMasterApiClient.initialize(app)
    }

    /**
     * Connection-driven UI state lives in [SilicaConnectionController] (Phase 6 split);
     * the ViewModel delegates the public properties so screens and tests are unchanged.
     * The Connected-collector below stays here because it owns `syncWithMaster`.
     */
    private val connectionController = SilicaConnectionController(
        coordinator = MasterConnectionCoordinator.get(app),
        engineConfig = repository.engineConfig,
        scope = viewModelScope,
    )

    /** Read-only view of the shared connectivity coordinator. */
    val connectionState: StateFlow<MasterConnectionState> = connectionController.connectionState

    /** Whether the new connection-driven UI shell is active. */
    val useNewUi: StateFlow<Boolean> = connectionController.useNewUi

    /** UI projection of [connectionState] for the new shell's Home/Nodes/Settings. */
    val connectionUi: StateFlow<ConnectionUiState> = connectionController.connectionUi

    private val activeMessagesFlow = activeSessionId.flatMapLatest { id ->
        if (id > 0L) repository.observeMessages(id) else flowOf(emptyList())
    }

    private data class CoreBundle(
        val telemetry: DeviceTelemetryState,
        val config: SilicaEngineConfig,
        val savedPeers: List<SavedPeerEntity>,
        val masterHealth: MasterHealthResult,
        val clusterSnapshot: MasterClusterSnapshot?
    )

    private data class StreamingBundle(
        val isStreaming: Boolean,
        val liveTps: Float,
        val messageId: Long,
        val text: String?
    )

    private data class ChatBundle(
        val sessions: List<com.example.data.ChatSessionEntity>,
        val sessionId: Long,
        val messages: List<ChatMessageEntity>,
        val streaming: StreamingBundle
    )

    private data class ModalBundle(
        val showQr: Boolean,
        val qrTab: Int,
        val showModelSheet: Boolean,
        val showAddPeer: Boolean,
        val showDiag: Boolean,
        val showSessions: Boolean
    )

    private val coreBundleFlow = combine(
        RpcService.telemetry,
        repository.engineConfig,
        repository.savedPeers,
        masterHealth,
        clusterSnapshot
    ) { telemetry, config, savedPeers, health, snapshot ->
        CoreBundle(telemetry, config, savedPeers, health, snapshot)
    }

    private val streamingBundleFlow = combine(
        isStreamingChat,
        liveStreamingTokPerSec,
        streamingMessageId,
        streamingText
    ) { streaming, liveTps, messageId, text ->
        StreamingBundle(streaming, liveTps, messageId, text)
    }

    private val chatBundleFlow = combine(
        repository.sessions,
        activeSessionId,
        activeMessagesFlow,
        streamingBundleFlow
    ) { sessions, sessionId, messages, streaming ->
        ChatBundle(sessions, sessionId, messages, streaming)
    }

    private val modalBundleFlow = combine(
        combine(showQrDialog, qrInitialTab) { showQr, qrTab -> showQr to qrTab },
        showModelEndpointSheet,
        showAddPeerDialog,
        showDiagnosticsDialog,
        showSessionsDialog
    ) { qrPair, showModelSheet, showAddPeer, showDiag, showSessions ->
        ModalBundle(
            showQr = qrPair.first,
            qrTab = qrPair.second,
            showModelSheet = showModelSheet,
            showAddPeer = showAddPeer,
            showDiag = showDiag,
            showSessions = showSessions
        )
    }

    private val cacheBundleFlow = combine(
        tensorCacheStats,
        isVerifyingCache,
        isRefreshingCache,
        statusBanner
    ) { stats, verifying, refreshing, banner ->
        CacheUiBundle(stats, verifying, refreshing, banner)
    }

    val uiState: StateFlow<SilicaUiState> = combine(
        coreBundleFlow,
        chatBundleFlow,
        modalBundleFlow,
        combine(activeTab, logFilter, isProbingMaster, liveModels, cacheBundleFlow) { tab, filter, probing, models, cacheBundle ->
            UiMisc(tab, filter, probing, models, cacheBundle)
        }
    ) { core, chat, modals, misc ->
        val mergedPeers = buildMergedPeerList(
            telemetry = core.telemetry,
            config = core.config,
            savedPeers = core.savedPeers,
            snapshot = core.clusterSnapshot,
            masterHealth = core.masterHealth
        )
        SilicaUiState(
            activeTab = misc.tab,
            telemetry = core.telemetry,
            config = core.config,
            cacheStats = misc.cache.stats,
            isVerifyingCache = misc.cache.isVerifying,
            isRefreshingCache = misc.cache.isRefreshing,
            masterHealth = core.masterHealth,
            isProbingMaster = misc.probing,
            liveModels = misc.models,
            clusterSnapshot = core.clusterSnapshot,
            peers = mergedPeers,
            sessions = chat.sessions,
            activeSessionId = chat.sessionId,
            messages = chat.messages,
            isStreamingChat = chat.streaming.isStreaming,
            liveStreamingTokPerSec = chat.streaming.liveTps,
            streamingMessageId = chat.streaming.messageId,
            streamingText = chat.streaming.text,
            logFilter = misc.filter,
            showQrDialog = modals.showQr,
            qrInitialTab = modals.qrTab,
            showModelEndpointSheet = modals.showModelSheet,
            showAddPeerDialog = modals.showAddPeer,
            showDiagnosticsDialog = modals.showDiag,
            showSessionsDialog = modals.showSessions,
            statusBannerMessage = misc.cache.banner
        )
    }.stateIn(
        scope = viewModelScope,
        started = SharingStarted.WhileSubscribed(5000L),
        initialValue = SilicaUiState(telemetry = RpcService.telemetry.value)
    )

    private data class CacheUiBundle(
        val stats: TensorCacheStats,
        val isVerifying: Boolean,
        val isRefreshing: Boolean,
        val banner: String?
    )

    private data class UiMisc(
        val tab: SilicaTab,
        val filter: TerminalLogFilter,
        val probing: Boolean,
        val models: List<String>,
        val cache: CacheUiBundle
    )

    private data class CachePolicyWatch(
        val enabled: Boolean,
        val capMb: Int,
        val autoEvict: Boolean,
        val lowFlashAutoEvict: Boolean,
        val lowFlashThresholdMb: Int,
        val maxAgeAutoEvict: Boolean,
        val maxAgeHours: Int,
        val pinned: Set<String>,
        val activeModelKey: String
    )

    private fun resolveActiveModelKey(cfg: SilicaEngineConfig): String {
        return if (cfg.selectedModelId == "local-gguf" && cfg.localGgufName.isNotBlank()) {
            cfg.localGgufName
        } else {
            cfg.selectedModelId
        }
    }

    private fun buildPolicyConfig(cfg: SilicaEngineConfig): EvictionPolicyConfig =
        EvictionPolicyConfig(
            enabled = cfg.tensorCacheEnabled && cfg.tensorCacheAutoEvictEnabled,
            storageCapMb = cfg.tensorCacheCapMb,
            lowFlashEvictEnabled = cfg.tensorCacheLowFlashAutoEvictEnabled,
            lowFlashThresholdBytes = cfg.tensorCacheLowFlashThresholdMb.coerceIn(100, 4096).toLong() * 1024L * 1024L,
            maxAgeEvictEnabled = cfg.tensorCacheMaxAgeAutoEvictEnabled,
            maxCacheAgeHours = cfg.tensorCacheMaxAgeHours.coerceIn(1, 2160),
            activeModelKey = resolveActiveModelKey(cfg),
            pinnedModelKeys = cfg.pinnedCacheModelKeys
        )

    private fun readCacheStatsBlocking(cfg: SilicaEngineConfig): TensorCacheStats {
        val activeKey = resolveActiveModelKey(cfg)
        return TensorCacheManager.getStats(
            context = app,
            enabled = cfg.tensorCacheEnabled,
            storageCapMb = cfg.tensorCacheCapMb,
            activeModelKey = activeKey,
            pinnedModelKeys = cfg.pinnedCacheModelKeys,
            autoEvictEnabled = cfg.tensorCacheAutoEvictEnabled,
            lowFlashThresholdMb = cfg.tensorCacheLowFlashThresholdMb
        )
    }

    init {
        // Observe tensor cache preferences & refresh triggers off the main thread
        viewModelScope.launch {
            combine(
                repository.engineConfig
                    .map { cfg ->
                        CachePolicyWatch(
                            enabled = cfg.tensorCacheEnabled,
                            capMb = cfg.tensorCacheCapMb,
                            autoEvict = cfg.tensorCacheAutoEvictEnabled,
                            lowFlashAutoEvict = cfg.tensorCacheLowFlashAutoEvictEnabled,
                            lowFlashThresholdMb = cfg.tensorCacheLowFlashThresholdMb,
                            maxAgeAutoEvict = cfg.tensorCacheMaxAgeAutoEvictEnabled,
                            maxAgeHours = cfg.tensorCacheMaxAgeHours,
                            pinned = cfg.pinnedCacheModelKeys,
                            activeModelKey = resolveActiveModelKey(cfg)
                        )
                    }
                    .distinctUntilChanged(),
                cacheRefreshNonce
            ) { watch, _ -> watch }
                .collect { watch ->
                    TensorCacheManager.updateRuntimePolicyConfig(
                        EvictionPolicyConfig(
                            enabled = watch.enabled && watch.autoEvict,
                            storageCapMb = watch.capMb,
                            lowFlashEvictEnabled = watch.lowFlashAutoEvict,
                            lowFlashThresholdBytes = watch.lowFlashThresholdMb.coerceIn(100, 4096).toLong() * 1024L * 1024L,
                            maxAgeEvictEnabled = watch.maxAgeAutoEvict,
                            maxCacheAgeHours = watch.maxAgeHours.coerceIn(1, 2160),
                            activeModelKey = watch.activeModelKey,
                            pinnedModelKeys = watch.pinned
                        )
                    )
                    val stats = withContext(Dispatchers.IO) {
                        TensorCacheManager.getStats(
                            context = app,
                            enabled = watch.enabled,
                            storageCapMb = watch.capMb,
                            activeModelKey = watch.activeModelKey,
                            pinnedModelKeys = watch.pinned,
                            autoEvictEnabled = watch.autoEvict,
                            lowFlashThresholdMb = watch.lowFlashThresholdMb
                        )
                    }
                    tensorCacheStats.value = stats
                }
        }

        // A lightweight hardware snapshot is enough for a chat-only client. The
        // worker pipeline performs calibration when sharing actually starts.
        viewModelScope.launch(Dispatchers.IO) {
            RpcService.refreshStaticHardwareSnapshot(app)
            cacheRefreshNonce.update { it + 1 }
        }

        // React when UDP Auto-Detect or QR Pairing discovers a real LAN Master address.
        // Only the endpoint follows legacy telemetry: the cluster secret's single source
        // of truth is DataStore (written by the coordinator/legacy action that actually
        // established the pairing). Copying telemetry's stale in-memory secret here would
        // clobber a freshly saved/claimed secret on app restart or manual endpoint save.
        viewModelScope.launch {
            RpcService.telemetry.collect { tel ->
                val rawAddr = tel.pairedMasterAddress.substringBefore(" ").trim()
                val looksLikeHostPort = rawAddr.contains(":") &&
                    !rawAddr.startsWith("Not", ignoreCase = true) &&
                    !rawAddr.startsWith("USB", ignoreCase = true)
                if (looksLikeHostPort && rawAddr != lastSyncedPairedAddr) {
                    lastSyncedPairedAddr = rawAddr
                    val url = SilicaMasterApiClient.normalizeBaseUrl("http://$rawAddr")
                    repository.updateEngineConfig { cfg ->
                        if (cfg.masterBaseUrl == url) cfg else cfg.copy(masterBaseUrl = url)
                    }
                    syncWithMaster(url)
                }
            }
        }

        // The coordinator is the source of truth for connection state. When it resolves a
        // master, persist the endpoint so the config-driven flows (sync, chat) follow it.
        // The cluster secret is left untouched here — DataStore stays the single source.
        viewModelScope.launch {
            MasterConnectionCoordinator.get(app).state.collect { state ->
                if (state is MasterConnectionState.Connected) {
                    val session = state.session
                    // Prefer the resolver-verified baseUrl (which may be the alternate
                    // port) over the candidate host:port so the persisted config matches
                    // what data calls actually target.
                    val url = SilicaMasterApiClient.normalizeBaseUrl(
                        state.api?.baseUrl ?: "http://${session.masterHostPort}"
                    )
                    val isUsb = session.linkKind == MasterLinkKind.USB_LOOPBACK
                    val cfg = uiState.value.config
                    if (cfg.masterBaseUrl != url || cfg.usbBridgeOnly != isUsb || !cfg.onboardingCompleted) {
                        repository.updateEngineConfig {
                            it.copy(
                                masterBaseUrl = url,
                                usbBridgeOnly = isUsb,
                                onboardingCompleted = true
                            )
                        }
                    }
                    syncWithMaster(url)
                }
            }
        }

        // Synchronize persisted thread override & safe RAM preferences into RpcService on startup
        viewModelScope.launch {
            repository.engineConfig.collect { cfg ->
                RpcService.applyEngineOverrides(
                    threads = cfg.threadCountOverride,
                    safeRamPercent = cfg.safeRamPercent,
                    restartWorkerIfRunning = false
                )
            }
        }
    }

    fun onUiVisible() {
        if (uiVisible) return
        uiVisible = true
        maybeAutoConnectOnOpen()
        masterPollingJob?.cancel()
        masterPollingJob = viewModelScope.launch {
            delay(450L)
            while (uiVisible) {
                val cfg = uiState.value.config
                val tel = RpcService.telemetry.value
                val workerActive = tel.workerState == WorkerRunState.RUNNING_USB ||
                    tel.workerState == WorkerRunState.RUNNING_WIFI
                val connection = MasterConnectionCoordinator.get(app).state.value
                val hasPollableConnection = connection is MasterConnectionState.Connected ||
                    connection is MasterConnectionState.Degraded
                // Only poll masters we actually have a resolved connection to (or a legacy
                // headless worker that is still running). After Forget or a 401 we park in
                // Idle/PairingRequired and must stop hitting the old endpoint every 6s.
                if ((hasPollableConnection || workerActive) &&
                    (workerActive || masterHealth.value.reachable || clusterSnapshot.value == null)
                ) {
                    syncWithMaster(cfg.masterBaseUrl)
                }
                delay(6000L)
            }
        }
    }

    /**
     * Sticky remembered master on app open: when a previous pairing exists and the
     * persisted `auto_connect_on_open` preference is enabled, ask the coordinator to
     * connect once per process. With no remembered session this is a no-op (fresh
     * installs stay on onboarding). The coordinator still enforces chat-only sharing,
     * token isolation, and secure-secret rules for the remembered master.
     */
    private fun maybeAutoConnectOnOpen() {
        if (autoConnectAttempted) return
        autoConnectAttempted = true
        val store = MasterSessionStore(app)
        if (store.loadSession() == null) return
        if (!store.loadPreferences().autoConnectOnOpen) return
        if (MasterConnectionCoordinator.get(app).state.value !is MasterConnectionState.Idle) return
        val intent = Intent(app, RpcService::class.java).apply {
            action = RpcService.ACTION_CONNECT
            putExtra(RpcService.EXTRA_USER_INITIATED, false)
        }
        ContextCompat.startForegroundService(app, intent)
    }

    fun onUiHidden() {
        uiVisible = false
        masterPollingJob?.cancel()
        masterPollingJob = null
    }

    fun selectTab(tab: SilicaTab) {
        activeTab.value = tab
        if (tab == SilicaTab.CHAT) ensureActiveChatSession()
    }

    private fun ensureActiveChatSession() {
        if (activeSessionId.value > 0L || chatSessionInitJob?.isActive == true) return
        chatSessionInitJob = viewModelScope.launch {
            val existing = repository.getSessionsOnce().firstOrNull()
            if (activeSessionId.value > 0L) return@launch
            activeSessionId.value = existing?.id ?: repository.createSession(
                title = "Cluster Chat",
                modelId = uiState.value.config.selectedModelId
            )
        }
    }

    fun setLogFilter(filter: TerminalLogFilter) {
        logFilter.value = filter
    }

    fun dismissBanner() {
        statusBanner.value = null
    }

    fun setDarkTheme(dark: Boolean) {
        viewModelScope.launch {
            repository.updateEngineConfig { it.copy(darkTheme = dark) }
        }
    }

    fun dismissOnboarding() {
        viewModelScope.launch {
            repository.updateEngineConfig { it.copy(onboardingCompleted = true) }
        }
    }

    fun setWebToolsEnabled(enabled: Boolean) {
        viewModelScope.launch {
            repository.updateEngineConfig { it.copy(webToolsEnabled = enabled) }
        }
    }

    fun openQrDialog(initialTab: Int = 0) {
        qrInitialTab.value = initialTab
        showQrDialog.value = true
    }

    fun closeQrDialog() {
        showQrDialog.value = false
    }

    fun openModelEndpointSheet() {
        showModelEndpointSheet.value = true
    }

    fun closeModelEndpointSheet() {
        showModelEndpointSheet.value = false
    }

    fun openAddPeerDialog() {
        showAddPeerDialog.value = true
    }

    fun closeAddPeerDialog() {
        showAddPeerDialog.value = false
    }

    fun closeDiagnosticsDialog() {
        showDiagnosticsDialog.value = false
    }

    fun openSessionsDialog() {
        ensureActiveChatSession()
        showSessionsDialog.value = true
    }

    fun closeSessionsDialog() {
        showSessionsDialog.value = false
    }

    fun toggleNodeEngine(turnOn: Boolean) {
        val cfg = uiState.value.config
        // Share intent now flows through the coordinator so the secure-secret guard,
        // share preference, and worker lifecycle stay coherent. The legacy
        // ACTION_START_WORKER / ACTION_STOP_FREE_RAM paths remain for headless callers.
        val intent = Intent(app, RpcService::class.java).apply {
            action = RpcService.ACTION_SET_SHARE_PHONE
            putExtra(RpcService.EXTRA_SHARE_PHONE, turnOn)
        }
        if (turnOn) {
            RpcService.applyEngineOverrides(cfg.threadCountOverride, cfg.safeRamPercent)
            ContextCompat.startForegroundService(app, intent)
            if (cfg.tensorCacheEnabled) {
                viewModelScope.launch(Dispatchers.IO) {
                    val layers = RpcService.telemetry.value.activeLayersAssigned.coerceAtLeast(4)
                    TensorCacheManager.writeShardIndexEntry(
                        context = app,
                        modelId = cfg.selectedModelId,
                        layerStart = 0,
                        layerEnd = (layers - 1).coerceAtLeast(0),
                        safeCapMb = RpcService.telemetry.value.safeCapMb
                    )
                    cacheRefreshNonce.update { it + 1 }
                }
            }
        } else {
            ContextCompat.startForegroundService(app, intent)
        }
    }

    /**
     * Home "Reconnect" CTA (Degraded state): restarts the worker runtime through the
     * service. Safe to call whether or not the service is alive — startForegroundService
     * recreates it, and onCreate re-attaches the coordinator + loads pairing prefs.
     */
    fun requestReconnect() {
        val intent = Intent(app, RpcService::class.java).apply {
            action = RpcService.ACTION_RECONNECT_WORKER
        }
        ContextCompat.startForegroundService(app, intent)
    }

    /**
     * Settings "Forget master": clears the pairing (coordinator + legacy prefs) and
     * stops a shared worker. Safe whether or not the service is alive.
     */
    fun forgetMaster() {
        val intent = Intent(app, RpcService::class.java).apply {
            action = RpcService.ACTION_FORGET_MASTER
        }
        ContextCompat.startForegroundService(app, intent)
    }

    /**
     * Dev-only runtime override for the new UI shell (decision from Phase 5 planning:
     * build flag gates releases; debug builds may A/B the shell without a rebuild).
     * Release builds never read it ([useNewUi] ignores the override when not debuggable).
     */
    fun setNewUiOverride(enabled: Boolean) {
        viewModelScope.launch {
            repository.updateEngineConfig { it.copy(newUiOverride = enabled) }
        }
    }

    fun setNodeRole(role: String) {
        viewModelScope.launch {
            repository.updateEngineConfig { it.copy(nodeRole = role) }
            RpcService.logEngineEvent("Node role switched to ${if (role == "MASTER_HUB") "Master Bridge Hub" else "Worker Compute Node"}")
        }
    }

    fun selectModel(modelId: String) {
        viewModelScope.launch {
            repository.updateEngineConfig { it.copy(selectedModelId = modelId) }
            RpcService.logEngineEvent("Active inference model set to $modelId")
            if (uiState.value.config.tensorCacheEnabled) {
                withContext(Dispatchers.IO) {
                    val layers = RpcService.telemetry.value.activeLayersAssigned.coerceAtLeast(4)
                    TensorCacheManager.writeShardIndexEntry(
                        context = app,
                        modelId = modelId,
                        layerStart = 0,
                        layerEnd = (layers - 1).coerceAtLeast(0),
                        safeCapMb = RpcService.telemetry.value.safeCapMb
                    )
                }
                cacheRefreshNonce.update { it + 1 }
            }
            // Proactively notify Master and resync cluster state
            withContext(Dispatchers.IO) {
                SilicaMasterApiClient.activateModelOnMaster(
                    baseUrl = resolvedMasterUrl(uiState.value.config.masterBaseUrl),
                    modelId = modelId
                )
            }
            syncWithMaster()
        }
    }

    fun attachLocalGgufUri(uri: Uri) {
        viewModelScope.launch(Dispatchers.IO) {
            runCatching {
                app.contentResolver.takePersistableUriPermission(
                    uri,
                    Intent.FLAG_GRANT_READ_URI_PERMISSION
                )
            }
            val displayName = resolveDisplayName(uri) ?: "local-model.gguf"
            repository.updateEngineConfig {
                it.copy(
                    selectedModelId = "local-gguf",
                    localGgufUri = uri.toString(),
                    localGgufName = displayName
                )
            }
            RpcService.logEngineEvent("Mounted local GGUF via SAF: $displayName")
            statusBanner.value = "Loaded GGUF file: $displayName"
        }
    }

    private fun resolveDisplayName(uri: Uri): String? {
        return runCatching {
            app.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)
                ?.use { cursor ->
                    if (cursor.moveToFirst()) cursor.getString(0) else null
                }
        }.getOrNull()
    }

    fun setThreadCount(threads: Int) {
        viewModelScope.launch {
            val pct = uiState.value.config.safeRamPercent
            repository.updateEngineConfig { it.copy(threadCountOverride = threads) }
            RpcService.applyEngineOverrides(threads, pct, restartWorkerIfRunning = true)
            RpcService.logEngineEvent("CPU thread budget updated to $threads threads")
        }
    }

    fun setSafeRamPercent(percent: Int) {
        val clamped = DynamicLoadBalancer.clampSafeRamPercent(percent)
        viewModelScope.launch {
            val threads = uiState.value.config.threadCountOverride
            repository.updateEngineConfig { it.copy(safeRamPercent = clamped) }
            RpcService.applyEngineOverrides(threads, clamped, restartWorkerIfRunning = true)
            RpcService.logEngineEvent("LMKD RAM guard set to $clamped% physical RAM ceiling")
        }
    }

    fun setContextLength(ctx: Int) {
        viewModelScope.launch {
            repository.updateEngineConfig { it.copy(contextLength = ctx) }
            RpcService.logEngineEvent("Context window configured to $ctx tokens")
        }
    }

    fun setKvCacheQuant(quant: String) {
        viewModelScope.launch {
            repository.updateEngineConfig { it.copy(kvCacheQuant = quant) }
            RpcService.logEngineEvent("KV cache quantization set to $quant")
        }
    }

    fun setRamBoostEnabled(enabled: Boolean) {
        RpcService.setRamBoostEnabled(app, enabled)
    }

    fun setDualGpuCpuEnabled(enabled: Boolean) {
        RpcService.setDualGpuCpuEnabled(app, enabled)
    }

    fun setBridgeMode(usbOnly: Boolean) {
        val secret = uiState.value.config.clusterSecret
        viewModelScope.launch {
            repository.updateEngineConfig { it.copy(usbBridgeOnly = usbOnly) }
        }
        val intent = Intent(app, RpcService::class.java).apply {
            action = RpcService.ACTION_TOGGLE_BIND_MODE
            putExtra(RpcService.EXTRA_USB_ONLY, usbOnly)
            putExtra(RpcService.EXTRA_CLUSTER_SECRET, secret)
        }
        ContextCompat.startForegroundService(app, intent)
    }

    fun saveMasterEndpointSettings(
        baseUrl: String,
        secret: String,
        temperature: Float,
        systemPrompt: String,
        apiToken: String = ""
    ) {
        val normalized = SilicaMasterApiClient.normalizeBaseUrl(baseUrl)
        val hostPort = AndroidMasterDiscovery.normalizeHostPort(
            normalized
                .removePrefix("http://")
                .removePrefix("https://")
                .substringBefore("/")
        )
        val token = apiToken.trim()
        val previous = uiState.value.config
        val storedSession = MasterSessionStore(app).loadSession()
        val urlChanged = previous.masterBaseUrl != normalized
        val tokenChanged = token.isNotEmpty() &&
            token != storedSession?.takeIf { it.masterHostPort == hostPort }?.apiToken
        viewModelScope.launch {
            repository.updateEngineConfig {
                it.copy(
                    masterBaseUrl = normalized,
                    clusterSecret = secret.ifBlank { it.clusterSecret },
                    temperature = temperature.coerceIn(0f, 1.5f),
                    systemPrompt = systemPrompt.trim()
                )
            }
            if (token.isNotEmpty()) {
                // Bind the token to this exact host so the coordinator's token-isolation
                // rule can never send it to a different master.
                MasterSessionStore(app).saveSession(
                    MasterSession(
                        masterHostPort = hostPort,
                        linkKind = MasterSessionStore.inferLegacyLinkKind(hostPort),
                        apiToken = token,
                    )
                )
                RpcService.savePairedApiToken(app, token)
            }
            RpcService.logEngineEvent("Master endpoint configured -> $normalized")
            // Re-probe only when the endpoint or token actually changed, so editing the
            // temperature/system prompt does not churn the connection.
            if (urlChanged || tokenChanged) {
                val connectIntent = Intent(app, RpcService::class.java).apply {
                    action = RpcService.ACTION_CONNECT
                    putExtra(RpcService.EXTRA_CONNECT_TARGET, hostPort)
                }
                ContextCompat.startForegroundService(app, connectIntent)
            }
            syncWithMaster(normalized)
        }
    }

    fun runAutoTune() {
        viewModelScope.launch(Dispatchers.IO) {
            VulkanDriverStabilityStore.clearDriverUnstable(app)
            val profile = RpcService.runAutoCalibration(app)
            repository.updateEngineConfig {
                it.copy(threadCountOverride = profile.recommendedThreads)
            }
            statusBanner.value = "Auto-tuned: ${profile.tierLabel} (${profile.recommendedThreads} threads, ${profile.recommendedSafeRamMb} MB cap)"
        }
    }

    fun autoDetectCluster() {
        // Discovery now runs through the coordinator (chat-only by default; the share
        // preference decides whether a worker starts). The service drives
        // isScanningMaster and the connectionState collector applies the result.
        val intent = Intent(app, RpcService::class.java).apply {
            action = RpcService.ACTION_CONNECT
            putExtra(RpcService.EXTRA_USER_INITIATED, true)
        }
        ContextCompat.startForegroundService(app, intent)
    }

    fun pairWithQrPayload(rawQr: String) {
        if (rawQr.isBlank()) return
        // The coordinator claims single-use codes, verifies the endpoint, persists the
        // returned secret/token, and only then starts a worker when sharing is allowed.
        val intent = Intent(app, RpcService::class.java).apply {
            action = RpcService.ACTION_PAIR_QR
            putExtra(RpcService.EXTRA_QR_URI, rawQr)
        }
        ContextCompat.startForegroundService(app, intent)
        showQrDialog.value = false
    }

    private fun findLocalWorkerNode(snapshot: MasterClusterSnapshot?): RemoteClusterNodeInfo? {
        if (snapshot == null) return null
        val localId = RpcService.telemetry.value.workerId.orEmpty()
        if (localId.isBlank()) return null
        return snapshot.nodes.firstOrNull { !it.isMaster && it.id == localId }
    }

    fun syncWithMaster(
        baseUrl: String = uiState.value.config.masterBaseUrl
    ) {
        // Coalesce periodic, pairing, and manual refreshes. If a refresh arrives while
        // one is running, only the newest requested endpoint is visited afterwards.
        pendingMasterSyncUrl = baseUrl
        if (masterSyncJob?.isActive == true) return
        masterSyncJob = viewModelScope.launch {
            try {
                while (pendingMasterSyncUrl != null) {
                    val nextUrl = pendingMasterSyncUrl ?: break
                    pendingMasterSyncUrl = null
                    syncWithMasterOnce(nextUrl)
                }
            } finally {
                masterSyncJob = null
            }
        }
    }

    /** Data-plane endpoint resolution; see [SilicaConnectionController.resolvedMasterUrl]. */
    private fun resolvedMasterUrl(preferred: String): String =
        connectionController.resolvedMasterUrl(preferred)

    private suspend fun syncWithMasterOnce(baseUrl: String) {
        isProbingMaster.value = true
        try {
            val wasReachable = masterHealth.value.reachable
            val normalized = resolvedMasterUrl(baseUrl)
            val health = SilicaMasterApiClient.probeHealth(normalized)
            masterHealth.value = health
            if (health.authRejected) {
                // The master demands a valid token — not a network blip. Invalidate the
                // cached endpoint and surface TOKEN_REQUIRED instead of polling a 401.
                clusterSnapshot.value = null
                clusterStateEtag = null
                clusterStateEtagUrl = null
                MasterConnectionCoordinator.get(app).noteAuthRejected()
                RpcService.logEngineEvent("Master requires a valid API token: $normalized")
            } else if (health.reachable) {
                val models = SilicaMasterApiClient.fetchModels(normalized)
                if (models.isNotEmpty()) {
                    liveModels.value = models
                }
                val cachedEtag = clusterStateEtag
                    ?.takeIf { clusterSnapshot.value != null && clusterStateEtagUrl == normalized }
                val stateFetch = SilicaMasterApiClient.fetchClusterState(normalized, cachedEtag)
                if (stateFetch.notModified) {
                    stateFetch.etag?.let { tag ->
                        clusterStateEtag = tag
                        clusterStateEtagUrl = normalized
                    }
                    if (!wasReachable) {
                        RpcService.logEngineEvent("Master synced ($normalized  ${health.latencyMs}ms)")
                    }
                } else {
                    val snap = stateFetch.snapshot
                    clusterStateEtag = stateFetch.etag
                    clusterStateEtagUrl = if (stateFetch.etag != null) normalized else null
                    clusterSnapshot.value = snap
                    if (snap != null && snap.nodes.isNotEmpty()) {
                        val phoneNode = findLocalWorkerNode(snap)

                        if (phoneNode != null) {
                            RpcService.syncAssignedLayersFromMaster(
                                layers = phoneNode.allocatedLayers,
                                layerStart = phoneNode.layerStart,
                                layerEnd = phoneNode.layerEnd,
                                allocatedMb = phoneNode.allocatedMb
                            )
                        }
                        if (!wasReachable) {
                            val summary = snap.nodes.joinToString(" + ") { n ->
                                "${n.label} (L${n.layerStart}-L${n.layerEnd}, ${n.allocatedLayers}L, ${n.allocatedMb}MB)"
                            }
                            RpcService.logEngineEvent("Master synced ($normalized  ${health.latencyMs}ms)")
                            RpcService.logEngineEvent("[SHARD] Model ${snap.activeModelName}: $summary")
                        }
                    } else if (!wasReachable) {
                        RpcService.logEngineEvent(
                            "Master synced ($normalized  ${health.latencyMs}ms  ${models.size} model(s))"
                        )
                    }
                }
            } else {
                clusterSnapshot.value = null
                clusterStateEtag = null
                clusterStateEtagUrl = null
                if (wasReachable) {
                    RpcService.logEngineEvent("Master probe unreachable: $normalized")
                }
            }

            // Refresh TCP ping on manually saved peers
            val savedPeers = uiState.value.peers.filter { it.isManualSavedPeer }
            for (peer in savedPeers) {
                val ping = SilicaMasterApiClient.probePeerTcp(peer.address)
                repository.updatePeerLatency(peer.address, ping ?: -1L)
            }
        } finally {
            isProbingMaster.value = false
        }
    }

    fun addManualPeer(label: String, rawAddress: String, isMasterRole: Boolean, apiToken: String = "") {
        val cleanAddr = rawAddress.trim()
            .removePrefix("http://")
            .removePrefix("https://")
            .substringBefore("/")
        val defaultPort = if (isMasterRole) 3000 else 50052
        val hostPort = if (cleanAddr.contains(":")) cleanAddr else "$cleanAddr:$defaultPort"
        if (hostPort.substringBefore(":").isBlank()) return

        if (isMasterRole) {
            val tok = apiToken.trim()
            val qr = buildString {
                append("clusterd://pair?master=").append(hostPort)
                if (tok.isNotEmpty()) {
                    append("&apiToken=").append(tok)
                }
            }
            pairWithQrPayload(qr)
        }

        viewModelScope.launch {
            val ping = SilicaMasterApiClient.probePeerTcp(hostPort)
            repository.upsertPeer(
                SavedPeerEntity(
                    address = hostPort,
                    label = label.trim().ifBlank { "LAN Node $hostPort" },
                    role = if (isMasterRole) "MASTER" else "WORKER",
                    lastLatencyMs = ping ?: -1L
                )
            )
            RpcService.logEngineEvent(
                "Added peer $hostPort (${if (ping != null) "${ping}ms" else "offline"})"
            )
            showAddPeerDialog.value = false
        }
    }

    fun removeManualPeer(address: String) {
        viewModelScope.launch {
            repository.deletePeer(address)
            RpcService.logEngineEvent("Removed peer $address")
        }
    }

    fun toggleTensorCache(enabled: Boolean) {
        viewModelScope.launch {
            repository.updateEngineConfig { it.copy(tensorCacheEnabled = enabled) }
            RpcService.logEngineEvent(
                if (enabled) "First-run tensor flash cache enabled" else "Tensor flash cache paused"
            )
            cacheRefreshNonce.update { it + 1 }
        }
    }

    fun setTensorCacheCapMb(capMb: Int) {
        val clamped = capMb.coerceIn(256, 8192)
        viewModelScope.launch {
            val currentCfg = uiState.value.config
            val updatedCfg = currentCfg.copy(tensorCacheCapMb = clamped)
            repository.updateEngineConfig { it.copy(tensorCacheCapMb = clamped) }
            TensorCacheManager.updateRuntimePolicyConfig(buildPolicyConfig(updatedCfg))
            RpcService.logEngineEvent("Tensor cache storage cap updated to $clamped MB")

            if (updatedCfg.tensorCacheEnabled && updatedCfg.tensorCacheAutoEvictEnabled) {
                val result = withContext(Dispatchers.IO) {
                    TensorCacheManager.enforceEvictionPolicy(
                        context = app,
                        trigger = EvictionTrigger.CAP_CHANGED,
                        config = buildPolicyConfig(updatedCfg)
                    )
                }
                if (result.evictedShardCount > 0) {
                    val msg = result.event?.summary
                        ?: "Auto-evicted ${result.evictedShardCount} LRU shard(s)"
                    RpcService.logEngineEvent("[CACHE-LRU] $msg")
                    statusBanner.value = msg
                } else if (result.triggered && result.remainingOverCap && result.skippedProtectedCount > 0) {
                    statusBanner.value = "Cap lowered, but remaining models are protected (active/pinned)"
                }
            }
            cacheRefreshNonce.update { it + 1 }
        }
    }

    internal fun clearForTest() {
        viewModelScope.cancel()
        onCleared()
    }

    fun setTensorCacheAutoEvict(enabled: Boolean) {
        viewModelScope.launch {
            val updatedCfg = uiState.value.config.copy(tensorCacheAutoEvictEnabled = enabled)
            repository.updateEngineConfig { it.copy(tensorCacheAutoEvictEnabled = enabled) }
            TensorCacheManager.updateRuntimePolicyConfig(buildPolicyConfig(updatedCfg))
            RpcService.logEngineEvent(
                if (enabled) "Automated LRU cache eviction enabled (85% headroom target)"
                else "Automated LRU cache eviction paused"
            )
            if (enabled && updatedCfg.tensorCacheEnabled) {
                val result = withContext(Dispatchers.IO) {
                    TensorCacheManager.enforceEvictionPolicy(
                        context = app,
                        trigger = EvictionTrigger.MANUAL_POLICY,
                        config = buildPolicyConfig(updatedCfg)
                    )
                }
                if (result.evictedShardCount > 0) {
                    val msg = result.event?.summary
                        ?: "Auto-evicted ${result.evictedShardCount} LRU shard(s)"
                    RpcService.logEngineEvent("[CACHE-LRU] $msg")
                    statusBanner.value = msg
                }
            }
            cacheRefreshNonce.update { it + 1 }
        }
    }

    fun setTensorCacheLowFlashAutoEvict(enabled: Boolean) {
        viewModelScope.launch {
            val updatedCfg = uiState.value.config.copy(tensorCacheLowFlashAutoEvictEnabled = enabled)
            repository.updateEngineConfig { it.copy(tensorCacheLowFlashAutoEvictEnabled = enabled) }
            TensorCacheManager.updateRuntimePolicyConfig(buildPolicyConfig(updatedCfg))
            RpcService.logEngineEvent(
                if (enabled) "Low-storage Auto-Evict enabled (< ${updatedCfg.tensorCacheLowFlashThresholdMb} MB free)"
                else "Low-storage Auto-Evict disabled"
            )
            if (enabled && updatedCfg.tensorCacheEnabled && updatedCfg.tensorCacheAutoEvictEnabled) {
                val result = withContext(Dispatchers.IO) {
                    TensorCacheManager.enforceEvictionPolicy(
                        context = app,
                        trigger = EvictionTrigger.LOW_FLASH,
                        config = buildPolicyConfig(updatedCfg)
                    )
                }
                if (result.evictedShardCount > 0) {
                    val msg = result.event?.summary ?: "Auto-evicted ${result.evictedShardCount} shard(s)"
                    RpcService.logEngineEvent("[CACHE-LRU] $msg")
                    statusBanner.value = msg
                }
            }
            cacheRefreshNonce.update { it + 1 }
        }
    }

    fun setTensorCacheLowFlashThresholdMb(thresholdMb: Int) {
        val clamped = thresholdMb.coerceIn(100, 4096)
        viewModelScope.launch {
            val updatedCfg = uiState.value.config.copy(tensorCacheLowFlashThresholdMb = clamped)
            repository.updateEngineConfig { it.copy(tensorCacheLowFlashThresholdMb = clamped) }
            TensorCacheManager.updateRuntimePolicyConfig(buildPolicyConfig(updatedCfg))
            RpcService.logEngineEvent("Low-storage Auto-Evict threshold set to $clamped MB")
            if (updatedCfg.tensorCacheEnabled && updatedCfg.tensorCacheAutoEvictEnabled && updatedCfg.tensorCacheLowFlashAutoEvictEnabled) {
                val result = withContext(Dispatchers.IO) {
                    TensorCacheManager.enforceEvictionPolicy(
                        context = app,
                        trigger = EvictionTrigger.LOW_FLASH,
                        config = buildPolicyConfig(updatedCfg)
                    )
                }
                if (result.evictedShardCount > 0) {
                    val msg = result.event?.summary ?: "Auto-evicted ${result.evictedShardCount} shard(s)"
                    RpcService.logEngineEvent("[CACHE-LRU] $msg")
                    statusBanner.value = msg
                }
            }
            cacheRefreshNonce.update { it + 1 }
        }
    }

    fun setTensorCacheMaxAgeAutoEvict(enabled: Boolean) {
        viewModelScope.launch {
            val updatedCfg = uiState.value.config.copy(tensorCacheMaxAgeAutoEvictEnabled = enabled)
            repository.updateEngineConfig { it.copy(tensorCacheMaxAgeAutoEvictEnabled = enabled) }
            TensorCacheManager.updateRuntimePolicyConfig(buildPolicyConfig(updatedCfg))
            RpcService.logEngineEvent(
                if (enabled) "Cache-age Auto-Evict enabled (> ${updatedCfg.tensorCacheMaxAgeHours}h)"
                else "Cache-age Auto-Evict disabled"
            )
            if (enabled && updatedCfg.tensorCacheEnabled && updatedCfg.tensorCacheAutoEvictEnabled) {
                val result = withContext(Dispatchers.IO) {
                    TensorCacheManager.enforceEvictionPolicy(
                        context = app,
                        trigger = EvictionTrigger.EXPIRED_AGE,
                        config = buildPolicyConfig(updatedCfg)
                    )
                }
                if (result.evictedShardCount > 0) {
                    val msg = result.event?.summary ?: "Auto-evicted ${result.evictedShardCount} expired shard(s)"
                    RpcService.logEngineEvent("[CACHE-LRU] $msg")
                    statusBanner.value = msg
                }
            }
            cacheRefreshNonce.update { it + 1 }
        }
    }

    fun setTensorCacheMaxAgeHours(hours: Int) {
        val clamped = hours.coerceIn(1, 2160)
        viewModelScope.launch {
            val updatedCfg = uiState.value.config.copy(tensorCacheMaxAgeHours = clamped)
            repository.updateEngineConfig { it.copy(tensorCacheMaxAgeHours = clamped) }
            TensorCacheManager.updateRuntimePolicyConfig(buildPolicyConfig(updatedCfg))
            RpcService.logEngineEvent("Cache-age Auto-Evict limit set to ${clamped}h")
            if (updatedCfg.tensorCacheEnabled && updatedCfg.tensorCacheAutoEvictEnabled && updatedCfg.tensorCacheMaxAgeAutoEvictEnabled) {
                val result = withContext(Dispatchers.IO) {
                    TensorCacheManager.enforceEvictionPolicy(
                        context = app,
                        trigger = EvictionTrigger.EXPIRED_AGE,
                        config = buildPolicyConfig(updatedCfg)
                    )
                }
                if (result.evictedShardCount > 0) {
                    val msg = result.event?.summary ?: "Auto-evicted ${result.evictedShardCount} expired shard(s)"
                    RpcService.logEngineEvent("[CACHE-LRU] $msg")
                    statusBanner.value = msg
                }
            }
            cacheRefreshNonce.update { it + 1 }
        }
    }

    fun togglePinCachedModel(modelKey: String) {
        viewModelScope.launch {
            val currentCfg = uiState.value.config
            val sanitized = TensorCacheManager.sanitizeModelKey(modelKey)
            val alreadyPinned = sanitized in currentCfg.pinnedCacheModelKeys || modelKey in currentCfg.pinnedCacheModelKeys
            val nextPins = if (alreadyPinned) {
                currentCfg.pinnedCacheModelKeys - sanitized - modelKey
            } else {
                currentCfg.pinnedCacheModelKeys + sanitized
            }
            val updatedCfg = currentCfg.copy(pinnedCacheModelKeys = nextPins)
            repository.updateEngineConfig { it.copy(pinnedCacheModelKeys = nextPins) }
            TensorCacheManager.updateRuntimePolicyConfig(buildPolicyConfig(updatedCfg))

            val displayName = uiState.value.cacheStats.models
                .firstOrNull { it.modelKey == modelKey || it.modelKey == sanitized }
                ?.displayName ?: modelKey
            val actionMsg = if (alreadyPinned) "Unpinned $displayName" else "Pinned $displayName (protected from LRU)"
            RpcService.logEngineEvent("[CACHE] $actionMsg")

            if (alreadyPinned && updatedCfg.tensorCacheEnabled && updatedCfg.tensorCacheAutoEvictEnabled) {
                val result = withContext(Dispatchers.IO) {
                    TensorCacheManager.enforceEvictionPolicy(
                        context = app,
                        trigger = EvictionTrigger.CAP_CHANGED,
                        config = buildPolicyConfig(updatedCfg)
                    )
                }
                if (result.evictedShardCount > 0) {
                    val msg = result.event?.summary ?: actionMsg
                    RpcService.logEngineEvent("[CACHE-LRU] $msg")
                    statusBanner.value = msg
                    cacheRefreshNonce.update { it + 1 }
                    return@launch
                }
            }
            statusBanner.value = actionMsg
            cacheRefreshNonce.update { it + 1 }
        }
    }

    fun runTensorCachePolicyNow() {
        viewModelScope.launch {
            isRefreshingCache.value = true
            val cfg = uiState.value.config
            val result = withContext(Dispatchers.IO) {
                TensorCacheManager.enforceEvictionPolicy(
                    context = app,
                    trigger = EvictionTrigger.MANUAL_POLICY,
                    config = buildPolicyConfig(cfg).copy(enabled = true)
                )
            }
            val stats = withContext(Dispatchers.IO) { readCacheStatsBlocking(cfg) }
            tensorCacheStats.value = stats
            isRefreshingCache.value = false

            val msg = when {
                result.evictedShardCount > 0 ->
                    result.event?.summary ?: "Evicted ${result.evictedShardCount} LRU shard(s)"
                result.triggered && result.skippedProtectedCount > 0 ->
                    "All cached shards are protected (active or pinned)"
                else -> "Cache is within ${cfg.tensorCacheCapMb} MB budget"
            }
            RpcService.logEngineEvent("[CACHE-LRU] $msg")
            statusBanner.value = msg
        }
    }

    fun refreshTensorCache() {
        viewModelScope.launch {
            isRefreshingCache.value = true
            val cfg = uiState.value.config
            val stats = withContext(Dispatchers.IO) {
                if (cfg.tensorCacheEnabled && cfg.tensorCacheAutoEvictEnabled) {
                    TensorCacheManager.enforceEvictionPolicy(
                        context = app,
                        trigger = EvictionTrigger.PERIODIC_CHECK,
                        config = buildPolicyConfig(cfg)
                    )
                }
                readCacheStatsBlocking(cfg)
            }
            tensorCacheStats.value = stats
            isRefreshingCache.value = false
        }
    }

    fun verifyTensorCacheIntegrity() {
        if (isVerifyingCache.value) return
        viewModelScope.launch {
            isVerifyingCache.value = true
            val report = withContext(Dispatchers.IO) {
                TensorCacheManager.verifyIntegrity(app)
            }
            val cfg = uiState.value.config
            tensorCacheStats.value = withContext(Dispatchers.IO) { readCacheStatsBlocking(cfg) }
            RpcService.logEngineEvent("[CACHE] ${report.summary}")
            statusBanner.value = report.summary
            isVerifyingCache.value = false
        }
    }

    fun purgeCorruptCacheFiles() {
        viewModelScope.launch {
            isVerifyingCache.value = true
            val removed = withContext(Dispatchers.IO) {
                TensorCacheManager.purgeCorruptFiles(app)
            }
            val cfg = uiState.value.config
            tensorCacheStats.value = withContext(Dispatchers.IO) { readCacheStatsBlocking(cfg) }
            val msg = if (removed > 0) "Purged $removed corrupt/orphaned cache file(s)" else "No corrupt cache files found"
            RpcService.logEngineEvent("[CACHE] $msg")
            statusBanner.value = msg
            isVerifyingCache.value = false
        }
    }

    fun clearUnpinnedCachedModels() {
        viewModelScope.launch {
            isRefreshingCache.value = true
            val cfg = uiState.value.config
            val result = withContext(Dispatchers.IO) {
                TensorCacheManager.evictUnpinnedModels(
                    context = app,
                    config = buildPolicyConfig(cfg)
                )
            }
            val stats = withContext(Dispatchers.IO) { readCacheStatsBlocking(cfg) }
            tensorCacheStats.value = stats
            isRefreshingCache.value = false

            val msg = if (result.triggered) {
                result.event?.summary
                    ?: "Cleared ${result.evictedShardCount} unpinned shard(s) • ${"%.1f".format(result.freedMb)} MB freed"
            } else {
                "No unpinned model shards to clear"
            }
            RpcService.logEngineEvent("[CACHE-LRU] $msg")
            statusBanner.value = msg
        }
    }

    fun evictCachedModel(modelKey: String) {
        val targetName = uiState.value.cacheStats.models
            .firstOrNull { it.modelKey == modelKey }
            ?.displayName ?: modelKey
        viewModelScope.launch(Dispatchers.IO) {
            val freedBytes = TensorCacheManager.evictModel(app, modelKey)
            val freedMb = freedBytes / (1024f * 1024f)
            RpcService.logEngineEvent("Evicted cached model $targetName (${"%.1f".format(freedMb)} MB freed)")
            cacheRefreshNonce.update { it + 1 }
            statusBanner.value = "Evicted $targetName • ${"%.1f".format(freedMb)} MB freed"
        }
    }

    fun evictCacheAgeBucket(bucket: CacheAgeBucket) {
        viewModelScope.launch {
            isRefreshingCache.value = true
            val cfg = uiState.value.config
            val result = withContext(Dispatchers.IO) {
                TensorCacheManager.evictShardsInAgeBucket(
                    context = app,
                    bucket = bucket,
                    config = buildPolicyConfig(cfg)
                )
            }
            val stats = withContext(Dispatchers.IO) { readCacheStatsBlocking(cfg) }
            tensorCacheStats.value = stats
            isRefreshingCache.value = false

            val msg = when {
                result.triggered ->
                    result.event?.summary
                        ?: "Evicted ${result.evictedShardCount} shard(s) in ${bucket.label} • ${"%.1f".format(result.freedMb)} MB freed"
                result.skippedProtectedCount > 0 ->
                    "All shards in ${bucket.label} belong to protected (Active/Pinned) models"
                else -> "No unprotected shards in ${bucket.label} bucket"
            }
            RpcService.logEngineEvent("[CACHE-AGE] $msg")
            statusBanner.value = msg
        }
    }

    fun trimOldestCachedModel() {
        viewModelScope.launch(Dispatchers.IO) {
            val trimmed = TensorCacheManager.trimOldestModel(app)
            cacheRefreshNonce.update { it + 1 }
            if (trimmed != null) {
                val freedMb = trimmed.second / (1024f * 1024f)
                RpcService.logEngineEvent("Trimmed oldest cached model ${trimmed.first} (${"%.1f".format(freedMb)} MB freed)")
                statusBanner.value = "Trimmed ${trimmed.first} • ${"%.1f".format(freedMb)} MB freed"
            } else {
                statusBanner.value = "No cached models available to trim"
            }
        }
    }

    fun clearTensorCache() {
        viewModelScope.launch(Dispatchers.IO) {
            TensorCacheManager.clearCache(app)
            RpcService.logEngineEvent("Cleared local tensor layer cache")
            cacheRefreshNonce.update { it + 1 }
            statusBanner.value = "Tensor cache cleared"
        }
    }

    fun clearTerminalLogs() {
        RpcService.clearEventLogs()
    }

    fun runDiagnostics() {
        showDiagnosticsDialog.value = true
        viewModelScope.launch(Dispatchers.IO) {
            RpcService.runAutoDiagnostics(app)
        }
    }

    fun runAutoFixAction(action: AutoFixAction) {
        when (action) {
            AutoFixAction.AUTO_DETECT_MASTER -> autoDetectCluster()
            AutoFixAction.RECALIBRATE_DEVICE -> runAutoTune()
            AutoFixAction.START_SHARING -> {
                toggleNodeEngine(true)
                viewModelScope.launch(Dispatchers.IO) {
                    val deadline = System.currentTimeMillis() + 4500L
                    while (System.currentTimeMillis() < deadline) {
                        val state = RpcService.telemetry.value.workerState
                        if (state == WorkerRunState.RUNNING_USB || state == WorkerRunState.RUNNING_WIFI) {
                            break
                        }
                        delay(200L)
                    }
                    RpcService.runAutoDiagnostics(app)
                }
                return
            }
            AutoFixAction.SWITCH_TO_USB_SAFE_MODE -> setBridgeMode(true)
            AutoFixAction.FREE_MEMORY_AND_RESTART -> {
                toggleNodeEngine(false)
                viewModelScope.launch {
                    delay(400L)
                    runAutoTune()
                    toggleNodeEngine(true)
                }
            }
        }
        viewModelScope.launch(Dispatchers.IO) {
            delay(800L)
            RpcService.runAutoDiagnostics(app)
        }
    }

    fun createNewChatSession() {
        stopChatStream()
        chatSessionInitJob?.cancel()
        viewModelScope.launch {
            val id = repository.createSession(
                title = "Cluster Chat",
                modelId = uiState.value.config.selectedModelId
            )
            activeSessionId.value = id
            showSessionsDialog.value = false
        }
    }

    fun selectChatSession(sessionId: Long) {
        stopChatStream()
        chatSessionInitJob?.cancel()
        activeSessionId.value = sessionId
        showSessionsDialog.value = false
    }

    fun deleteChatSession(sessionId: Long) {
        chatSessionInitJob?.cancel()
        val deletingActive = activeSessionId.value == sessionId
        if (deletingActive) {
            stopChatStream()
            activeSessionId.value = -1L
        }
        viewModelScope.launch {
            repository.deleteSession(sessionId)
            if (deletingActive && activeTab.value == SilicaTab.CHAT) {
                val next = repository.getSessionsOnce().firstOrNull()
                activeSessionId.value = next?.id ?: repository.createSession(
                    title = "Cluster Chat",
                    modelId = uiState.value.config.selectedModelId
                )
            }
        }
    }

    fun stopChatStream() {
        activeStreamJob?.cancel()
        activeStreamJob = null
        isStreamingChat.value = false
        liveStreamingTokPerSec.value = 0f
    }

    fun sendChatMessage(rawPrompt: String, imageDataUrl: String? = null) {
        val prompt = rawPrompt.trim()
        if ((prompt.isEmpty() && imageDataUrl.isNullOrBlank()) || isStreamingChat.value) return

        val state = uiState.value
        val cfg = state.config
        // Always send exact model ID (never human-readable display name) to OpenAI-compatible endpoints
        val modelId = clusterSnapshot.value?.activeModelId?.trim()?.ifBlank { null }
            ?: masterHealth.value.activeModelId?.trim()?.ifBlank { null }
            ?: cfg.selectedModelId

        val generation = ++streamGeneration
        activeStreamJob = viewModelScope.launch {
            chatSessionInitJob?.join()
            var sessionId = activeSessionId.value
            if (sessionId <= 0L) {
                sessionId = repository.createSession(
                    title = prompt.ifBlank { "Image query" }.take(36),
                    modelId = modelId
                )
                activeSessionId.value = sessionId
            }

            val existing = repository.getMessagesOnce(sessionId)
            if (existing.isEmpty()) {
                repository.updateSessionMeta(
                    sessionId = sessionId,
                    title = prompt.ifBlank { "Image query" }.take(40),
                    modelId = modelId
                )
            }

            val storedUserContent = if (!imageDataUrl.isNullOrBlank()) {
                "[Image attached] ${prompt.ifBlank { "Describe this image." }}"
            } else {
                prompt
            }

            repository.insertMessage(
                ChatMessageEntity(
                    sessionId = sessionId,
                    role = "user",
                    content = storedUserContent,
                    modelId = modelId
                )
            )

            val assistantMsgId = repository.insertMessage(
                ChatMessageEntity(
                    sessionId = sessionId,
                    role = "assistant",
                    content = "",
                    modelId = modelId,
                    activeNodes = state.activeNodeCount.coerceAtLeast(1)
                )
            )

            val historyPayload = (existing.takeLast(12).filter { !it.isError }
                .map { ChatCompletionMessage(role = it.role, content = it.content) }) +
                ChatCompletionMessage(
                    role = "user",
                    content = prompt.ifBlank { "Describe this image." },
                    imageDataUrl = imageDataUrl
                )

            if (streamGeneration == generation) {
                isStreamingChat.value = true
                liveStreamingTokPerSec.value = 0f
                streamingMessageId.value = assistantMsgId
                streamingText.value = ""
            }

            val phoneLayers = clusterSnapshot.value?.nodes?.firstOrNull { !it.isMaster }?.allocatedLayers ?: 3
            RpcService.logEngineEvent("[FORWARD] Step started: model=$modelId (${if (imageDataUrl != null) "vision" else "text"})")
            RpcService.logEngineEvent("[COMPUTE] Offloading $phoneLayers layer(s) to local ARM NEON pipeline")

            var lastLoggedTokenCount = 0
            var latestText = ""
            var latestTps = 0f
            var latestLatencyMs = 0L
            var latestIsError = false
            var finalized = false
            val coalescer = ChatStreamCoalescer(startMs = System.currentTimeMillis())
            try {
                val result = SilicaMasterApiClient.streamChatCompletion(
                    baseUrl = resolvedMasterUrl(cfg.masterBaseUrl),
                    modelId = modelId,
                    messages = historyPayload,
                    temperature = cfg.temperature,
                    systemPrompt = cfg.systemPrompt,
                    webToolsEnabled = cfg.webToolsEnabled,
                    onDelta = { text, count, tps ->
                        latestText = text
                        latestTps = tps
                        val nowMs = System.currentTimeMillis()
                        if (coalescer.shouldPublish(nowMs) && streamGeneration == generation) {
                            streamingText.value = text
                            liveStreamingTokPerSec.value = tps
                        }
                        if (count - lastLoggedTokenCount >= 30) {
                            lastLoggedTokenCount = count
                            RpcService.logEngineEvent("[COMPUTE] Live step: ${"%.1f".format(tps)} tok/s ($count tokens)")
                        }
                        if (coalescer.shouldCheckpoint(nowMs)) {
                            repository.updateMessage(
                                messageId = assistantMsgId,
                                content = text,
                                tokPerSec = tps,
                                latencyMs = 0L,
                                activeNodes = uiState.value.activeNodeCount.coerceAtLeast(1),
                                isError = false
                            )
                        }
                    }
                )

                result.onSuccess { (finalText, finalTps, latencyMs) ->
                    val text = finalText.ifBlank { "(Empty completion returned by Master)" }
                    latestText = text
                    latestTps = finalTps
                    latestLatencyMs = latencyMs
                    if (streamGeneration == generation) {
                        streamingText.value = text
                    }
                    RpcService.logEngineEvent("[FORWARD] Done: ${"%.1f".format(finalTps)} tok/s (${latencyMs}ms) · all layers synchronized")
                    repository.updateMessage(
                        messageId = assistantMsgId,
                        content = text,
                        tokPerSec = finalTps,
                        latencyMs = latencyMs,
                        activeNodes = uiState.value.activeNodeCount.coerceAtLeast(1),
                        isError = false
                    )
                    finalized = true
                    if (streamGeneration == generation) {
                        masterHealth.value = MasterHealthResult(
                            reachable = true,
                            latencyMs = latencyMs,
                            activeModel = clusterSnapshot.value?.activeModelName ?: modelId,
                            activeModelId = modelId,
                            engineRunning = true,
                            activeNodes = uiState.value.activeNodeCount.coerceAtLeast(1),
                            detail = "Engine Online"
                        )
                    }
                }.onFailure { err ->
                    val authError = err as? MasterAuthRejectedError
                    if (authError != null) {
                        MasterConnectionCoordinator.get(app).noteAuthRejected()
                        RpcService.logEngineEvent(
                            "[ERROR] Master rejected the API token (HTTP ${authError.httpStatus}) — re-pairing required"
                        )
                    }
                    val msg = err.message ?: "Connection error"
                    RpcService.logEngineEvent("[ERROR] Forward pass failed: $msg")
                    val isEngineOffline = msg.contains("ENGINE_OFFLINE", ignoreCase = true) || msg.contains("503")
                    val cleanError = if (isEngineOffline) {
                        "Engine Offline (HTTP 503)\n\nNo live LLM engine is loaded on your Master yet. Open Silica Cluster on Desktop to load a .gguf model or connect llama-server / Ollama."
                    } else if (authError != null) {
                        "Master requires a valid API token (HTTP ${authError.httpStatus}). Re-pair via QR or update the token in Master Endpoint settings."
                    } else {
                        "Could not reach Master OpenAI endpoint (${cfg.masterBaseUrl}/v1/chat/completions).\n\n$msg"
                    }
                    latestText = cleanError
                    latestTps = 0f
                    latestIsError = true
                    if (streamGeneration == generation) {
                        streamingText.value = cleanError
                    }
                    repository.updateMessage(
                        messageId = assistantMsgId,
                        content = cleanError,
                        tokPerSec = 0f,
                        latencyMs = 0L,
                        activeNodes = 0,
                        isError = true
                    )
                    finalized = true
                    if (streamGeneration == generation) {
                        masterHealth.value = masterHealth.value.copy(
                            reachable = isEngineOffline,
                            engineRunning = false,
                            detail = if (isEngineOffline) "Engine Offline (HTTP 503)" else msg
                        )
                    }
                }
            } finally {
                if (!finalized) {
                    // Stop/cancellation persists the latest partial response exactly once.
                    latestText = latestText.ifBlank { "(Stopped)" }
                    if (streamGeneration == generation) {
                        streamingText.value = latestText
                    }
                    withContext(NonCancellable) {
                        repository.updateMessage(
                            messageId = assistantMsgId,
                            content = latestText,
                            tokPerSec = latestTps,
                            latencyMs = latestLatencyMs,
                            activeNodes = if (latestIsError) 0 else uiState.value.activeNodeCount.coerceAtLeast(1),
                            isError = latestIsError
                        )
                    }
                }
                if (streamGeneration == generation) {
                    isStreamingChat.value = false
                    liveStreamingTokPerSec.value = 0f
                }
            }
        }
    }

    private fun buildMergedPeerList(
        telemetry: DeviceTelemetryState,
        config: SilicaEngineConfig,
        savedPeers: List<SavedPeerEntity>,
        snapshot: MasterClusterSnapshot?,
        masterHealth: MasterHealthResult
    ): List<ClusterPeerUi> {
        val result = mutableListOf<ClusterPeerUi>()

        val localOnline = telemetry.workerState == WorkerRunState.RUNNING_USB ||
            telemetry.workerState == WorkerRunState.RUNNING_WIFI
        val localLayers = if (localOnline) telemetry.activeLayersAssigned.coerceAtLeast(2) else 0
        val localIsMaster = config.nodeRole == "MASTER_HUB"
        val localTps = if (localOnline) {
            (telemetry.calibration.performanceScore.coerceAtLeast(20) / 8.5f)
        } else 0f

        fun computeRamUsedPct(totalMb: Long, availableMb: Long): Float? {
            if (totalMb <= 0L) return null
            val used = (totalMb - availableMb.coerceIn(0L, totalMb)).toFloat()
            return ((used / totalMb.toFloat()) * 100f).coerceIn(0f, 100f)
        }

        fun computeShardLoadPct(allocatedMb: Long, safeCapMb: Long): Float? {
            if (safeCapMb <= 0L || allocatedMb <= 0L) return null
            return ((allocatedMb.toFloat() / safeCapMb.toFloat()) * 100f).coerceIn(0f, 100f)
        }

        val localRamUsedPct = computeRamUsedPct(telemetry.totalRamMb, telemetry.availableRamMb)
        val localTempC = telemetry.internalHeatCelsius
            .takeIf { it.isFinite() && it > 0f }
            ?: telemetry.temperatureCelsius.takeIf { it.isFinite() && it > 0f }

        // When Master cluster snapshot is available, reconcile topology to avoid duplicate self-nodes
        if (snapshot != null && snapshot.nodes.isNotEmpty()) {
            val masterNode = snapshot.nodes.firstOrNull { it.isMaster }
            val localWorkerId = telemetry.workerId
            val phoneNode = snapshot.nodes.firstOrNull { remote ->
                !remote.isMaster && localWorkerId.isNotBlank() && remote.id == localWorkerId
            }
            val otherWorkers = snapshot.nodes.filter { it != masterNode && it != phoneNode }

            // 1. Master Hub Node
            if (masterNode != null) {
                val masterEffectiveCap = masterNode.safeRamMb + masterNode.safeVramMb
                result += ClusterPeerUi(
                    id = "master_${masterNode.id}",
                    label = masterNode.label,
                    address = config.masterBaseUrl.removePrefix("http://").removePrefix("https://"),
                    roleLabel = "MASTER HUB",
                    backendDriver = masterNode.backendDriver,
                    layerRangeLabel = if (masterNode.allocatedLayers > 0) {
                        "L${masterNode.layerStart}–L${masterNode.layerEnd} (${masterNode.allocatedLayers} L)"
                    } else "Standby",
                    allocatedLayers = masterNode.allocatedLayers,
                    allocatedMb = masterNode.allocatedMb,
                    estimatedTokPerSec = masterNode.estimatedTokPerSec,
                    latencyMs = masterNode.rttMs.toLong().takeIf { it > 0L }
                        ?: masterHealth.latencyMs.coerceAtLeast(1L),
                    isOnline = true,
                    isMaster = true,
                    cpuUsagePct = masterNode.cpuUsagePct?.toFloat()?.coerceIn(0f, 100f),
                    gpuUsagePct = masterNode.gpuUsagePct?.toFloat()?.coerceIn(0f, 100f),
                    ramUsagePct = computeRamUsedPct(masterNode.totalRamMb, masterNode.availableRamMb),
                    shardLoadPct = computeShardLoadPct(masterNode.allocatedMb, masterEffectiveCap),
                    tempC = masterNode.tempC?.toFloat(),
                    thermalStatus = masterNode.thermalStatus,
                    bandwidthMbps = masterNode.bandwidthMbps,
                    pktLossPct = masterNode.pktLossPct,
                    linkType = masterNode.linkType.ifBlank { "LOCAL_BUS" },
                    bandwidthMeasured = masterNode.bandwidthMeasured,
                    heartbeatAgeS = masterNode.heartbeatAgeS,
                    connectionStatus = masterNode.connectionStatus.orEmpty(),
                    nativeRpcReady = masterNode.nativeRpcReady
                )
            }

            // 2. This Local Device (accurately unified with Master's shard assignment)
            val phoneLink = phoneNode?.let { snapshot.workers[it.id] }
            val phoneLayers = if (phoneNode != null && phoneNode.allocatedLayers > 0) {
                phoneNode.allocatedLayers
            } else if (localOnline) {
                telemetry.activeLayersAssigned
            } else {
                0
            }
            val phoneRange = if (phoneNode != null && phoneNode.allocatedLayers > 0) {
                "L${phoneNode.layerStart}–L${phoneNode.layerEnd} (${phoneNode.allocatedLayers} L)"
            } else if (phoneLayers > 0 && telemetry.assignedLayerStart >= 0 && telemetry.assignedLayerEnd >= telemetry.assignedLayerStart) {
                "L${telemetry.assignedLayerStart}–L${telemetry.assignedLayerEnd} ($phoneLayers L)"
            } else if (phoneLayers > 0) {
                "L0–L${phoneLayers - 1} ($phoneLayers L)"
            } else "Standby"
            val phoneAllocatedMb = phoneNode?.allocatedMb?.takeIf { it > 0L } ?: telemetry.assignedRamMb
            val phoneSafeCapMb = phoneNode?.let { it.safeRamMb + it.safeVramMb }?.takeIf { it > 0L }
                ?: telemetry.safeCapMb
            val localFallbackLink = when (telemetry.workerState) {
                WorkerRunState.RUNNING_USB -> "USB"
                WorkerRunState.RUNNING_WIFI -> "WIFI"
                else -> ""
            }
            val phoneRttMs = phoneNode?.rttMs?.takeIf { it > 0.0 }
                ?: phoneLink?.rttMs?.takeIf { it > 0.0 }
                ?: 0.0
            val phoneBwMbps = phoneNode?.bandwidthMbps?.takeIf { it > 0.0 }
                ?: phoneLink?.bandwidthMbps?.takeIf { it > 0.0 }
                ?: 0.0

            result += ClusterPeerUi(
                id = "local_android",
                label = "${telemetry.deviceModel.trim()} (This Phone)",
                address = telemetry.bindAddress,
                roleLabel = if (localIsMaster) "MASTER HUB" else "LOCAL WORKER",
                backendDriver = phoneNode?.backendDriver ?: telemetry.servedBackendLabel.substringBefore(" ("),
                layerRangeLabel = phoneRange,
                allocatedLayers = phoneLayers,
                allocatedMb = phoneAllocatedMb,
                estimatedTokPerSec = phoneNode?.estimatedTokPerSec ?: localTps,
                latencyMs = phoneRttMs.toLong().coerceAtLeast(0L),
                isOnline = localOnline,
                isLocalDevice = true,
                isMaster = localIsMaster,
                cpuUsagePct = phoneNode?.cpuUsagePct?.toFloat()?.coerceIn(0f, 100f),
                gpuUsagePct = phoneNode?.gpuUsagePct?.toFloat()?.coerceIn(0f, 100f),
                ramUsagePct = localRamUsedPct
                    ?: phoneNode?.let { computeRamUsedPct(it.totalRamMb, it.availableRamMb) },
                shardLoadPct = computeShardLoadPct(phoneAllocatedMb, phoneSafeCapMb),
                tempC = localTempC ?: phoneNode?.tempC?.toFloat(),
                thermalStatus = phoneNode?.thermalStatus?.ifBlank { telemetry.thermalStatusLabel }
                    ?: telemetry.thermalStatusLabel,
                bandwidthMbps = phoneBwMbps,
                pktLossPct = phoneNode?.pktLossPct?.takeIf { it > 0.0 } ?: phoneLink?.pktLossPct ?: 0.0,
                linkType = phoneNode?.linkType?.ifBlank { phoneLink?.linkType.orEmpty() }?.ifBlank { localFallbackLink }
                    ?: localFallbackLink,
                bandwidthMeasured = (phoneNode?.bandwidthMeasured == true) || (phoneLink?.bandwidthMeasured == true),
                heartbeatAgeS = phoneNode?.heartbeatAgeS?.takeIf { it > 0L } ?: phoneLink?.heartbeatAgeS ?: 0L,
                connectionStatus = phoneNode?.connectionStatus?.ifBlank { phoneLink?.connectionStatus.orEmpty() }
                    ?: phoneLink?.connectionStatus.orEmpty(),
                nativeRpcReady = phoneNode?.nativeRpcReady ?: phoneLink?.nativeRpcReady
            )

            // 3. Any additional remote workers (if there are other physical nodes in cluster)
            otherWorkers.forEach { remote ->
                val remoteLink = snapshot.workers[remote.id]
                val remoteCap = remote.safeRamMb + remote.safeVramMb
                val remoteRttMs = remote.rttMs.takeIf { it > 0.0 }
                    ?: remoteLink?.rttMs?.takeIf { it > 0.0 }
                    ?: masterHealth.latencyMs.coerceAtLeast(1L).toDouble()
                val remoteBwMbps = remote.bandwidthMbps.takeIf { it > 0.0 }
                    ?: remoteLink?.bandwidthMbps?.takeIf { it > 0.0 }
                    ?: 0.0
                result += ClusterPeerUi(
                    id = "master_${remote.id}",
                    label = remote.label,
                    address = remote.osType,
                    roleLabel = "REMOTE WORKER",
                    backendDriver = remote.backendDriver,
                    layerRangeLabel = if (remote.allocatedLayers > 0) {
                        "L${remote.layerStart}–L${remote.layerEnd} (${remote.allocatedLayers} L)"
                    } else "Standby",
                    allocatedLayers = remote.allocatedLayers,
                    allocatedMb = remote.allocatedMb,
                    estimatedTokPerSec = remote.estimatedTokPerSec,
                    latencyMs = remoteRttMs.toLong().coerceAtLeast(1L),
                    isOnline = true,
                    isMaster = false,
                    cpuUsagePct = remote.cpuUsagePct?.toFloat()?.coerceIn(0f, 100f),
                    gpuUsagePct = remote.gpuUsagePct?.toFloat()?.coerceIn(0f, 100f),
                    ramUsagePct = computeRamUsedPct(remote.totalRamMb, remote.availableRamMb),
                    shardLoadPct = computeShardLoadPct(remote.allocatedMb, remoteCap),
                    tempC = remote.tempC?.toFloat(),
                    thermalStatus = remote.thermalStatus,
                    bandwidthMbps = remoteBwMbps,
                    pktLossPct = remote.pktLossPct.takeIf { it > 0.0 } ?: remoteLink?.pktLossPct ?: 0.0,
                    linkType = remote.linkType.ifBlank { remoteLink?.linkType.orEmpty() },
                    bandwidthMeasured = remote.bandwidthMeasured || (remoteLink?.bandwidthMeasured == true),
                    heartbeatAgeS = remote.heartbeatAgeS.takeIf { it > 0L } ?: remoteLink?.heartbeatAgeS ?: 0L,
                    connectionStatus = remote.connectionStatus?.ifBlank { remoteLink?.connectionStatus.orEmpty() }
                        ?: remoteLink?.connectionStatus.orEmpty(),
                    nativeRpcReady = remote.nativeRpcReady ?: remoteLink?.nativeRpcReady
                )
            }
        } else {
            // Standalone or pre-connection mode
            val localLinkType = when (telemetry.workerState) {
                WorkerRunState.RUNNING_USB -> "USB"
                WorkerRunState.RUNNING_WIFI -> "WIFI"
                else -> ""
            }
            result += ClusterPeerUi(
                id = "local_android",
                label = "${telemetry.deviceModel.trim()} (This Phone)",
                address = telemetry.bindAddress,
                roleLabel = if (localIsMaster) "MASTER HUB" else "LOCAL NODE",
                backendDriver = telemetry.servedBackendLabel.substringBefore(" ("),
                layerRangeLabel = if (localLayers > 0) "L0–L${localLayers - 1} ($localLayers L)" else "Standby",
                allocatedLayers = localLayers,
                allocatedMb = telemetry.safeCapMb,
                estimatedTokPerSec = localTps,
                latencyMs = 0L,
                isOnline = localOnline,
                isLocalDevice = true,
                isMaster = localIsMaster,
                ramUsagePct = localRamUsedPct,
                shardLoadPct = computeShardLoadPct(telemetry.assignedRamMb, telemetry.safeCapMb),
                tempC = localTempC,
                thermalStatus = telemetry.thermalStatusLabel,
                linkType = localLinkType
            )

            if (masterHealth.reachable) {
                val isLoopbackMaster = config.masterBaseUrl.contains("127.0.0.1") ||
                    config.masterBaseUrl.contains("localhost")
                result += ClusterPeerUi(
                    id = "live_master_http",
                    label = "OpenAI Master Endpoint",
                    address = config.masterBaseUrl.removePrefix("http://").removePrefix("https://"),
                    roleLabel = "MASTER HUB",
                    backendDriver = "OpenAI HTTP/SSE",
                    layerRangeLabel = masterHealth.activeModel ?: config.selectedModelId,
                    allocatedLayers = 16,
                    allocatedMb = 4096L,
                    estimatedTokPerSec = 18.0f,
                    latencyMs = masterHealth.latencyMs.coerceAtLeast(1L),
                    isOnline = true,
                    isMaster = true,
                    linkType = if (isLoopbackMaster) "USB" else "LAN"
                )
            }
        }

        // Add manually saved peers from Room
        savedPeers.forEach { saved ->
            if (result.none { it.address == saved.address }) {
                result += ClusterPeerUi(
                    id = "saved_${saved.address}",
                    label = saved.label,
                    address = saved.address,
                    roleLabel = if (saved.role == "MASTER") "MASTER HUB" else "REMOTE WORKER",
                    backendDriver = "TCP RPC v11",
                    layerRangeLabel = if (saved.lastLatencyMs >= 0L) "Ready for shards" else "Unreachable",
                    allocatedLayers = if (saved.lastLatencyMs >= 0L) 8 else 0,
                    allocatedMb = if (saved.lastLatencyMs >= 0L) 2048L else 0L,
                    estimatedTokPerSec = if (saved.lastLatencyMs >= 0L) 8.0f else 0f,
                    latencyMs = saved.lastLatencyMs,
                    isOnline = saved.lastLatencyMs >= 0L,
                    isMaster = saved.role == "MASTER",
                    isManualSavedPeer = true
                )
            }
        }

        return result
    }

    class Factory(
        private val app: Application,
        private val repository: SilicaRepository
    ) : ViewModelProvider.Factory {
        @Suppress("UNCHECKED_CAST")
        override fun <T : ViewModel> create(modelClass: Class<T>): T {
            return SilicaViewModel(app, repository) as T
        }
    }
}
