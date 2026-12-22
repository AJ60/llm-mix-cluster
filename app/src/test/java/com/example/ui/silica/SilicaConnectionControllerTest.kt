package com.example.ui.silica

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import com.example.BuildConfig
import com.example.data.SilicaEngineConfig
import com.example.data.TestSecretProtector
import com.example.service.connect.ConnectRequest
import com.example.service.connect.DiscoveryPolicy
import com.example.service.connect.EndpointProbe
import com.example.service.connect.EndpointProbeFn
import com.example.service.connect.MasterCandidate
import com.example.service.connect.MasterCandidateSource
import com.example.service.connect.MasterConnectionCoordinator
import com.example.service.connect.MasterDiscovery
import com.example.service.connect.MasterEndpointResolver
import com.example.service.connect.MasterLinkKind
import com.example.service.connect.MasterSessionStore
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * Phase 6 split coverage for [SilicaConnectionController]: the new-UI flag resolution
 * (build flag + test seam), the [ConnectionUiState] projection wiring, and the
 * resolver-verified data-plane URL preference. Uses a real coordinator with minimal
 * fakes, mirroring `MasterConnectionCoordinatorTest`.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class SilicaConnectionControllerTest {

    private lateinit var context: Context
    private lateinit var coordinator: MasterConnectionCoordinator
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
    private val subscriptions = mutableListOf<Job>()

    @Before
    fun setUp() {
        forceLegacyUiForTest = false
        context = ApplicationProvider.getApplicationContext()
        context.getSharedPreferences(MasterSessionStore.PREFS_NAME, Context.MODE_PRIVATE)
            .edit()
            .clear()
            .commit()
        val store = MasterSessionStore(context, TestSecretProtector()) { FIXED_NOW }
        var secret = MasterSessionStore.DEFAULT_CLUSTER_SECRET
        coordinator = MasterConnectionCoordinator(
            store = store,
            policy = DiscoveryPolicy(clock = { FIXED_NOW }),
            discovery = NoopDiscovery(),
            resolver = MasterEndpointResolver(FakeProbe(), clock = { FIXED_NOW }),
            clusterSecretProvider = { secret },
            clusterSecretWriter = { secret = it },
            clock = { FIXED_NOW },
        )
    }

    @After
    fun tearDown() {
        forceLegacyUiForTest = false
        subscriptions.forEach { it.cancel() }
        scope.cancel()
    }

    private fun controller() = SilicaConnectionController(
        coordinator = coordinator,
        engineConfig = MutableStateFlow(SilicaEngineConfig()),
        scope = scope,
    )

    @Test
    fun `useNewUi follows the build flag when the test seam is off`() = runBlocking {
        forceLegacyUiForTest = false

        assertEquals(BuildConfig.SILICA_NEW_UI, controller().useNewUi.first())
    }

    @Test
    fun `test seam forces the legacy shell even with the build flag on`() = runBlocking {
        forceLegacyUiForTest = true

        assertFalse(controller().useNewUi.first())
    }

    @Test
    fun `connectionUi starts idle and not searching`() {
        assertEquals(ConnectionUiState.Idle(searching = false), controller().connectionUi.value)
    }

    @Test
    fun `connected projection and verified url preference after an explicit connect`() = runBlocking {
        val controller = controller()
        // Unconfined scope: the collector starts synchronously and every state
        // change propagates without suspension, so the list is deterministic.
        val seen = mutableListOf<ConnectionUiState>()
        subscriptions.add(scope.launch { controller.connectionUi.collect { seen.add(it) } })

        coordinator.connect(ConnectRequest(explicitTarget = "192.168.1.7:3000"))

        val connected = seen.last() as ConnectionUiState.Connected
        assertEquals("192.168.1.7:3000", connected.masterHostPort)
        assertEquals(MasterLinkKind.LAN, connected.linkKind)
        assertTrue(connected.verified)
        assertFalse(connected.sharing)
        // The resolver-verified baseUrl wins over the configured preferred URL.
        assertEquals(
            "http://192.168.1.7:3000",
            controller.resolvedMasterUrl("http://10.9.9.9:3000")
        )
    }

    @Test
    fun `resolvedMasterUrl falls back to the normalized preferred url before any connect`() {
        val controller = controller()

        assertEquals("http://192.168.1.5:3000", controller.resolvedMasterUrl("192.168.1.5:3000"))
        assertEquals(
            "http://192.168.1.5:8080",
            controller.resolvedMasterUrl("http://192.168.1.5:8080/v1")
        )
    }

    private class NoopDiscovery : MasterDiscovery {
        override suspend fun probeLoopback(): MasterCandidate? = null
        override suspend fun probeHost(
            hostPort: String,
            source: MasterCandidateSource,
        ): MasterCandidate? = null
        override suspend fun discoverViaUdp(): MasterCandidate? = null
        override suspend fun sweepSubnet(
            policy: DiscoveryPolicy,
            roundStartedAtMs: Long,
        ): MasterCandidate? = null
    }

    private class FakeProbe : EndpointProbeFn {
        override suspend fun probe(baseUrl: String, bearerToken: String?): EndpointProbe =
            EndpointProbe(reachable = true, httpStatus = 200, authRequired = false)
    }

    companion object {
        private const val FIXED_NOW = 1_000_000L
    }
}