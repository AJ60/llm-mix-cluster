package com.example.service.connect

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import com.example.data.TestSecretProtector
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.util.Collections
import java.util.concurrent.atomic.AtomicInteger

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class MasterConnectionCoordinatorTest {
    private lateinit var context: Context
    private lateinit var store: MasterSessionStore
    private lateinit var discovery: FakeDiscovery
    private lateinit var probe: FakeProbe
    private lateinit var worker: FakeWorker
    private lateinit var resolver: MasterEndpointResolver
    private lateinit var coordinator: MasterConnectionCoordinator
    private var now = FIXED_NOW
    private var secret = MasterSessionStore.DEFAULT_CLUSTER_SECRET
    private val secretWrites = mutableListOf<String>()
    private var claimResponder: suspend (String, String) -> PairingClaim = { _, _ ->
        PairingClaim(ok = false, error = "no claimer configured")
    }

    @Before
    fun setUp() {
        now = FIXED_NOW
        secret = MasterSessionStore.DEFAULT_CLUSTER_SECRET
        secretWrites.clear()
        claimResponder = { _, _ -> PairingClaim(ok = false, error = "no claimer configured") }
        context = ApplicationProvider.getApplicationContext()
        context.getSharedPreferences(MasterSessionStore.PREFS_NAME, Context.MODE_PRIVATE)
            .edit()
            .clear()
            .commit()
        store = MasterSessionStore(context, TestSecretProtector()) { now }
        discovery = FakeDiscovery()
        probe = FakeProbe()
        worker = FakeWorker()
        resolver = MasterEndpointResolver(probe, clock = { now })
        coordinator = MasterConnectionCoordinator(
            store = store,
            policy = DiscoveryPolicy(clock = { now }),
            discovery = discovery,
            resolver = resolver,
            clusterSecretProvider = { secret },
            clusterSecretWriter = {
                secret = it
                secretWrites.add(it)
            },
            worker = worker,
            claimer = PairingClaimer { masterAddr, code -> claimResponder(masterAddr, code) },
            clock = { now },
        )
    }

    @Test
    fun `chat only connect via remembered master starts no worker and skips scanning`() = runBlocking {
        store.saveSession(
            MasterSession(
                masterHostPort = "192.168.1.10:3000",
                linkKind = MasterLinkKind.LAN,
                apiToken = "tok-1",
            )
        )
        discovery.hostResponder = { host, source ->
            if (source == MasterCandidateSource.REMEMBERED && host == "192.168.1.10:3000") {
                candidate(host, MasterLinkKind.LAN, MasterCandidateSource.REMEMBERED)
            } else {
                null
            }
        }
        probe.responder = { _, _ -> EndpointProbe(reachable = true, httpStatus = 200, authRequired = true) }

        val state = coordinator.connect()

        val connected = state as MasterConnectionState.Connected
        assertFalse(connected.sharing)
        assertTrue(connected.verified)
        assertNotNull(connected.api)
        assertEquals("192.168.1.10:3000", connected.session.masterHostPort)
        assertEquals("tok-1", connected.session.apiToken)
        assertEquals(0, worker.starts.size)
        assertEquals(0, discovery.loopbackCalls.get())
        assertEquals(0, discovery.udpCalls.get())
        assertEquals(0, discovery.sweepCalls.get())
        assertEquals(listOf("http://192.168.1.10:3000" to "tok-1"), probe.calls.toList())
        assertEquals(listOf("192.168.1.10:3000" to MasterCandidateSource.REMEMBERED), discovery.probedHosts.toList())
        assertEquals(FIXED_NOW, store.loadSession()?.lastVerifiedEpochMs)
    }

    @Test
    fun `explicit chat only target connects without discovery or worker`() = runBlocking {
        probe.responder = { _, _ -> EndpointProbe(reachable = true, httpStatus = 200) }

        val state = coordinator.connect(
            ConnectRequest(explicitTarget = "192.168.1.20", sharePhone = false)
        )

        val connected = state as MasterConnectionState.Connected
        assertFalse(connected.sharing)
        assertEquals("192.168.1.20:3000", connected.session.masterHostPort)
        assertEquals("http://192.168.1.20:3000", connected.api?.baseUrl)
        assertEquals(0, worker.starts.size)
        assertEquals(0, discovery.loopbackCalls.get())
        assertEquals(0, discovery.udpCalls.get())
        assertEquals(0, discovery.sweepCalls.get())
        assertEquals(0, discovery.probedHosts.size)
        assertEquals(listOf("http://192.168.1.20:3000" to null), probe.calls.toList())
    }

    @Test
    fun `loopback is preferred over udp and chat only starts no worker`() = runBlocking {
        discovery.loopback = candidate(
            "127.0.0.1:3000",
            MasterLinkKind.USB_LOOPBACK,
            MasterCandidateSource.USB_LOOPBACK,
        )
        discovery.udp = candidate("192.168.1.7:3000", MasterLinkKind.LAN, MasterCandidateSource.UDP)
        probe.responder = { _, _ -> EndpointProbe(reachable = true, httpStatus = 200) }

        val state = coordinator.connect()

        val connected = state as MasterConnectionState.Connected
        assertFalse(connected.sharing)
        assertEquals("127.0.0.1:3000", connected.session.masterHostPort)
        assertEquals(MasterLinkKind.USB_LOOPBACK, connected.session.linkKind)
        assertEquals(MasterCandidateSource.USB_LOOPBACK, connected.candidate?.source)
        assertEquals(0, worker.starts.size)
        assertEquals(0, discovery.sweepCalls.get())
        assertEquals(1, discovery.loopbackCalls.get())
        assertEquals(1, discovery.udpCalls.get())
        // Only the winning candidate is health-probed.
        assertEquals(listOf("http://127.0.0.1:3000" to null), probe.calls.toList())
    }

    @Test
    fun `unhealthy remembered master falls back to udp and never moves its token`() = runBlocking {
        store.saveSession(
            MasterSession(
                masterHostPort = "192.168.1.10:3000",
                linkKind = MasterLinkKind.LAN,
                apiToken = "tok-a",
            )
        )
        discovery.hostResponder = { _, _ -> null }
        discovery.udp = candidate("192.168.1.7:3000", MasterLinkKind.LAN, MasterCandidateSource.UDP)
        probe.responder = { _, _ -> EndpointProbe(reachable = true, httpStatus = 200) }

        val state = coordinator.connect()

        val connected = state as MasterConnectionState.Connected
        assertEquals("192.168.1.7:3000", connected.session.masterHostPort)
        assertEquals(MasterCandidateSource.UDP, connected.candidate?.source)
        assertNull(connected.session.apiToken)
        assertNull(store.loadSession()?.apiToken)
        assertEquals(0, worker.starts.size)
        assertEquals(0, discovery.sweepCalls.get())
        assertEquals(listOf("http://192.168.1.7:3000" to null), probe.calls.toList())
    }

    @Test
    fun `remembered master answering beacon but failing health falls back without leaking token`() = runBlocking {
        store.saveSession(
            MasterSession(
                masterHostPort = "192.168.1.10:3000",
                linkKind = MasterLinkKind.LAN,
                apiToken = "tok-a",
            )
        )
        discovery.hostResponder = { host, source ->
            if (source == MasterCandidateSource.REMEMBERED && host == "192.168.1.10:3000") {
                candidate(host, MasterLinkKind.LAN, MasterCandidateSource.REMEMBERED)
            } else {
                null
            }
        }
        discovery.udp = candidate("192.168.1.7:3000", MasterLinkKind.LAN, MasterCandidateSource.UDP)
        probe.responder = { url, _ ->
            if (url.startsWith("http://192.168.1.7:3000")) {
                EndpointProbe(reachable = true, httpStatus = 200)
            } else {
                EndpointProbe(reachable = false, detail = "down")
            }
        }

        val state = coordinator.connect()

        val connected = state as MasterConnectionState.Connected
        assertEquals("192.168.1.7:3000", connected.session.masterHostPort)
        assertEquals(
            listOf(
                "http://192.168.1.10:3000" to "tok-a",
                "http://192.168.1.10:8080" to "tok-a",
                "http://192.168.1.7:3000" to null,
            ),
            probe.calls.toList(),
        )
        assertEquals(0, worker.starts.size)
    }

    @Test
    fun `remembered master with rejected token requires pairing and does not scan`() = runBlocking {
        store.saveSession(
            MasterSession(
                masterHostPort = "192.168.1.10:3000",
                linkKind = MasterLinkKind.LAN,
                apiToken = "expired",
            )
        )
        discovery.hostResponder = { host, source ->
            if (source == MasterCandidateSource.REMEMBERED) {
                candidate(host, MasterLinkKind.LAN, MasterCandidateSource.REMEMBERED)
            } else {
                null
            }
        }
        probe.responder = { _, _ ->
            EndpointProbe(
                reachable = false,
                httpStatus = 401,
                authRequired = true,
                bearerTokenRejected = true,
            )
        }

        val state = coordinator.connect()

        val pairing = state as MasterConnectionState.PairingRequired
        assertEquals(PairingRequirement.TOKEN_REQUIRED, pairing.requirement)
        assertEquals("192.168.1.10:3000", pairing.candidate.hostPort)
        assertEquals(0, discovery.loopbackCalls.get())
        assertEquals(0, discovery.udpCalls.get())
        assertEquals(0, discovery.sweepCalls.get())
        assertEquals(0, worker.starts.size)
    }

    @Test
    fun `loopback master with rejected token requires pairing and starts no worker`() = runBlocking {
        discovery.loopback = candidate(
            "127.0.0.1:3000",
            MasterLinkKind.USB_LOOPBACK,
            MasterCandidateSource.USB_LOOPBACK,
        )
        probe.responder = { _, _ ->
            EndpointProbe(
                reachable = false,
                httpStatus = 401,
                authRequired = true,
                bearerTokenRejected = true,
            )
        }

        val state = coordinator.connect()

        val pairing = state as MasterConnectionState.PairingRequired
        assertEquals(PairingRequirement.TOKEN_REQUIRED, pairing.requirement)
        assertEquals("127.0.0.1:3000", pairing.candidate.hostPort)
        assertEquals(0, worker.starts.size)
        assertNull(store.loadSession())
        // Rejections are not cached, so a retry after pairing probes again.
        assertNull(resolver.cachedSession)
    }

    @Test
    fun `sharing a LAN master with the default secret is refused before starting the worker`() = runBlocking {
        secret = MasterSessionStore.DEFAULT_CLUSTER_SECRET
        discovery.udp = candidate("192.168.1.7:3000", MasterLinkKind.LAN, MasterCandidateSource.UDP)
        probe.responder = { _, _ -> EndpointProbe(reachable = true, httpStatus = 200) }

        val state = coordinator.connect(ConnectRequest(sharePhone = true))

        val pairing = state as MasterConnectionState.PairingRequired
        assertEquals(PairingRequirement.SECURE_SECRET_REQUIRED, pairing.requirement)
        assertEquals("192.168.1.7:3000", pairing.candidate.hostPort)
        assertEquals(0, worker.starts.size)
        assertEquals("192.168.1.7:3000", store.loadSession()?.masterHostPort)
    }

    @Test
    fun `sharing a LAN master with a usable secret starts one worker and reconnects without restarting`() = runBlocking {
        secret = "real-cluster-secret"
        discovery.udp = candidate("192.168.1.7:3000", MasterLinkKind.LAN, MasterCandidateSource.UDP)
        probe.responder = { _, _ -> EndpointProbe(reachable = true, httpStatus = 200) }

        val first = coordinator.connect(ConnectRequest(sharePhone = true)) as MasterConnectionState.Connected

        assertTrue(first.sharing)
        assertEquals("192.168.1.7:3000", first.session.masterHostPort)
        assertEquals(1, worker.starts.size)
        assertEquals("192.168.1.7:3000", worker.starts[0].first.masterHostPort)
        assertEquals("real-cluster-secret", worker.starts[0].second)

        discovery.udp = null
        discovery.hostResponder = { host, source ->
            if (source == MasterCandidateSource.REMEMBERED && host == "192.168.1.7:3000") {
                candidate(host, MasterLinkKind.LAN, MasterCandidateSource.REMEMBERED)
            } else {
                null
            }
        }

        val second = coordinator.connect(ConnectRequest(sharePhone = true)) as MasterConnectionState.Connected

        assertTrue(second.sharing)
        assertEquals(1, worker.starts.size)
        assertEquals(listOf("start:192.168.1.7:3000"), worker.events.toList())
        assertEquals(1, discovery.loopbackCalls.get())
        assertEquals(1, discovery.udpCalls.get())
        assertEquals(1, probe.calls.size)
    }

    @Test
    fun `loopback sharing is allowed with the default secret`() = runBlocking {
        secret = MasterSessionStore.DEFAULT_CLUSTER_SECRET
        discovery.loopback = candidate(
            "127.0.0.1:3000",
            MasterLinkKind.USB_LOOPBACK,
            MasterCandidateSource.USB_LOOPBACK,
        )
        probe.responder = { _, _ -> EndpointProbe(reachable = true, httpStatus = 200) }

        val state = coordinator.connect(ConnectRequest(sharePhone = true)) as MasterConnectionState.Connected

        assertTrue(state.sharing)
        assertEquals(MasterLinkKind.USB_LOOPBACK, state.session.linkKind)
        assertEquals(1, worker.starts.size)
        assertEquals(MasterSessionStore.DEFAULT_CLUSTER_SECRET, worker.starts[0].second)
    }

    @Test
    fun `switching masters stops the old worker before starting the new one`() = runBlocking {
        secret = "real-cluster-secret"
        discovery.udp = candidate("192.168.1.7:3000", MasterLinkKind.LAN, MasterCandidateSource.UDP)
        probe.responder = { _, _ -> EndpointProbe(reachable = true, httpStatus = 200) }
        coordinator.connect(ConnectRequest(sharePhone = true))

        val state = coordinator.connect(
            ConnectRequest(explicitTarget = "192.168.1.20:3000", sharePhone = true)
        ) as MasterConnectionState.Connected

        assertTrue(state.sharing)
        assertEquals("192.168.1.20:3000", state.session.masterHostPort)
        assertEquals(2, worker.starts.size)
        assertEquals(
            listOf(
                "start:192.168.1.7:3000",
                "stop:switching master",
                "start:192.168.1.20:3000",
            ),
            worker.events.toList(),
        )
    }

    @Test
    fun `explicit chat only connect stops the worker of a shared master`() = runBlocking {
        secret = "real-cluster-secret"
        discovery.udp = candidate("192.168.1.7:3000", MasterLinkKind.LAN, MasterCandidateSource.UDP)
        probe.responder = { _, _ -> EndpointProbe(reachable = true, httpStatus = 200) }
        coordinator.connect(ConnectRequest(sharePhone = true))

        val state = coordinator.connect(
            ConnectRequest(explicitTarget = "192.168.1.20:3000", sharePhone = false)
        ) as MasterConnectionState.Connected

        assertFalse(state.sharing)
        assertEquals("192.168.1.20:3000", state.session.masterHostPort)
        assertEquals(1, worker.starts.size)
        assertEquals(
            listOf("start:192.168.1.7:3000", "stop:sharing disabled"),
            worker.events.toList(),
        )
    }

    @Test
    fun `interactive discovery with no master fails honestly without fabricating loopback`() = runBlocking {
        val state = coordinator.connect(ConnectRequest(sharePhone = true))

        val failed = state as MasterConnectionState.Failed
        assertTrue(failed.failure is ConnectFailure.NoMasterFound)
        assertNull(store.loadSession())
        assertEquals(0, worker.starts.size)
        assertEquals(1, discovery.loopbackCalls.get())
        assertEquals(1, discovery.udpCalls.get())
        assertEquals(1, discovery.sweepCalls.get())
        assertTrue(probe.calls.isEmpty())
    }

    @Test
    fun `headless legacy fallback connects loopback and starts the worker only when requested`() = runBlocking {
        val state = coordinator.connect(
            ConnectRequest(
                sharePhone = true,
                allowLegacyLoopbackFallback = true,
            )
        ) as MasterConnectionState.Connected

        assertTrue(state.sharing)
        assertNull(state.api)
        assertNull(state.candidate)
        assertFalse(state.verified)
        assertEquals("127.0.0.1:3000", state.session.masterHostPort)
        assertEquals(MasterLinkKind.USB_LOOPBACK, state.session.linkKind)
        assertEquals(1, worker.starts.size)
        assertEquals("127.0.0.1:3000", worker.starts[0].first.masterHostPort)
        assertEquals(MasterSessionStore.DEFAULT_CLUSTER_SECRET, worker.starts[0].second)
        assertEquals("127.0.0.1:3000", store.loadSession()?.masterHostPort)
        assertEquals(1, discovery.sweepCalls.get())
    }

    @Test
    fun `latest request wins and the superseded round starts no worker`() = runBlocking {
        secret = "real-secret"
        val gate = CompletableDeferred<Unit>()
        discovery.loopbackGate = gate
        discovery.loopback = candidate(
            "127.0.0.1:3000",
            MasterLinkKind.USB_LOOPBACK,
            MasterCandidateSource.USB_LOOPBACK,
        )
        discovery.udp = null
        probe.responder = { _, _ -> EndpointProbe(reachable = true, httpStatus = 200) }

        val first = async(Dispatchers.Default) {
            coordinator.connect(ConnectRequest(sharePhone = true))
        }
        withTimeout(3_000) {
            while (discovery.loopbackCalls.get() == 0) delay(5)
        }
        val second = async(Dispatchers.Default, start = CoroutineStart.UNDISPATCHED) {
            coordinator.connect(
                ConnectRequest(explicitTarget = "192.168.1.20:3000", sharePhone = true)
            )
        }
        gate.complete(Unit)

        val firstResult = first.await()
        val secondResult = second.await()

        assertFalse(firstResult is MasterConnectionState.Connected)
        val connected = secondResult as MasterConnectionState.Connected
        assertEquals("192.168.1.20:3000", connected.session.masterHostPort)
        assertEquals("192.168.1.20:3000", (coordinator.state.value as MasterConnectionState.Connected).session.masterHostPort)
        assertEquals(1, worker.starts.size)
        assertEquals("192.168.1.20:3000", worker.starts[0].first.masterHostPort)
        assertTrue(probe.calls.none { it.first.contains("127.0.0.1") })
        assertEquals(listOf("http://192.168.1.20:3000" to null), probe.calls.toList())
    }

    @Test
    fun `forget stops the worker clears pairing and preserves preferences`() = runBlocking {
        secret = "real-cluster-secret"
        store.setSharePhoneEnabled(true)
        context.getSharedPreferences(MasterSessionStore.PREFS_NAME, Context.MODE_PRIVATE)
            .edit()
            .putInt("lmk_backoff_percent", 25)
            .commit()
        discovery.udp = candidate("192.168.1.7:3000", MasterLinkKind.LAN, MasterCandidateSource.UDP)
        probe.responder = { _, _ -> EndpointProbe(reachable = true, httpStatus = 200) }
        coordinator.connect() as MasterConnectionState.Connected
        assertNotNull(resolver.cachedSession)

        val state = coordinator.forget()

        assertEquals(MasterConnectionState.Idle, state)
        assertNull(store.loadSession())
        assertNull(resolver.cachedSession)
        assertTrue(store.loadPreferences().sharePhoneEnabled)
        assertEquals(
            25,
            context.getSharedPreferences(MasterSessionStore.PREFS_NAME, Context.MODE_PRIVATE)
                .getInt("lmk_backoff_percent", -1),
        )
        assertEquals(
            listOf("start:192.168.1.7:3000", "stop:master forgotten"),
            worker.events.toList(),
        )
    }

    @Test
    fun `pairQr claims a code and stores the returned secret and token`() = runBlocking {
        secret = MasterSessionStore.DEFAULT_CLUSTER_SECRET
        var claimedAddr: String? = null
        var claimedCode: String? = null
        claimResponder = { addr, code ->
            claimedAddr = addr
            claimedCode = code
            PairingClaim(
                ok = true,
                endpoint = "192.168.1.30:3000",
                apiToken = "tok-claimed",
                clusterSecret = "claimed-secret",
                httpStatus = 200,
                workerControlToken = "sil_wctl_claimed",
            )
        }
        probe.responder = { url, _ ->
            if (url == "http://192.168.1.30:3000") {
                EndpointProbe(reachable = true, httpStatus = 200, authRequired = true)
            } else {
                EndpointProbe(reachable = false)
            }
        }

        val state = coordinator.pairQr(
            "clusterd://pair?master=192.168.1.30:3000&code=abc123",
            sharePhone = true,
        ) as MasterConnectionState.Connected

        assertTrue(state.sharing)
        assertEquals("192.168.1.30:3000", state.session.masterHostPort)
        assertEquals("tok-claimed", state.session.apiToken)
        assertEquals("sil_wctl_claimed", state.session.workerControlToken)
        assertEquals("sil_wctl_claimed", store.loadSession()?.workerControlToken)
        assertEquals("192.168.1.30:3000", claimedAddr)
        assertEquals("abc123", claimedCode)
        assertEquals(listOf("claimed-secret"), secretWrites)
        assertEquals("claimed-secret", secret)
        assertEquals(1, worker.starts.size)
        assertEquals("claimed-secret", worker.starts[0].second)
        assertEquals("tok-claimed", worker.starts[0].first.apiToken)
        assertEquals("sil_wctl_claimed", worker.starts[0].first.workerControlToken)
        assertEquals(listOf("http://192.168.1.30:3000" to "tok-claimed"), probe.calls.toList())
    }

    @Test
    fun `pairQr claim rejection fails without saving or starting`() = runBlocking {
        claimResponder = { _, _ ->
            PairingClaim(ok = false, httpStatus = 403, error = "expired")
        }

        val state = coordinator.pairQr(
            "clusterd://pair?master=192.168.1.30:3000&code=old",
            sharePhone = true,
        )

        val failed = state as MasterConnectionState.Failed
        val rejection = failed.failure as ConnectFailure.PairingRejected
        assertEquals(403, rejection.httpStatus)
        assertEquals("expired", rejection.reason)
        assertNull(store.loadSession())
        assertEquals(0, worker.starts.size)
        assertTrue(secretWrites.isEmpty())
        assertTrue(probe.calls.isEmpty())
    }

    @Test
    fun `pairQr with rejected token requires pairing and writes no secret`() = runBlocking {
        secret = MasterSessionStore.DEFAULT_CLUSTER_SECRET
        claimResponder = { _, _ ->
            PairingClaim(
                ok = true,
                endpoint = "192.168.1.30:3000",
                apiToken = null,
                clusterSecret = "claimed-secret",
                httpStatus = 200,
            )
        }
        probe.responder = { _, _ ->
            EndpointProbe(
                reachable = false,
                httpStatus = 401,
                authRequired = true,
                bearerTokenRejected = true,
            )
        }

        val state = coordinator.pairQr(
            "clusterd://pair?master=192.168.1.30:3000&code=abc",
            sharePhone = true,
        )

        val pairing = state as MasterConnectionState.PairingRequired
        assertEquals(PairingRequirement.TOKEN_REQUIRED, pairing.requirement)
        assertEquals("192.168.1.30:3000", pairing.candidate.hostPort)
        assertTrue(secretWrites.isEmpty())
        assertEquals(MasterSessionStore.DEFAULT_CLUSTER_SECRET, secret)
        assertNull(store.loadSession())
        assertEquals(0, worker.starts.size)
        assertNull(resolver.cachedSession)
    }

    @Test
    fun `pairQr accepts a legacy plain host payload as chat only`() = runBlocking {
        secret = MasterSessionStore.DEFAULT_CLUSTER_SECRET
        probe.responder = { _, _ -> EndpointProbe(reachable = true, httpStatus = 200) }

        val state = coordinator.pairQr("192.168.1.30:3000", sharePhone = false)

        val connected = state as MasterConnectionState.Connected
        assertEquals("192.168.1.30:3000", connected.session.masterHostPort)
        assertEquals(MasterCandidateSource.EXPLICIT, connected.candidate?.source)
        assertFalse(connected.sharing)
        assertTrue(secretWrites.isEmpty())
        assertEquals(MasterSessionStore.DEFAULT_CLUSTER_SECRET, secret)
        assertEquals(0, worker.starts.size)
        assertEquals(0, discovery.loopbackCalls.get())
        assertEquals(0, discovery.udpCalls.get())
        assertEquals(0, discovery.sweepCalls.get())
        assertEquals(listOf("http://192.168.1.30:3000" to null), probe.calls.toList())
    }

    @Test
    fun `pairQr with plain host and sharing refuses without a secure secret`() = runBlocking {
        secret = MasterSessionStore.DEFAULT_CLUSTER_SECRET
        probe.responder = { _, _ -> EndpointProbe(reachable = true, httpStatus = 200) }

        val state = coordinator.pairQr("192.168.1.30:3000", sharePhone = true)

        val pairing = state as MasterConnectionState.PairingRequired
        assertEquals(PairingRequirement.SECURE_SECRET_REQUIRED, pairing.requirement)
        // The chat session is still saved even though sharing is refused.
        assertEquals("192.168.1.30:3000", store.loadSession()?.masterHostPort)
        assertTrue(secretWrites.isEmpty())
        assertEquals(0, worker.starts.size)
    }

    @Test
    fun `pairQr normalizes a plain host without a port`() = runBlocking {
        probe.responder = { _, _ -> EndpointProbe(reachable = true, httpStatus = 200) }

        val state = coordinator.pairQr("192.168.1.31", sharePhone = false)

        val connected = state as MasterConnectionState.Connected
        assertEquals("192.168.1.31:3000", connected.session.masterHostPort)
        assertEquals(listOf("http://192.168.1.31:3000" to null), probe.calls.toList())
    }

    @Test
    fun `pairQr rejects a malformed payload as invalid without probing`() = runBlocking {
        val state = coordinator.pairQr("not a valid host", sharePhone = false)

        val failed = state as MasterConnectionState.Failed
        assertTrue(failed.failure is ConnectFailure.InvalidQr)
        assertTrue(probe.calls.isEmpty())
        assertNull(store.loadSession())
        assertEquals(0, worker.starts.size)
    }

    @Test
    fun `setShareEnabled toggles the worker for a chat only connected master`() = runBlocking {
        secret = "real-secret"
        discovery.udp = candidate("192.168.1.7:3000", MasterLinkKind.LAN, MasterCandidateSource.UDP)
        probe.responder = { _, _ -> EndpointProbe(reachable = true, httpStatus = 200) }
        val chat = coordinator.connect() as MasterConnectionState.Connected
        assertFalse(chat.sharing)
        assertEquals(0, worker.starts.size)

        val sharing = coordinator.setShareEnabled(true) as MasterConnectionState.Connected

        assertTrue(sharing.sharing)
        assertTrue(store.loadPreferences().sharePhoneEnabled)
        assertEquals(1, worker.starts.size)
        assertEquals("real-secret", worker.starts[0].second)

        val stopped = coordinator.setShareEnabled(false) as MasterConnectionState.Connected

        assertFalse(stopped.sharing)
        assertFalse(store.loadPreferences().sharePhoneEnabled)
        assertEquals(
            listOf("start:192.168.1.7:3000", "stop:sharing disabled"),
            worker.events.toList(),
        )
    }

    @Test
    fun `setShareEnabled with default secret on LAN requires secure pairing`() = runBlocking {
        secret = MasterSessionStore.DEFAULT_CLUSTER_SECRET
        discovery.udp = candidate("192.168.1.7:3000", MasterLinkKind.LAN, MasterCandidateSource.UDP)
        probe.responder = { _, _ -> EndpointProbe(reachable = true, httpStatus = 200) }
        coordinator.connect() as MasterConnectionState.Connected

        val state = coordinator.setShareEnabled(true)

        val pairing = state as MasterConnectionState.PairingRequired
        assertEquals(PairingRequirement.SECURE_SECRET_REQUIRED, pairing.requirement)
        assertEquals("192.168.1.7:3000", pairing.candidate.hostPort)
        assertTrue(store.loadPreferences().sharePhoneEnabled)
        assertEquals(0, worker.starts.size)
    }

    @Test
    fun `markWorkerDegraded parks a sharing connection and markWorkerRestored restores it`() = runBlocking {
        secret = "real-cluster-secret"
        discovery.udp = candidate("192.168.1.7:3000", MasterLinkKind.LAN, MasterCandidateSource.UDP)
        probe.responder = { _, _ -> EndpointProbe(reachable = true, httpStatus = 200) }
        val sharing = coordinator.connect(ConnectRequest(sharePhone = true)) as MasterConnectionState.Connected
        assertTrue(sharing.sharing)

        coordinator.markWorkerDegraded("worker crashed")

        val degraded = coordinator.state.value as MasterConnectionState.Degraded
        assertEquals("worker crashed", degraded.reason)
        assertEquals("192.168.1.7:3000", degraded.session.masterHostPort)
        assertEquals(sharing.api, degraded.api)
        assertEquals(sharing.candidate, degraded.candidate)

        coordinator.markWorkerRestored()

        val restored = coordinator.state.value as MasterConnectionState.Connected
        assertTrue(restored.sharing)
        assertEquals("192.168.1.7:3000", restored.session.masterHostPort)
        assertEquals(sharing.api, restored.api)
    }

    @Test
    fun `markWorkerDegraded is a no-op for a chat-only connection`() = runBlocking {
        secret = "real-cluster-secret"
        discovery.udp = candidate("192.168.1.7:3000", MasterLinkKind.LAN, MasterCandidateSource.UDP)
        probe.responder = { _, _ -> EndpointProbe(reachable = true, httpStatus = 200) }
        coordinator.connect() as MasterConnectionState.Connected // chat-only

        coordinator.markWorkerDegraded("worker crashed")

        val still = coordinator.state.value as MasterConnectionState.Connected
        assertFalse(still.sharing)
    }

    @Test
    fun `markWorkerRestored is a no-op unless degraded`() = runBlocking {
        secret = "real-cluster-secret"
        discovery.udp = candidate("192.168.1.7:3000", MasterLinkKind.LAN, MasterCandidateSource.UDP)
        probe.responder = { _, _ -> EndpointProbe(reachable = true, httpStatus = 200) }
        coordinator.connect(ConnectRequest(sharePhone = true)) as MasterConnectionState.Connected

        coordinator.markWorkerRestored() // not degraded -> no-op

        assertTrue((coordinator.state.value as MasterConnectionState.Connected).sharing)
    }

    @Test
    fun `markShareStartFailed drops a sharing connection and re-arms a later start`() = runBlocking {
        secret = "real-cluster-secret"
        discovery.udp = candidate("192.168.1.7:3000", MasterLinkKind.LAN, MasterCandidateSource.UDP)
        probe.responder = { _, _ -> EndpointProbe(reachable = true, httpStatus = 200) }
        val sharing = coordinator.connect(ConnectRequest(sharePhone = true)) as MasterConnectionState.Connected
        assertTrue(sharing.sharing)
        val startsAfterConnect = worker.starts.size

        coordinator.markShareStartFailed("192.168.1.7:3000")

        val dropped = coordinator.state.value as MasterConnectionState.Connected
        assertFalse(dropped.sharing)
        assertEquals("192.168.1.7:3000", dropped.session.masterHostPort)

        // The runtime never came up, so a later share toggle must re-attempt the start
        // instead of short-circuiting as "already running for this master".
        coordinator.setShareEnabled(true)
        assertTrue((coordinator.state.value as MasterConnectionState.Connected).sharing)
        assertEquals(startsAfterConnect + 1, worker.starts.size)
    }

    @Test
    fun `markShareStartFailed is a no-op for a chat-only connection`() = runBlocking {
        secret = "real-cluster-secret"
        discovery.udp = candidate("192.168.1.7:3000", MasterLinkKind.LAN, MasterCandidateSource.UDP)
        probe.responder = { _, _ -> EndpointProbe(reachable = true, httpStatus = 200) }
        coordinator.connect() as MasterConnectionState.Connected // chat-only

        coordinator.markShareStartFailed("192.168.1.7:3000")

        val still = coordinator.state.value as MasterConnectionState.Connected
        assertFalse(still.sharing)
    }

    @Test
    fun `markShareStartFailed does not clobber a different master`() = runBlocking {
        secret = "real-cluster-secret"
        discovery.udp = candidate("192.168.1.7:3000", MasterLinkKind.LAN, MasterCandidateSource.UDP)
        probe.responder = { _, _ -> EndpointProbe(reachable = true, httpStatus = 200) }
        coordinator.connect(ConnectRequest(sharePhone = true)) as MasterConnectionState.Connected

        coordinator.markShareStartFailed("10.0.0.99:3000") // a different master

        val still = coordinator.state.value as MasterConnectionState.Connected
        assertTrue(still.sharing)
        assertEquals("192.168.1.7:3000", still.session.masterHostPort)
    }

    @Test
    fun `cachedMasterSession exposes the resolved endpoint and noteAuthRejected clears it`() = runBlocking {
        discovery.udp = candidate("192.168.1.7:3000", MasterLinkKind.LAN, MasterCandidateSource.UDP)
        probe.responder = { _, _ -> EndpointProbe(reachable = true, httpStatus = 200) }
        coordinator.connect() as MasterConnectionState.Connected

        val session = coordinator.cachedMasterSession()
        assertNotNull(session)
        assertEquals("http://192.168.1.7:3000", session!!.baseUrl)

        coordinator.noteAuthRejected()

        assertNull(coordinator.cachedMasterSession())
    }

    @Test
    fun `noteAuthRejected surfaces TOKEN_REQUIRED from a connected session`() = runBlocking {
        discovery.udp = candidate("192.168.1.7:3000", MasterLinkKind.LAN, MasterCandidateSource.UDP)
        probe.responder = { _, _ -> EndpointProbe(reachable = true, httpStatus = 200) }
        coordinator.connect() as MasterConnectionState.Connected

        coordinator.noteAuthRejected()

        val pairing = coordinator.state.value as MasterConnectionState.PairingRequired
        assertEquals(PairingRequirement.TOKEN_REQUIRED, pairing.requirement)
        assertEquals("192.168.1.7:3000", pairing.candidate.hostPort)
    }

    @Test
    fun `noteAuthRejected surfaces TOKEN_REQUIRED from a degraded session`() = runBlocking {
        secret = "real-cluster-secret"
        discovery.udp = candidate("192.168.1.7:3000", MasterLinkKind.LAN, MasterCandidateSource.UDP)
        probe.responder = { _, _ -> EndpointProbe(reachable = true, httpStatus = 200) }
        coordinator.connect(ConnectRequest(sharePhone = true)) as MasterConnectionState.Connected
        coordinator.markWorkerDegraded("worker crashed")

        coordinator.noteAuthRejected()

        val pairing = coordinator.state.value as MasterConnectionState.PairingRequired
        assertEquals(PairingRequirement.TOKEN_REQUIRED, pairing.requirement)
        assertEquals("192.168.1.7:3000", pairing.candidate.hostPort)
        assertEquals("stop:master token rejected", worker.events.last())
    }

    @Test
    fun `noteAuthRejected stops the active sharing worker`() = runBlocking {
        secret = "real-cluster-secret"
        discovery.udp = candidate("192.168.1.7:3000", MasterLinkKind.LAN, MasterCandidateSource.UDP)
        probe.responder = { _, _ -> EndpointProbe(reachable = true, httpStatus = 200) }
        val sharing = coordinator.connect(ConnectRequest(sharePhone = true)) as MasterConnectionState.Connected
        assertTrue(sharing.sharing)
        assertEquals(listOf("start:192.168.1.7:3000"), worker.events.toList())

        coordinator.noteAuthRejected()

        assertTrue(coordinator.state.value is MasterConnectionState.PairingRequired)
        assertEquals("stop:master token rejected", worker.events.last())
        // The coordinator no longer believes a worker is active for this master.
        assertEquals(1, worker.starts.size)
    }

    @Test
    fun `noteAuthRejected is a no-op when idle`() = runBlocking {
        coordinator.noteAuthRejected()

        assertEquals(MasterConnectionState.Idle, coordinator.state.value)
        assertNull(coordinator.cachedMasterSession())
    }

    @Test
    fun `sharePhone false override keeps chat only even when sharing pref is enabled`() = runBlocking {
        secret = "real-secret"
        store.setSharePhoneEnabled(true)
        discovery.udp = candidate("192.168.1.7:3000", MasterLinkKind.LAN, MasterCandidateSource.UDP)
        probe.responder = { _, _ -> EndpointProbe(reachable = true, httpStatus = 200) }

        val state = coordinator.connect(
            ConnectRequest(sharePhone = false)
        ) as MasterConnectionState.Connected

        assertFalse(state.sharing)
        assertEquals(0, worker.starts.size)
        assertTrue(store.loadPreferences().sharePhoneEnabled)
    }

    @Test
    fun `unattached worker controller fails instead of pretending to share`() = runBlocking {
        secret = "real-secret"
        val noWorker = MasterConnectionCoordinator(
            store = store,
            policy = DiscoveryPolicy(clock = { now }),
            discovery = discovery,
            resolver = resolver,
            clusterSecretProvider = { secret },
            clusterSecretWriter = { secret = it },
            worker = null,
            clock = { now },
        )
        discovery.udp = candidate("192.168.1.7:3000", MasterLinkKind.LAN, MasterCandidateSource.UDP)
        probe.responder = { _, _ -> EndpointProbe(reachable = true, httpStatus = 200) }

        val state = noWorker.connect(ConnectRequest(sharePhone = true))

        val failed = state as MasterConnectionState.Failed
        val failure = failed.failure as ConnectFailure.WorkerVerifyFailed
        assertEquals("Worker controller not attached", failure.reason)
        assertEquals("192.168.1.7:3000", store.loadSession()?.masterHostPort)
    }

    @Test
    fun `sweep candidate connects when no fast path answers`() = runBlocking {
        discovery.sweep = candidate(
            "192.168.1.42:3000",
            MasterLinkKind.LAN,
            MasterCandidateSource.BEACON_SWEEP,
        )
        probe.responder = { _, _ -> EndpointProbe(reachable = true, httpStatus = 200) }

        val state = coordinator.connect() as MasterConnectionState.Connected

        assertEquals("192.168.1.42:3000", state.session.masterHostPort)
        assertEquals(MasterCandidateSource.BEACON_SWEEP, state.candidate?.source)
        assertEquals(1, discovery.sweepCalls.get())
        assertEquals(0, worker.starts.size)
    }

    @Test
    fun `sweep skipped when loopback candidate answered but failed health`() = runBlocking {
        discovery.loopback = candidate(
            "127.0.0.1:3000",
            MasterLinkKind.USB_LOOPBACK,
            MasterCandidateSource.USB_LOOPBACK,
        )
        probe.responder = { _, _ -> EndpointProbe(reachable = false) }

        val state = coordinator.connect()

        val failed = state as MasterConnectionState.Failed
        assertTrue(failed.failure is ConnectFailure.NoMasterFound)
        assertEquals(0, discovery.sweepCalls.get())
    }

    @Test
    fun `sweep is rate limited for 60s and user initiated resets it`() = runBlocking {
        discovery.sweep = null

        assertTrue((coordinator.connect() as MasterConnectionState.Failed).failure is ConnectFailure.NoMasterFound)
        assertEquals(1, discovery.sweepCalls.get())

        now += 30_000L
        coordinator.connect()
        assertEquals(1, discovery.sweepCalls.get())

        coordinator.connect(ConnectRequest(userInitiated = true))
        assertEquals(2, discovery.sweepCalls.get())

        now += 60_000L
        coordinator.connect()
        assertEquals(3, discovery.sweepCalls.get())
    }

    private fun candidate(
        hostPort: String,
        linkKind: MasterLinkKind,
        source: MasterCandidateSource,
    ): MasterCandidate = MasterCandidate(
        hostPort = hostPort,
        linkKind = linkKind,
        source = source,
        authRequired = false,
    )

    private class FakeDiscovery : MasterDiscovery {
        var loopback: MasterCandidate? = null
        var udp: MasterCandidate? = null
        var sweep: MasterCandidate? = null
        var loopbackGate: CompletableDeferred<Unit>? = null
        var hostResponder: (String, MasterCandidateSource) -> MasterCandidate? = { _, _ -> null }
        val loopbackCalls = AtomicInteger(0)
        val udpCalls = AtomicInteger(0)
        val sweepCalls = AtomicInteger(0)
        val probedHosts: MutableList<Pair<String, MasterCandidateSource>> =
            Collections.synchronizedList(mutableListOf())

        override suspend fun probeLoopback(): MasterCandidate? {
            loopbackCalls.incrementAndGet()
            loopbackGate?.await()
            return loopback
        }

        override suspend fun probeHost(
            hostPort: String,
            source: MasterCandidateSource,
        ): MasterCandidate? {
            probedHosts.add(hostPort to source)
            return hostResponder(hostPort, source)
        }

        override suspend fun discoverViaUdp(): MasterCandidate? {
            udpCalls.incrementAndGet()
            return udp
        }

        override suspend fun sweepSubnet(
            policy: DiscoveryPolicy,
            roundStartedAtMs: Long,
        ): MasterCandidate? {
            sweepCalls.incrementAndGet()
            return sweep
        }
    }

    private class FakeProbe : EndpointProbeFn {
        var responder: suspend (String, String?) -> EndpointProbe = { _, _ ->
            EndpointProbe(reachable = false)
        }
        val calls: MutableList<Pair<String, String?>> =
            Collections.synchronizedList(mutableListOf())

        override suspend fun probe(baseUrl: String, bearerToken: String?): EndpointProbe {
            calls.add(baseUrl to bearerToken)
            return responder(baseUrl, bearerToken)
        }
    }

    private class FakeWorker : WorkerController {
        var startResult: WorkerStartResult = WorkerStartResult.Started
        val events: MutableList<String> = Collections.synchronizedList(mutableListOf())
        val starts: MutableList<Pair<MasterSession, String>> =
            Collections.synchronizedList(mutableListOf())

        override suspend fun startWorker(
            session: MasterSession,
            clusterSecret: String,
        ): WorkerStartResult {
            events.add("start:${session.masterHostPort}")
            starts.add(session to clusterSecret)
            return startResult
        }

        override suspend fun stopWorker(reason: String) {
            events.add("stop:$reason")
        }
    }

    companion object {
        private const val FIXED_NOW = 1_000_000L
    }
}
