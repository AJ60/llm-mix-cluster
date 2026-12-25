package com.example.service.rpc

import java.io.BufferedInputStream
import java.io.ByteArrayOutputStream
import java.io.InputStream
import java.io.OutputStream
import java.net.InetSocketAddress
import java.net.Socket
import java.nio.charset.StandardCharsets
import java.security.MessageDigest

/**
 * Embedded HTTP worker-control helper (`+2000` port) providing constant-time Bearer auth,
 * bounded HTTP request parsing, and loopback RPC socket readiness probes.
 */
object WorkerControlHttpServer {
    data class ParsedHttpRequest(
        val method: String,
        val path: String,
        val headers: Map<String, String>,
        val bodyText: String,
        val payloadTooLarge: Boolean = false
    )

    const val MAX_BODY_BYTES = 65536

    fun isWorkerControlAuthorized(
        isLoopbackPeer: Boolean,
        authorizationHeader: String?,
        expectedToken: String?,
        requireAuth: Boolean = true
    ): Boolean {
        RustWorkerBridge.isBearerAuthorized(
            authorizationHeader,
            expectedToken,
            isLoopbackPeer,
            requireAuth
        )?.let { return it }
        val expected = expectedToken?.takeIf { it.isNotBlank() }
        if (expected == null) {
            // Fail closed when auth is required: an unpaired loopback listener must
            // not accept unauthenticated control requests. The legacy loopback
            // escape hatch is explicit (requireAuth=false) and gated by build flag.
            return !requireAuth && isLoopbackPeer
        }
        val presented = authorizationHeader?.trim()
            ?.takeIf { it.startsWith("Bearer ", ignoreCase = true) }
            ?.substring(7)
            ?.trim()
            ?.takeIf { it.isNotEmpty() }
            ?: return false
        return MessageDigest.isEqual(
            presented.toByteArray(StandardCharsets.UTF_8),
            expected.toByteArray(StandardCharsets.UTF_8)
        )
    }

    fun readHttpRequest(input: InputStream): ParsedHttpRequest {
        val reader = BufferedInputStream(input)
        val headerBytes = ByteArrayOutputStream()
        var tail = 0
        var b = reader.read()
        while (b != -1) {
            headerBytes.write(b)
            tail = ((tail shl 8) or (b and 0xFF))
            if (tail == 0x0D0A0D0A || (tail and 0xFFFF) == 0x0A0A) {
                break
            }
            if (headerBytes.size() > 16384) break
            b = reader.read()
        }
        val rawHeader = headerBytes.toString(StandardCharsets.UTF_8.name())
        val lines = rawHeader.split(Regex("\r?\n"))
        val reqParts = lines.firstOrNull()?.split(" ") ?: emptyList()
        val method = reqParts.getOrNull(0)?.uppercase() ?: "GET"
        val path = reqParts.getOrNull(1)?.substringBefore("?") ?: "/"
        val headers = mutableMapOf<String, String>()
        lines.drop(1).forEach { line ->
            val idx = line.indexOf(':')
            if (idx > 0) {
                headers[line.substring(0, idx).trim().lowercase()] = line.substring(idx + 1).trim()
            }
        }
        val declaredLength = headers["content-length"]?.toLongOrNull() ?: 0L
        if (declaredLength > MAX_BODY_BYTES.toLong()) {
            return ParsedHttpRequest(method, path, headers, "", payloadTooLarge = true)
        }
        val contentLength = declaredLength.toInt().coerceAtLeast(0)
        val bodyBytes = ByteArray(contentLength)
        var readTotal = 0
        while (readTotal < contentLength) {
            val r = reader.read(bodyBytes, readTotal, contentLength - readTotal)
            if (r <= 0) break
            readTotal += r
        }
        val bodyText = if (readTotal > 0) String(bodyBytes, 0, readTotal, StandardCharsets.UTF_8) else ""
        return ParsedHttpRequest(method, path, headers, bodyText)
    }

    fun writeHttpJsonResponse(out: OutputStream, status: Int, body: String) {
        val statusText = when (status) {
            200 -> "OK"
            400 -> "Bad Request"
            401 -> "Unauthorized"
            404 -> "Not Found"
            409 -> "Conflict"
            413 -> "Payload Too Large"
            422 -> "Unprocessable Entity"
            503 -> "Service Unavailable"
            507 -> "Insufficient Storage"
            else -> "Error"
        }
        val payload = body.toByteArray(StandardCharsets.UTF_8)
        val headers = "HTTP/1.1 $status $statusText\r\n" +
            "Content-Type: application/json\r\n" +
            "Content-Length: ${payload.size}\r\n" +
            "Connection: close\r\n\r\n"
        out.write(headers.toByteArray(StandardCharsets.US_ASCII))
        out.write(payload)
        out.flush()
    }

    fun probeLocalRpcSocket(port: Int): Boolean {
        if (port !in 1..65535) return false
        return runCatching {
            Socket().use { sock ->
                sock.tcpNoDelay = true
                sock.connect(InetSocketAddress("127.0.0.1", port), 400)
                true
            }
        }.getOrDefault(false)
    }
}
