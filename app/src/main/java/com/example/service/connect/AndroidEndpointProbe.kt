package com.example.service.connect

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.net.HttpURLConnection
import java.net.URL
import java.nio.charset.StandardCharsets

data class RawHttpResponse(
    val status: Int,
    val body: String = "",
)

/** Injectable GET seam so auth classification is testable without sockets. */
fun interface RawHttpGet {
    suspend fun get(
        url: String,
        bearerToken: String?,
        connectTimeoutMs: Int,
        readTimeoutMs: Int,
    ): RawHttpResponse?
}

object HttpUrlConnectionRawGet : RawHttpGet {
    override suspend fun get(
        url: String,
        bearerToken: String?,
        connectTimeoutMs: Int,
        readTimeoutMs: Int,
    ): RawHttpResponse? = withContext(Dispatchers.IO) {
        runCatching {
            val conn = (URL(url).openConnection() as HttpURLConnection).apply {
                requestMethod = "GET"
                connectTimeout = connectTimeoutMs
                readTimeout = readTimeoutMs
                setRequestProperty("Accept", "application/json")
                bearerToken?.takeIf { it.isNotBlank() }?.let { token ->
                    setRequestProperty("Authorization", "Bearer $token")
                }
            }
            try {
                val code = conn.responseCode
                val stream = if (code in 200..299) conn.inputStream else conn.errorStream
                val body = stream?.bufferedReader(StandardCharsets.UTF_8)?.use { it.readText() }.orEmpty()
                RawHttpResponse(status = code, body = body)
            } finally {
                conn.disconnect()
            }
        }.getOrNull()
    }
}

/**
 * Probes one candidate master base URL (already resolved to a host:port) and
 * classifies the answer for [MasterEndpointResolver].
 *
 * `/v1/models` is probed first because clusterd's `/health` is public even when
 * an API token is configured: only a protected route can distinguish "reachable
 * and authorized" from "reachable but the bearer token is missing/rejected".
 * `/health` is only a compatibility fallback for masters that answer other
 * non-auth statuses on `/v1/models`.
 *
 * - 2xx on `/v1/models` => reachable
 * - 401/403 => the master exists but the bearer token is missing/rejected
 * - otherwise fall back to public `/health`; 2xx means reachable
 * - nothing answered / non-2xx => unreachable (resolver may try the next port)
 */
class MasterEndpointProbe(
    private val get: RawHttpGet = HttpUrlConnectionRawGet,
) {
    suspend fun probe(baseUrl: String, bearerToken: String?): EndpointProbe {
        val normalized = baseUrl.trim().trimEnd('/')
        val startedAt = System.currentTimeMillis()
        val token = bearerToken?.trim()?.takeIf { it.isNotEmpty() }

        val models = get.get("$normalized/v1/models", token, 1000, 1500)
        when {
            models == null -> Unit
            models.status == 401 || models.status == 403 -> return EndpointProbe(
                reachable = false,
                httpStatus = models.status,
                authRequired = true,
                bearerTokenRejected = true,
                detail = "Token required at $normalized",
            )
            models.status in 200..299 -> return EndpointProbe(
                reachable = true,
                httpStatus = models.status,
                authRequired = token != null,
                latencyMs = elapsedSince(startedAt),
            )
        }

        // Compatibility fallback: /health is public on clusterd, so a 2xx still
        // proves the master is serving even if /v1/models was unavailable.
        val health = get.get("$normalized/health", null, 1000, 1500)
        if (health != null) {
            if (health.status == 401 || health.status == 403) {
                return EndpointProbe(
                    reachable = false,
                    httpStatus = health.status,
                    authRequired = true,
                    bearerTokenRejected = true,
                    detail = "Token required at $normalized",
                )
            }
            if (health.status in 200..299) {
                return EndpointProbe(
                    reachable = true,
                    httpStatus = health.status,
                    authRequired = token != null,
                    latencyMs = elapsedSince(startedAt),
                )
            }
        }

        return EndpointProbe(
            reachable = false,
            httpStatus = models?.status ?: health?.status,
            detail = "Unreachable at $normalized",
        )
    }

    fun asProbeFn(): EndpointProbeFn = EndpointProbeFn { baseUrl, token ->
        probe(baseUrl, token)
    }

    private fun elapsedSince(startedAt: Long): Long =
        (System.currentTimeMillis() - startedAt).coerceAtLeast(0L)
}

suspend fun probeMasterEndpoint(baseUrl: String, bearerToken: String?): EndpointProbe =
    MasterEndpointProbe().probe(baseUrl, bearerToken)
