package com.example.service.connect

import android.content.Context
import com.example.data.SilicaPreferencesRepository
import com.example.service.rpc.MasterRegistrationLoop
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import java.util.concurrent.atomic.AtomicLong

/**
 * Process-wide owner of "which master is this phone connected to".
 *
 * Guarantees:
 * - Single-flight: one connect/pair/forget round runs at a time (mutex).
 * - Latest-request-wins: every request takes a generation ticket; a round that
 *   was superseded aborts before publishing state or starting the worker.
 * - Sticky remembered master: a healthy stored session connects without UDP or
 *   subnet scanning.
 * - Candidate preference during discovery: loopback > UDP > beacon sweep.
 * - Chat-only by default: only an enabled share preference (or explicit
 *   headless provisioning) can start the worker runtime.
 * - No fabricated connections: interactive discovery with no master returns
 *   [ConnectFailure.NoMasterFound]; only explicit headless provisioning keeps
 *   the legacy loopback-ready fallback.
 * - Secrets never move across masters: a stored bearer token is only sent to
 *   the exact normalized host:port it was paired with.
 */
class MasterConnectionCoordinator(
    private val store: MasterSessionStore,
    private val policy: DiscoveryPolicy,
    private val discovery: MasterDiscovery,
    private val resolver: MasterEndpointResolver,
    private val clusterSecretProvider: suspend () -> String,
    private val clusterSecretWriter: suspend (String) -> Unit,
    worker: WorkerController? = null,
    private val claimer: PairingClaimer = PairingClaimer { _, _ ->
        PairingClaim(ok = false, httpStatus = 0, error = "Pairing claim not configured")
    },
    private val clock: () -> Long = System::currentTimeMillis,
) {
    @Volatile
    private var workerController: WorkerController = worker ?: UnattachedWorkerController

    private val _state = MutableStateFlow<MasterConnectionState>(MasterConnectionState.Idle)
    val state: StateFlow<MasterConnectionState> = _state.asStateFlow()

    private val mutex = Mutex()
    private val generation = AtomicLong(0L)

    /** Master whose worker runtime this coordinator started, or null when stopped. */
    @Volatile
    private var activeWorkerSession: MasterSession? = null

    /** Called by `RpcService` once it can drive the worker runtime. */
    fun attachWorker(controller: WorkerController) {
        workerController = controller
    }

    /** Called when the service that drove the worker is destroyed. */
    fun detachWorker(controller: WorkerController) {
        if (workerController === controller) {
            workerController = UnattachedWorkerController
        }
    }

    /**
     * Called when the worker runtime stops outside the coordinator (legacy stop
     * actions, recents swipe, or service destruction) so the next connect does
     * not assume a worker is still running for the same master.
     */
    fun noteWorkerRuntimeStopped() {
        activeWorkerSession = null
    }

    /**
     * Called when the shared worker runtime dies unexpectedly while the connection
     * still believes it is sharing. The chat endpoint may be fine; only the worker
     * runtime is degraded, so park in [MasterConnectionState.Degraded] carrying the
     * [MasterConnectionState.Connected] payload instead of showing a stale
     * "connected + sharing" badge. No-op unless currently sharing.
     */
    fun markWorkerDegraded(reason: String) {
        _state.update { current ->
            if (current is MasterConnectionState.Connected && current.sharing) {
                MasterConnectionState.Degraded(
                    session = current.session,
                    api = current.api,
                    candidate = current.candidate,
                    reason = reason,
                )
            } else {
                current
            }
        }
    }

    /**
     * Called when a previously-degraded worker runtime is back up (the watchdog
     * loop's restart logs "Starting RPC server"). Restores the carried
     * [MasterConnectionState.Connected] with sharing re-enabled and re-arms
     * [activeWorkerSession] so a later stop/share-toggle still tracks the runtime
     * that restarted outside [startWorkerFor]. No-op unless currently
     * [MasterConnectionState.Degraded].
     */
    fun markWorkerRestored() {
        var restoredSession: MasterSession? = null
        _state.update { current ->
            if (current is MasterConnectionState.Degraded) {
                restoredSession = current.session
                MasterConnectionState.Connected(
                    session = current.session,
                    api = current.api,
                    candidate = current.candidate,
                    sharing = true,
                )
            } else {
                current
            }
        }
        restoredSession?.let { activeWorkerSession = it }
    }

    /**
     * Called when a coordinator-driven share *start* fails before the runtime reaches
     * Running — the supervisor's single bounded `WorkerRuntimeSupervisor.startShared`
     * attempt returned false. The connection itself is healthy (only the share attempt
     * failed), so this drops back to [MasterConnectionState.Connected] with
     * `sharing = false` and clears [activeWorkerSession]: the runtime never came up, so
     * a later share toggle must not be treated as a no-op "already running". No-op
     * unless currently Connected+sharing for the same master, so a failed start for a
     * previous master can never clobber a newer one. The failure reason is logged by the
     * caller. Distinct from [markWorkerDegraded], which parks a previously-running
     * worker that went offline.
     */
    fun markShareStartFailed(masterHostPort: String) {
        var failed = false
        _state.update { current ->
            if (current is MasterConnectionState.Connected && current.sharing &&
                sameMaster(current.session.masterHostPort, masterHostPort)
            ) {
                failed = true
                current.copy(sharing = false)
            } else {
                current
            }
        }
        if (failed) {
            activeWorkerSession = null
        }
    }

    /**
     * The last resolver-verified healthy endpoint (`baseUrl` + bearer token) for this
     * master, or null when none has been resolved yet. Data-plane calls (health,
     * models, cluster state, chat) should target this instead of re-probing :3000/:8080
     * every poll — the resolver already picked the live port and classified auth at
     * connect time. Returns null after [noteAuthRejected] invalidates the cache.
     */
    fun cachedMasterSession(): MasterApiSession? = resolver.cachedSession

    /**
     * Called when a data-plane call gets a 401/403 — the master now rejects the stored
     * bearer token. Invalidate the cached endpoint (so the next connect re-probes fresh),
     * stop any shared worker so the phone stops advertising itself to a master it is no
     * longer paired with, and surface [PairingRequirement.TOKEN_REQUIRED] instead of a
     * vague "unreachable". No-op unless currently Connected or Degraded.
     */
    suspend fun noteAuthRejected() = mutex.withLock {
        resolver.invalidate()
        val current = _state.value
        val session: MasterSession? = when (current) {
            is MasterConnectionState.Connected -> current.session
            is MasterConnectionState.Degraded -> current.session
            else -> null
        }
        val candidate: MasterCandidate? = when (current) {
            is MasterConnectionState.Connected -> current.candidate
            is MasterConnectionState.Degraded -> current.candidate
            else -> null
        }
        if (session != null) {
            stopActiveWorker("master token rejected")
            _state.value = MasterConnectionState.PairingRequired(
                candidate = candidate ?: explicitCandidate(session.masterHostPort),
                requirement = PairingRequirement.TOKEN_REQUIRED,
            )
        }
    }

    suspend fun connect(request: ConnectRequest = ConnectRequest()): MasterConnectionState {
        val ticket = generation.incrementAndGet()
        return mutex.withLock {
            if (isStale(ticket)) return@withLock _state.value
            runConnect(request, ticket)
        }
    }

    suspend fun pairQr(rawQr: String, sharePhone: Boolean? = null): MasterConnectionState {
        val ticket = generation.incrementAndGet()
        return mutex.withLock {
            if (isStale(ticket)) return@withLock _state.value
            runPairQr(rawQr, sharePhone, ticket)
        }
    }

    /**
     * Persists the "share this phone" switch and, when already connected,
     * starts or stops the worker accordingly. Does not supersede an in-flight
     * connect: it waits for that round and then applies to its result.
     */
    suspend fun setShareEnabled(enabled: Boolean): MasterConnectionState = mutex.withLock {
        store.setSharePhoneEnabled(enabled)
        val current = _state.value
        if (!enabled) {
            stopActiveWorker("sharing disabled")
            if (current is MasterConnectionState.Connected && current.sharing) {
                _state.value = current.copy(sharing = false)
            }
            return@withLock _state.value
        }
        if (current !is MasterConnectionState.Connected || current.sharing) {
            return@withLock current
        }
        val secret = readClusterSecret()
        if (!canShareSession(current.session, secret)) {
            _state.value = MasterConnectionState.PairingRequired(
                candidate = current.candidate ?: explicitCandidate(current.session.masterHostPort),
                requirement = PairingRequirement.SECURE_SECRET_REQUIRED,
            )
            return@withLock _state.value
        }
        when (val start = startWorkerFor(current.session, secret)) {
            is WorkerStartResult.Started -> {
                _state.value = current.copy(sharing = true)
            }
            is WorkerStartResult.Failed -> {
                _state.value = MasterConnectionState.Failed(ConnectFailure.WorkerVerifyFailed(start.reason))
            }
        }
        _state.value
    }

    /** Forgets the pairing, stops a worker we started, and returns to Idle. */
    suspend fun forget(): MasterConnectionState {
        val ticket = generation.incrementAndGet()
        return mutex.withLock {
            if (isStale(ticket)) return@withLock _state.value
            store.clearSession()
            resolver.invalidate()
            stopActiveWorker("master forgotten")
            _state.value = MasterConnectionState.Idle
            _state.value
        }
    }

    private suspend fun runConnect(
        request: ConnectRequest,
        ticket: Long,
    ): MasterConnectionState {
        val prefs = store.loadPreferences()
        val shareRequested = request.sharePhone ?: prefs.sharePhoneEnabled
        val storedSession = store.loadSession()
        val secret = readClusterSecret()

        if (!request.explicitTarget.isNullOrBlank()) {
            return runExplicitConnect(
                rawTarget = request.explicitTarget,
                shareRequested = shareRequested,
                storedSession = storedSession,
                secret = secret,
                ticket = ticket,
            )
        }

        publishIfCurrent(ticket, MasterConnectionState.Searching(userInitiated = request.userInitiated))

        // 1. Sticky remembered master: healthy means no UDP and no subnet scan.
        if (storedSession != null) {
            val rememberedHit = safeCall {
                discovery.probeHost(storedSession.masterHostPort, MasterCandidateSource.REMEMBERED)
            }
            if (isStale(ticket)) return _state.value
            if (rememberedHit != null) {
                when (val outcome = resolveCandidate(rememberedHit, storedSession)) {
                    is CandidateOutcome.Usable -> {
                        if (isStale(ticket)) return _state.value
                        return finishConnected(outcome.candidate, outcome.api, shareRequested, secret, ticket)
                    }
                    is CandidateOutcome.TokenRejected -> {
                        if (isStale(ticket)) return _state.value
                        return publishIfCurrent(
                            ticket,
                            MasterConnectionState.PairingRequired(
                                outcome.candidate,
                                PairingRequirement.TOKEN_REQUIRED,
                            ),
                        )
                    }
                    CandidateOutcome.Unreachable -> Unit
                }
            }
        }

        // 2. Fast concurrent discovery: ADB loopback tunnel and UDP broadcast.
        val roundStartedAtMs = clock()
        val fastHits = coroutineScope {
            val loopback = async { safeCall { discovery.probeLoopback() } }
            val udp = async { safeCall { discovery.discoverViaUdp() } }
            listOfNotNull(loopback.await(), udp.await())
        }
        if (isStale(ticket)) return _state.value

        for (hit in fastHits.sortedWith(candidateOrder)) {
            when (val outcome = resolveCandidate(hit, storedSession)) {
                is CandidateOutcome.Usable -> {
                    if (isStale(ticket)) return _state.value
                    return finishConnected(outcome.candidate, outcome.api, shareRequested, secret, ticket)
                }
                is CandidateOutcome.TokenRejected -> {
                    if (isStale(ticket)) return _state.value
                    return publishIfCurrent(
                        ticket,
                        MasterConnectionState.PairingRequired(
                            outcome.candidate,
                            PairingRequirement.TOKEN_REQUIRED,
                        ),
                    )
                }
                CandidateOutcome.Unreachable -> Unit
            }
            if (isStale(ticket)) return _state.value
        }

        // 3. Last resort: bounded /24 beacon sweep, rate-limited and skipped
        //    when a loopback master already answered.
        if (request.userInitiated) policy.resetRateLimit()
        val tetherWithLoopback = fastHits.any { it.isUsbLoopback }
        if (policy.shouldRunSweep(
                hasAnyCandidate = false,
                isUsbTetherWithLoopback = tetherWithLoopback,
                nowMs = clock(),
            )
        ) {
            policy.markSweep(clock())
            val sweepHit = safeCall { discovery.sweepSubnet(policy, roundStartedAtMs) }
            if (isStale(ticket)) return _state.value
            if (sweepHit != null) {
                when (val outcome = resolveCandidate(sweepHit, storedSession)) {
                    is CandidateOutcome.Usable -> {
                        if (isStale(ticket)) return _state.value
                        return finishConnected(outcome.candidate, outcome.api, shareRequested, secret, ticket)
                    }
                    is CandidateOutcome.TokenRejected -> {
                        if (isStale(ticket)) return _state.value
                        return publishIfCurrent(
                            ticket,
                            MasterConnectionState.PairingRequired(
                                outcome.candidate,
                                PairingRequirement.TOKEN_REQUIRED,
                            ),
                        )
                    }
                    CandidateOutcome.Unreachable -> Unit
                }
            }
        }

        // 4. No master. Only explicit headless provisioning keeps the legacy
        //    loopback-ready fallback; interactive discovery stays honest.
        if (request.allowLegacyLoopbackFallback) {
            return finishLegacyLoopbackFallback(storedSession, secret, ticket)
        }
        return publishIfCurrent(ticket, MasterConnectionState.Failed(ConnectFailure.NoMasterFound))
    }

    private suspend fun runExplicitConnect(
        rawTarget: String,
        shareRequested: Boolean,
        storedSession: MasterSession?,
        secret: String,
        ticket: Long,
    ): MasterConnectionState {
        val hostPort = AndroidMasterDiscovery.normalizeHostPort(rawTarget)
        val candidate = explicitCandidate(hostPort)
        publishIfCurrent(ticket, MasterConnectionState.Connecting(candidate))
        if (isStale(ticket)) return _state.value
        return when (val outcome = resolveCandidate(candidate, storedSession)) {
            is CandidateOutcome.Usable -> {
                if (isStale(ticket)) return _state.value
                finishConnected(outcome.candidate, outcome.api, shareRequested, secret, ticket)
            }
            is CandidateOutcome.TokenRejected -> {
                if (isStale(ticket)) return _state.value
                publishIfCurrent(
                    ticket,
                    MasterConnectionState.PairingRequired(outcome.candidate, PairingRequirement.TOKEN_REQUIRED),
                )
            }
            CandidateOutcome.Unreachable -> {
                if (isStale(ticket)) return _state.value
                publishIfCurrent(ticket, MasterConnectionState.Failed(ConnectFailure.Unreachable(hostPort)))
            }
        }
    }

    private suspend fun runPairQr(
        rawQr: String,
        sharePhone: Boolean?,
        ticket: Long,
    ): MasterConnectionState {
        val details = parseQrDetails(rawQr)
            ?: return publishIfCurrent(ticket, MasterConnectionState.Failed(ConnectFailure.InvalidQr))

        val prefs = store.loadPreferences()
        val shareRequested = sharePhone ?: prefs.sharePhoneEnabled
        val storedSession = store.loadSession()
        var masterAddr = details.masterAddr
        var token = details.apiToken?.trim()?.takeIf { it.isNotEmpty() }
        var secretOverride = details.secret?.takeIf { MasterSessionStore.isUsableClusterSecret(it) }
        var workerControlToken: String? = null
        var claimed = false

        val pairingCode = details.pairingCode
        if (!pairingCode.isNullOrBlank()) {
            val claim = safeCall { claimer.claim(masterAddr, pairingCode) }
                ?: return publishIfCurrent(
                    ticket,
                    MasterConnectionState.Failed(ConnectFailure.PairingRejected(0, "Pairing claim failed")),
                )
            if (!claim.ok) {
                return publishIfCurrent(
                    ticket,
                    MasterConnectionState.Failed(
                        ConnectFailure.PairingRejected(claim.httpStatus, claim.error)
                    ),
                )
            }
            masterAddr = claim.endpoint?.takeIf { it.isNotBlank() } ?: masterAddr
            token = claim.apiToken?.trim()?.takeIf { it.isNotEmpty() } ?: token
            secretOverride = (claim.hmacKey ?: claim.clusterSecret)
                ?.takeIf { MasterSessionStore.isUsableClusterSecret(it) }
                ?: secretOverride
            workerControlToken = claim.workerControlToken?.trim()?.takeIf { it.isNotEmpty() }
            claimed = true
        }

        if (masterAddr.isBlank()) {
            return publishIfCurrent(ticket, MasterConnectionState.Failed(ConnectFailure.InvalidQr))
        }
        val normalizedMaster = AndroidMasterDiscovery.normalizeHostPort(masterAddr)
        if (!claimed) {
            workerControlToken = storedSession
                ?.takeIf { sameMaster(it.masterHostPort, normalizedMaster) }
                ?.workerControlToken
                ?.trim()
                ?.takeIf { it.isNotEmpty() }
        }
        val candidate = MasterCandidate(
            hostPort = normalizedMaster,
            linkKind = MasterSessionStore.inferLegacyLinkKind(normalizedMaster),
            source = MasterCandidateSource.EXPLICIT,
            authRequired = token != null,
        )
        publishIfCurrent(ticket, MasterConnectionState.Connecting(candidate))
        if (isStale(ticket)) return _state.value

        resolver.invalidate()
        val api = safeCall { resolver.resolve(normalizedMaster, token, force = true) }
            ?: return publishIfCurrent(
                ticket,
                MasterConnectionState.Failed(ConnectFailure.Unreachable(normalizedMaster)),
            )
        if (isStale(ticket)) return _state.value
        if (api.tokenRejected) {
            return publishIfCurrent(
                ticket,
                MasterConnectionState.PairingRequired(candidate, PairingRequirement.TOKEN_REQUIRED),
            )
        }
        if (secretOverride != null) {
            safeCall { clusterSecretWriter(secretOverride) }
        }
        if (isStale(ticket)) return _state.value

        val storedForToken = MasterSession(
            masterHostPort = normalizedMaster,
            linkKind = candidate.linkKind,
            apiToken = token,
            workerControlToken = workerControlToken,
        )
        val effectiveSecret = secretOverride ?: readClusterSecret()
        return finishConnected(candidate, api, shareRequested, effectiveSecret, ticket, storedForToken)
    }

    private suspend fun finishConnected(
        candidate: MasterCandidate,
        api: MasterApiSession,
        shareRequested: Boolean,
        secret: String,
        ticket: Long,
        storedForToken: MasterSession? = null,
    ): MasterConnectionState {
        if (isStale(ticket)) return _state.value
        val fallbackToken = storedForToken
            ?.takeIf { sameMaster(it.masterHostPort, candidate.hostPort) }
            ?.apiToken
        val sameMasterExisting = store.loadSession()
            ?.takeIf { sameMaster(it.masterHostPort, candidate.hostPort) }
        val workerControlToken = if (
            storedForToken != null && sameMaster(storedForToken.masterHostPort, candidate.hostPort)
        ) {
            storedForToken.workerControlToken
        } else {
            sameMasterExisting?.workerControlToken
        }
        val session = MasterSession(
            masterHostPort = candidate.hostPort,
            linkKind = candidate.linkKind,
            apiToken = api.bearerToken ?: fallbackToken,
            workerControlToken = workerControlToken,
        )
        val loopback = candidate.isUsbLoopback ||
            MasterSessionStore.isLoopbackHostPort(candidate.hostPort)
        val canShare = loopback || MasterSessionStore.isUsableClusterSecret(secret)

        store.saveSession(session)
        store.markVerified(clock())
        val persisted = store.loadSession() ?: session

        if (shareRequested && !canShare) {
            stopActiveWorker("secure pairing required")
            return publishIfCurrent(
                ticket,
                MasterConnectionState.PairingRequired(
                    candidate,
                    PairingRequirement.SECURE_SECRET_REQUIRED,
                ),
            )
        }
        if (!shareRequested) {
            stopActiveWorker("sharing disabled")
            return publishIfCurrent(
                ticket,
                MasterConnectionState.Connected(persisted, api, candidate, sharing = false),
            )
        }

        if (isStale(ticket)) return _state.value
        return when (val start = startWorkerFor(persisted, secret)) {
            is WorkerStartResult.Started -> publishIfCurrent(
                ticket,
                MasterConnectionState.Connected(persisted, api, candidate, sharing = true),
            )
            is WorkerStartResult.Failed -> publishIfCurrent(
                ticket,
                MasterConnectionState.Failed(ConnectFailure.WorkerVerifyFailed(start.reason)),
            )
        }
    }

    private suspend fun finishLegacyLoopbackFallback(
        storedSession: MasterSession?,
        secret: String,
        ticket: Long,
    ): MasterConnectionState {
        if (isStale(ticket)) return _state.value
        val loopbackSession = storedSession
            ?.takeIf { MasterSessionStore.isLoopbackHostPort(it.masterHostPort) }
        val session = MasterSession(
            masterHostPort = AndroidMasterDiscovery.LOOPBACK_HOST_PORT,
            linkKind = MasterLinkKind.USB_LOOPBACK,
            apiToken = loopbackSession?.apiToken,
            workerControlToken = loopbackSession?.workerControlToken,
        )
        store.saveSession(session)
        val persisted = store.loadSession() ?: session
        if (isStale(ticket)) return _state.value
        return when (val start = startWorkerFor(persisted, secret)) {
            is WorkerStartResult.Started -> publishIfCurrent(
                ticket,
                MasterConnectionState.Connected(
                    session = persisted,
                    api = null,
                    candidate = null,
                    sharing = true,
                ),
            )
            is WorkerStartResult.Failed -> publishIfCurrent(
                ticket,
                MasterConnectionState.Failed(ConnectFailure.WorkerVerifyFailed(start.reason)),
            )
        }
    }

    private suspend fun resolveCandidate(
        candidate: MasterCandidate,
        storedSession: MasterSession?,
    ): CandidateOutcome {
        // Only ever send the stored token to the exact host:port it belongs to.
        val token = storedSession
            ?.takeIf { stored ->
                AndroidMasterDiscovery.normalizeHostPort(stored.masterHostPort) ==
                    AndroidMasterDiscovery.normalizeHostPort(candidate.hostPort)
            }
            ?.apiToken
        val api = safeCall { resolver.resolve(candidate.hostPort, token) }
            ?: return CandidateOutcome.Unreachable
        return if (api.tokenRejected) {
            CandidateOutcome.TokenRejected(candidate, api)
        } else {
            CandidateOutcome.Usable(candidate, api)
        }
    }

    private suspend fun startWorkerSafely(
        session: MasterSession,
        secret: String,
    ): WorkerStartResult = try {
        workerController.startWorker(session, secret)
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        WorkerStartResult.Failed(e.message ?: "Worker start threw ${e::class.simpleName}")
    }

    /**
     * Starts the worker for [session] unless an identical runtime is already
     * running. Switching masters stops the previous runtime first so the phone
     * never runs two worker processes.
     */
    private suspend fun startWorkerFor(
        session: MasterSession,
        secret: String,
    ): WorkerStartResult {
        val active = activeWorkerSession
        if (active != null) {
            if (sameMaster(active.masterHostPort, session.masterHostPort)) {
                activeWorkerSession = session
                return WorkerStartResult.Started
            }
            stopActiveWorker("switching master")
        }
        return when (val result = startWorkerSafely(session, secret)) {
            is WorkerStartResult.Started -> {
                activeWorkerSession = session
                result
            }
            is WorkerStartResult.Failed -> result
        }
    }

    private suspend fun stopActiveWorker(reason: String) {
        if (activeWorkerSession == null) return
        try {
            safeCall { workerController.stopWorker(reason) }
        } finally {
            activeWorkerSession = null
        }
    }

    private fun sameMaster(firstHostPort: String, secondHostPort: String): Boolean =
        AndroidMasterDiscovery.normalizeHostPort(firstHostPort) ==
            AndroidMasterDiscovery.normalizeHostPort(secondHostPort)

    private fun canShareSession(session: MasterSession, secret: String): Boolean =
        session.linkKind == MasterLinkKind.USB_LOOPBACK ||
            MasterSessionStore.isLoopbackHostPort(session.masterHostPort) ||
            MasterSessionStore.isUsableClusterSecret(secret)

    private suspend fun readClusterSecret(): String =
        safeCall { clusterSecretProvider() } ?: MasterSessionStore.DEFAULT_CLUSTER_SECRET

    private fun explicitCandidate(hostPort: String): MasterCandidate = MasterCandidate(
        hostPort = hostPort,
        linkKind = MasterSessionStore.inferLegacyLinkKind(hostPort),
        source = MasterCandidateSource.EXPLICIT,
    )

    /**
     * Parses the structured `clusterd://`, `silica://`, and legacy pipe QR
     * formats, then falls back to the plain `host[:port]` payload the legacy
     * scanner accepted. The fallback carries no secret, so a plain-host QR can
     * never inject one; sharing still requires a usable stored secret.
     */
    private fun parseQrDetails(rawQr: String): MasterRegistrationLoop.QrPairingDetails? {
        val trimmed = rawQr.trim()
        if (trimmed.isEmpty()) return null
        runCatching { MasterRegistrationLoop.parseQrPairingDetails(trimmed) }
            .getOrNull()
            ?.let { return it }
        if (!PLAIN_HOST_PORT_PATTERN.matches(trimmed)) return null
        val hostPort = AndroidMasterDiscovery.normalizeHostPort(trimmed)
        return MasterRegistrationLoop.QrPairingDetails(
            scheme = "legacy-plain",
            masterAddr = hostPort,
            rpcPort = null,
            secret = null,
            pairingCode = null,
            apiToken = null,
            isUsb = MasterSessionStore.isLoopbackHostPort(hostPort),
        )
    }

    private fun isStale(ticket: Long): Boolean = generation.get() != ticket

    private fun publishIfCurrent(
        ticket: Long,
        newState: MasterConnectionState,
    ): MasterConnectionState {
        if (!isStale(ticket)) {
            _state.value = newState
        }
        return _state.value
    }

    private suspend fun <T> safeCall(block: suspend () -> T): T? = try {
        block()
    } catch (e: CancellationException) {
        throw e
    } catch (_: Exception) {
        null
    }

    private sealed interface CandidateOutcome {
        data class Usable(
            val candidate: MasterCandidate,
            val api: MasterApiSession,
        ) : CandidateOutcome

        data class TokenRejected(
            val candidate: MasterCandidate,
            val api: MasterApiSession,
        ) : CandidateOutcome

        data object Unreachable : CandidateOutcome
    }

    private object UnattachedWorkerController : WorkerController {
        override suspend fun startWorker(
            session: MasterSession,
            clusterSecret: String,
        ): WorkerStartResult = WorkerStartResult.Failed("Worker controller not attached")

        override suspend fun stopWorker(reason: String) = Unit
    }

    companion object {
        private val candidateOrder: Comparator<MasterCandidate> =
            compareBy<MasterCandidate> { it.source.rank }
                .thenBy { it.rttMs }
                .thenBy { it.hostPort }

        /** Strict `host` or `host:port` shape for legacy plain-text QR payloads. */
        private val PLAIN_HOST_PORT_PATTERN =
            Regex("^[A-Za-z0-9]([A-Za-z0-9-]*[A-Za-z0-9])?(\\.[A-Za-z0-9]([A-Za-z0-9-]*[A-Za-z0-9])?)*(:[0-9]{1,5})?$")

        @Volatile
        private var instance: MasterConnectionCoordinator? = null

        /** Process-wide coordinator wired to the Android app's real dependencies. */
        fun get(context: Context): MasterConnectionCoordinator {
            instance?.let { return it }
            return synchronized(this) {
                instance ?: build(context.applicationContext).also { instance = it }
            }
        }

        private fun build(app: Context): MasterConnectionCoordinator {
            val store = MasterSessionStore(app)
            val prefs = SilicaPreferencesRepository(app)
            val resolver = MasterEndpointResolver(
                probe = MasterEndpointProbe().asProbeFn(),
            )
            return MasterConnectionCoordinator(
                store = store,
                policy = DiscoveryPolicy(),
                discovery = AndroidMasterDiscovery(app),
                resolver = resolver,
                clusterSecretProvider = { prefs.configFlow.first().clusterSecret },
                clusterSecretWriter = { secret ->
                    prefs.updateConfig { it.copy(clusterSecret = secret) }
                },
                claimer = PairingClaimer { masterAddr, code ->
                    withContext(Dispatchers.IO) {
                        val result = MasterRegistrationLoop.redeemSingleUsePairingCode(masterAddr, code)
                        PairingClaim(
                            ok = result.ok,
                            endpoint = result.endpoint,
                            apiToken = result.apiToken,
                            clusterSecret = result.clusterSecret,
                            httpStatus = result.httpStatus,
                            error = result.error,
                            workerControlToken = result.workerControlToken,
                            hmacKey = result.hmacKey,
                        )
                    }
                },
            )
        }
    }
}
