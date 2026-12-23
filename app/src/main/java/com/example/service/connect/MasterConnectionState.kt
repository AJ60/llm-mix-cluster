package com.example.service.connect

/** What the caller asked the coordinator to do. */
data class ConnectRequest(
    /** Explicit host:port (manual entry or resolved QR target); skips discovery. */
    val explicitTarget: String? = null,
    /** Overrides the persisted share preference for this request; null uses the stored pref. */
    val sharePhone: Boolean? = null,
    /** Only explicit headless provisioning may fabricate a loopback-ready session. */
    val allowLegacyLoopbackFallback: Boolean = false,
    /** A user-initiated scan may bypass the subnet-sweep rate limit. */
    val userInitiated: Boolean = false,
)

/** User-actionable states where a discovered master cannot be used until paired. */
enum class PairingRequirement {
    /** Master wants a bearer token and none is stored or the stored one was rejected. */
    TOKEN_REQUIRED,

    /** Sharing a non-loopback worker needs a real HMAC secret, not the default/blank value. */
    SECURE_SECRET_REQUIRED,
}

/** Terminal failure classifications that are not resolved by pairing alone. */
sealed interface ConnectFailure {
    data object NoMasterFound : ConnectFailure
    data class Unreachable(val hostPort: String) : ConnectFailure
    data object InvalidQr : ConnectFailure
    data class PairingRejected(val httpStatus: Int, val reason: String?) : ConnectFailure
    data class WorkerVerifyFailed(val reason: String) : ConnectFailure
    data class Unexpected(val message: String) : ConnectFailure
}

/** Single source of truth for the phone's connection to a master. */
sealed interface MasterConnectionState {
    data object Idle : MasterConnectionState

    data class Searching(val userInitiated: Boolean = false) : MasterConnectionState

    data class Connecting(val candidate: MasterCandidate) : MasterConnectionState

    data class PairingRequired(
        val candidate: MasterCandidate,
        val requirement: PairingRequirement,
    ) : MasterConnectionState

    /**
     * @param api resolved HTTP endpoint; null only for the explicit headless
     *   loopback fallback where the worker binds before the master is reachable.
     */
    data class Connected(
        val session: MasterSession,
        val api: MasterApiSession?,
        val candidate: MasterCandidate?,
        val sharing: Boolean,
    ) : MasterConnectionState {
        val verified: Boolean
            get() = api != null
    }

    /**
     * The chat connection is intact but the shared worker runtime died unexpectedly
     * (crash, LMK kill, service death). Carries the [Connected] payload so a
     * successful watchdog restart can restore it verbatim via
     * [MasterConnectionCoordinator.markWorkerRestored].
     */
    data class Degraded(
        val session: MasterSession,
        val api: MasterApiSession?,
        val candidate: MasterCandidate?,
        val reason: String,
    ) : MasterConnectionState

    data class Failed(val failure: ConnectFailure) : MasterConnectionState
}

sealed interface WorkerStartResult {
    data object Started : WorkerStartResult
    data class Failed(val reason: String) : WorkerStartResult
}

/**
 * The only seam through which the coordinator can touch the worker runtime.
 * Implemented by `RpcService`; the coordinator never starts a worker as a side
 * effect of chat-only connecting.
 */
interface WorkerController {
    suspend fun startWorker(session: MasterSession, clusterSecret: String): WorkerStartResult
    suspend fun stopWorker(reason: String)
}

/** Result of redeeming a single-use pairing code from the master's QR. */
data class PairingClaim(
    val ok: Boolean,
    val endpoint: String? = null,
    val apiToken: String? = null,
    val clusterSecret: String? = null,
    val httpStatus: Int = 0,
    val error: String? = null,
    val workerControlToken: String? = null,
    val hmacKey: String? = null,
)

fun interface PairingClaimer {
    suspend fun claim(masterAddr: String, code: String): PairingClaim
}
