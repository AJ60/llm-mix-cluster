package com.example.service.rpc

import com.example.service.connect.MasterSessionStore
import java.nio.charset.StandardCharsets

/**
 * QR pairing parser, single-use pairing code claim client, and HTTP heartbeat/register transport.
 */
object MasterRegistrationLoop {
    data class QrPairingDetails(
        val scheme: String,
        val masterAddr: String,
        val rpcPort: Int?,
        val secret: String?,
        val pairingCode: String?,
        val apiToken: String?,
        val isUsb: Boolean
    )

    data class ClaimedPairingResult(
        val ok: Boolean,
        val endpoint: String?,
        val rpcPort: Int?,
        val apiToken: String?,
        val clusterSecret: String?,
        val httpStatus: Int,
        val error: String?,
        val workerControlToken: String? = null,
        val hmacKey: String? = null
    )

    /**
     * Parses `host:port`, `[ipv6]:port`, bare `host`, or bare `ipv6` into `(host, port)`.
     * The returned host is unbracketed for socket/InetAddress APIs.
     */
    fun splitHostPort(raw: String, defaultPort: Int = 3000): Pair<String, Int> {
        val trimmed = raw.trim()
        if (trimmed.isEmpty()) return "127.0.0.1" to defaultPort
        if (trimmed.startsWith("[")) {
            val closeIdx = trimmed.indexOf(']')
            if (closeIdx > 1) {
                val host = trimmed.substring(1, closeIdx).trim().ifBlank { "127.0.0.1" }
                val rest = trimmed.substring(closeIdx + 1)
                val port = if (rest.startsWith(":")) {
                    rest.substring(1).toIntOrNull()?.takeIf { it in 1..65535 } ?: defaultPort
                } else {
                    defaultPort
                }
                return host to port
            }
        }
        val firstColon = trimmed.indexOf(':')
        val lastColon = trimmed.lastIndexOf(':')
        if (firstColon > 0 && firstColon == lastColon) {
            val host = trimmed.substring(0, lastColon).trim().ifBlank { "127.0.0.1" }
            val port = trimmed.substring(lastColon + 1).toIntOrNull()?.takeIf { it in 1..65535 } ?: defaultPort
            return host to port
        }
        return trimmed to defaultPort
    }

    /** Formats a host (wrapping bare IPv6 literals in brackets) and port as a URL authority. */
    fun formatHostPort(host: String, port: Int): String {
        val clean = host.trim().removePrefix("[").removeSuffix("]")
        return if (clean.contains(':')) "[$clean]:$port" else "$clean:$port"
    }

    fun parseQrPairingDetails(raw: String): QrPairingDetails? {
        val trimmed = raw.trim()
        if (trimmed.isEmpty()) return null
        val lower = trimmed.lowercase()
        if (lower.startsWith("silica_p2p_v1|")) {
            val fields = trimmed.split("|")
            if (fields.size < 4) return null
            val master = fields[3].trim().ifEmpty { "127.0.0.1:3000" }
            val isUsb = MasterSessionStore.isLoopbackHostPort(master)
            return QrPairingDetails(
                scheme = "legacy",
                masterAddr = master,
                rpcPort = null,
                secret = fields.getOrNull(2)?.trim().orEmpty(),
                pairingCode = fields.getOrNull(4)?.trim()?.takeIf { it.isNotEmpty() },
                apiToken = null,
                isUsb = isUsb
            )
        }
        val scheme = when {
            lower.startsWith("clusterd://") -> "clusterd"
            lower.startsWith("silica://") -> "silica"
            else -> return null
        }
        val query = trimmed.substringAfter("?", "")
        var master = "127.0.0.1:3000"
        var rpcPort: Int? = null
        var secret = ""
        var pairingCode: String? = null
        var apiToken: String? = null
        for (part in query.split("&")) {
            val kv = part.split("=", limit = 2)
            if (kv.size == 2) {
                val key = kv[0].lowercase()
                val decoded = runCatching {
                    java.net.URLDecoder.decode(kv[1], "UTF-8")
                }.getOrDefault(kv[1]).trim()
                when (key) {
                    "master", "host" -> if (decoded.isNotEmpty()) master = decoded
                    "rpc" -> rpcPort = decoded.toIntOrNull()?.takeIf { it in 1..65535 }
                    "secret" -> if (decoded.isNotEmpty()) secret = decoded
                    "code" -> if (decoded.isNotEmpty()) pairingCode = decoded
                    "token", "apitoken", "api_token" -> if (decoded.isNotEmpty()) apiToken = decoded
                }
            }
        }
        val isUsb = MasterSessionStore.isLoopbackHostPort(master)
        return QrPairingDetails(
            scheme = scheme,
            masterAddr = master,
            rpcPort = rpcPort,
            secret = secret,
            pairingCode = pairingCode,
            apiToken = apiToken,
            isUsb = isUsb
        )
    }

