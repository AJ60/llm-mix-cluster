package com.example.service.connect

import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

/** Result of probing one candidate master HTTP base URL. */
data class EndpointProbe(
    val reachable: Boolean,
    val httpStatus: Int? = null,
    val authRequired: Boolean = false,
    /** True when the master answered but rejected the paired bearer token (401/403). */
    val bearerTokenRejected: Boolean = false,
    val latencyMs: Long = -1L,
    val detail: String = "",
)

/** Resolved, cached endpoint for the current paired master session. */
data class MasterApiSession(
    val hostPort: String,
    val baseUrl: String,
    val candidateUrls: List<String>,
    val bearerToken: String?,
    val authRequired: Boolean,
    val tokenRejected: Boolean = false,
    val resolvedAtEpochMs: Long = 0L,
)

fun interface EndpointProbeFn {
    suspend fun probe(baseUrl: String, bearerToken: String?): EndpointProbe
}

/**
 * Resolves which HTTP base URL of one master (`:3000` or `:8080`) is live and
 * caches the winner for the rest of the session, so every health check, model
 * list, cluster snapshot, and chat call reuses one endpoint instead of probing
 * both ports on every poll.
 *
 * - The requested port is tried first, then the alternate compatibility port.
 * - An auth rejection (401/403) stops the fallback: the master exists at that
 *   port, and silently trying another port would hide the auth problem.
 * - Unreachable and auth-rejected results are not cached, so the next call (or
 *   a retry after pairing) probes fresh; only a healthy session is reused.
 */
class MasterEndpointResolver(
    private val probe: EndpointProbeFn,
    private val clock: () -> Long = System::currentTimeMillis,
) {
    private val mutex = Mutex()

    @Volatile
    private var cached: MasterApiSession? = null

    val cachedSession: MasterApiSession?
        get() = cached

    fun invalidate() {
        cached = null
    }

    suspend fun resolve(
        hostPort: String,
        bearerToken: String? = null,
        force: Boolean = false,
    ): MasterApiSession? = mutex.withLock {
        val normalizedHostPort = AndroidMasterDiscovery.normalizeHostPort(hostPort)
        val token = bearerToken?.trim()?.takeIf { it.isNotEmpty() }
        cached?.let { existing ->
            if (!force &&
                existing.hostPort == normalizedHostPort &&
                existing.bearerToken == token
            ) {
                return existing
            }
        }

        val candidates = candidateBaseUrls(normalizedHostPort)
        var resolved: MasterApiSession? = null
        for (candidate in candidates) {
            val result = probe.probe(candidate, token)
            val authRejected = result.bearerTokenRejected ||
                result.httpStatus == 401 ||
                result.httpStatus == 403
            if (result.reachable || authRejected) {
                resolved = MasterApiSession(
                    hostPort = normalizedHostPort,
                    baseUrl = candidate,
                    candidateUrls = candidates,
                    bearerToken = token,
                    authRequired = result.authRequired || authRejected,
                    tokenRejected = authRejected,
                    resolvedAtEpochMs = clock(),
                )
                break
            }
        }
        cached = resolved?.takeIf { !it.tokenRejected }
        resolved
    }

    companion object {
        /**
         * The provided port first (defaulting to :3000 when absent), then the
         * alternate compatibility port (:3000 <-> :8080), deduplicated.
         */
        fun candidateBaseUrls(normalizedHostPort: String): List<String> {
            val primary = "http://$normalizedHostPort"
            val alternateHostPort = when {
                normalizedHostPort.endsWith(":8080") ->
                    normalizedHostPort.removeSuffix(":8080") + ":3000"
                normalizedHostPort.endsWith(":3000") ->
                    normalizedHostPort.removeSuffix(":3000") + ":8080"
                else -> {
                    val hostOnly = if (normalizedHostPort.startsWith("[")) {
                        val closeIdx = normalizedHostPort.indexOf(']')
                        if (closeIdx > 0) normalizedHostPort.substring(0, closeIdx + 1) else normalizedHostPort
                    } else if (normalizedHostPort.count { it == ':' } == 1) {
                        normalizedHostPort.substringBeforeLast(':')
                    } else {
                        normalizedHostPort
                    }
                    "$hostOnly:3000"
                }
            }
            return listOf(primary, "http://$alternateHostPort").distinct()
        }
    }
}
