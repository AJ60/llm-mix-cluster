package com.example.ui.silica

import com.example.BuildConfig
import com.example.data.SilicaEngineConfig
import com.example.data.SilicaMasterApiClient
import com.example.service.connect.MasterConnectionCoordinator
import com.example.service.connect.MasterConnectionState
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.stateIn

/**
 * Test seam for the Phase 6 legacy-UI E2E tests: when true, [SilicaConnectionController.useNewUi]
 * resolves to false regardless of the build flag, so the retained legacy shell stays
 * covered by `MainActivityEndToEndTest` / `TensorCacheEndToEndTest` after the flag
 * flip. Production code never reads this.
 */
@Volatile
internal var forceLegacyUiForTest: Boolean = false

/**
 * Owns the connection-driven UI state for the new shell (Phase 6 split): the
 * coordinator's [MasterConnectionState] projection, the new-UI flag resolution
 * (build flag + debug-only runtime override), and the resolver-verified data-plane
 * URL. Deliberately free of Android UI types so it stays unit-testable; the
 * ViewModel constructs one and delegates its public properties, keeping every
 * consumer (screens, tests) unchanged.
 */
class SilicaConnectionController(
    private val coordinator: MasterConnectionCoordinator,
    engineConfig: Flow<SilicaEngineConfig>,
    scope: CoroutineScope,
) {
    /** Read-only view of the shared connectivity coordinator. */
    val connectionState: StateFlow<MasterConnectionState> = coordinator.state

    /**
     * Whether the new connection-driven UI shell is active. The build flag
     * ([BuildConfig.SILICA_NEW_UI]) gates releases; debug builds can also flip it at
     * runtime via [SilicaEngineConfig.newUiOverride] for on-device A/B testing without
     * a rebuild. Release builds ignore the override (single shipped UI).
     */
    val useNewUi: StateFlow<Boolean> = engineConfig
        .map { cfg ->
            if (forceLegacyUiForTest) false
            else BuildConfig.SILICA_NEW_UI || (BuildConfig.DEBUG && cfg.newUiOverride)
        }
        .stateIn(
            scope,
            SharingStarted.WhileSubscribed(5_000),
            BuildConfig.SILICA_NEW_UI && !forceLegacyUiForTest
        )

    /** UI projection of [connectionState] for the new shell's Home/Nodes/Settings. */
    val connectionUi: StateFlow<ConnectionUiState> = connectionState
        .map { connectionUiStateFrom(it) }
        .stateIn(
            scope,
            SharingStarted.WhileSubscribed(5_000),
            ConnectionUiState.Idle(searching = false)
        )

    /**
     * Data-plane endpoint: prefer the resolver-verified `baseUrl` (the port actually
     * confirmed healthy, which may differ from the candidate `:3000`) and fall back to
     * the configured/normalized URL during cold start before any connect round. Keeps
     * sync/chat from re-probing `:3000`/`:8080` on every poll.
     */
    fun resolvedMasterUrl(preferred: String): String =
        coordinator.cachedMasterSession()?.baseUrl
            ?: SilicaMasterApiClient.normalizeBaseUrl(preferred)
}