    fun redeemSingleUsePairingCode(masterAddr: String, code: String): ClaimedPairingResult {
        val (host, port) = splitHostPort(masterAddr, 3000)
        val url = "http://${formatHostPort(host, port)}/api/pairing/claim"
        return runCatching {
            val conn = (java.net.URL(url).openConnection() as java.net.HttpURLConnection).apply {
                requestMethod = "POST"
                connectTimeout = 3000
                readTimeout = 5000
                doOutput = true
                setRequestProperty("Content-Type", "application/json")
                setRequestProperty("Accept", "application/json")
            }
            try {
                val bodyBytes = org.json.JSONObject().apply {
                    put("code", code)
                }.toString().toByteArray(StandardCharsets.UTF_8)
                conn.outputStream.use { it.write(bodyBytes) }
                val codeStatus = conn.responseCode
                val stream = if (codeStatus in 200..299) conn.inputStream else conn.errorStream
                val rawBody = stream?.bufferedReader(StandardCharsets.UTF_8)?.use { it.readText() }.orEmpty()
                parseClaimResponse(codeStatus, rawBody)
            } finally {
                conn.disconnect()
            }
        }.getOrElse { err ->
            ClaimedPairingResult(
                ok = false,
                endpoint = null,
                rpcPort = null,
                apiToken = null,
                clusterSecret = null,
                httpStatus = 0,
                error = err.message ?: "Pairing claim network failure"
            )
        }
    }

    /**
     * Parses a `/api/pairing/claim` response. New masters issue a per-device
     * `deviceToken` (preferred); legacy masters returned the shared `apiToken`.
     */
    internal fun parseClaimResponse(httpStatus: Int, rawBody: String): ClaimedPairingResult {
        val json = runCatching { org.json.JSONObject(rawBody) }.getOrNull()
        return if (httpStatus in 200..299 && json?.optBoolean("ok", false) == true) {
            ClaimedPairingResult(
                ok = true,
                endpoint = json.optString("endpoint", "").takeIf { it.isNotBlank() && it != "null" },
                rpcPort = json.optInt("rpcPort", 0).takeIf { it in 1..65535 },
                apiToken = json.optString("deviceToken", "").takeIf { it.isNotBlank() && it != "null" }
                    ?: json.optString("apiToken", "").takeIf { it.isNotBlank() && it != "null" },
                clusterSecret = json.optString("clusterSecret", "").takeIf { it.isNotBlank() && it != "null" },
                httpStatus = httpStatus,
                error = null,
                workerControlToken = json.optString("workerControlToken", "")
                    .takeIf { it.isNotBlank() && it != "null" },
                hmacKey = json.optString("hmacKey", "")
                    .takeIf { it.isNotBlank() && it != "null" }
            )
        } else {
            ClaimedPairingResult(
                ok = false,
                endpoint = null,
                rpcPort = null,
                apiToken = null,
                clusterSecret = null,
                httpStatus = httpStatus,
                error = json?.optString("error", "HTTP $httpStatus") ?: "HTTP $httpStatus",
                workerControlToken = null
            )
        }
    }

    fun parseQrPairingPayload(raw: String): Triple<String, String, Boolean>? {
        val trimmed = raw.trim()
        if (trimmed.isEmpty()) return null
        val details = parseQrPairingDetails(trimmed)
        if (details != null) {
            return Triple(details.masterAddr, details.secret ?: "", details.isUsb)
        }
        val hostPort = if (trimmed.startsWith("[")) {
            val (h, p) = splitHostPort(trimmed, 3000)
            formatHostPort(h, p)
        } else if (trimmed.count { it == ':' } > 1) {
            formatHostPort(trimmed, 3000)
        } else if (trimmed.contains(":")) {
            trimmed
        } else {
            "$trimmed:3000"
        }
        val isUsb = MasterSessionStore.isLoopbackHostPort(hostPort)
        return Triple(hostPort, "clusterd-default-hmac-key", isUsb)
    }

    fun parseQrApiToken(raw: String): String? = parseQrPairingDetails(raw)?.apiToken

    data class RegisterPostResult(
        val statusCode: Int,
        val body: String
    ) {
        val isSuccess: Boolean get() = statusCode in 200..299
    }

    fun postJsonRegister(
        registerUrl: String,
        payloadJson: String,
        bearerToken: String?
    ): RegisterPostResult {
        val url = java.net.URL(registerUrl)
        val conn = (url.openConnection() as java.net.HttpURLConnection).apply {
            requestMethod = "POST"
            connectTimeout = 3000
            readTimeout = 12000
            doOutput = true
            setRequestProperty("Content-Type", "application/json")
            bearerToken?.takeIf { it.isNotBlank() }?.let { tok ->
                setRequestProperty("Authorization", "Bearer $tok")
            }
        }
        return try {
            conn.outputStream.use { os ->
                os.write(payloadJson.toByteArray(StandardCharsets.UTF_8))
                os.flush()
            }
            val code = conn.responseCode
            val stream = if (code in 200..299) conn.inputStream else conn.errorStream
            val text = stream?.bufferedReader(StandardCharsets.UTF_8)?.use { it.readText() }.orEmpty()
            RegisterPostResult(code, text)
        } finally {
            conn.disconnect()
        }
    }
}
