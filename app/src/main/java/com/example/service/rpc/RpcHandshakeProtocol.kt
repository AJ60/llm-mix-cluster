package com.example.service.rpc

import java.io.InputStream
import java.io.OutputStream
import java.net.Socket
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.nio.charset.StandardCharsets
import java.security.MessageDigest
import javax.crypto.Mac
import javax.crypto.spec.SecretKeySpec

/**
 * Pure protocol framing and HMAC authentication for Silica's 32-byte v10/v11
 * handshake and BWPR/BWOK bandwidth-echo probe.
 */
object RpcHandshakeProtocol {
    const val FLAG_VULKAN_FP16 = 1 shl 0
    const val FLAG_ARM_DOTPROD = 1 shl 1
    const val FLAG_ELF_16KB_ALIGNED = 1 shl 2
    const val FLAG_SBC_CORTEX_A72 = 1 shl 3
    const val FLAG_PLATFORM_WINDOWS = 1 shl 4
    const val FLAG_PLATFORM_LINUX = 1 shl 5
    const val FLAG_PLATFORM_ANDROID = 1 shl 6
    const val FLAG_PLATFORM_MACOS = 1 shl 7
    const val FLAG_LEGACY_HARDWARE = 1 shl 8
    const val FLAG_LEGACY_GRAPHICS = 1 shl 9

    val HANDSHAKE_CHALLENGE: ByteArray = "GGUF_PROBE_V10".toByteArray(StandardCharsets.US_ASCII)
    val REPLY_CHALLENGE_V10: ByteArray = "GGUF_REPLY_V10".toByteArray(StandardCharsets.US_ASCII)
    val HANDSHAKE_MAGIC_V10: ByteArray = "NONC".toByteArray(StandardCharsets.US_ASCII)
    val HANDSHAKE_CHALLENGE_V11: ByteArray = "GGUF_PROBE_V11".toByteArray(StandardCharsets.US_ASCII)
    val REPLY_CHALLENGE_V11: ByteArray = "GGUF_REPLY_V11".toByteArray(StandardCharsets.US_ASCII)
    val HANDSHAKE_MAGIC_V11: ByteArray = "N11C".toByteArray(StandardCharsets.US_ASCII)

    fun readFully(input: InputStream, buffer: ByteArray): Boolean {
        var total = 0
        return try {
            while (total < buffer.size) {
                val read = input.read(buffer, total, buffer.size - total)
                if (read < 0) return false
                total += read
            }
            true
        } catch (_: java.io.IOException) {
            false
        }
    }

    @OptIn(ExperimentalUnsignedTypes::class)
    fun computeClusterAuthToken(
        secret: String,
        challenge: ByteArray = HANDSHAKE_CHALLENGE
    ): ByteArray {
        val state = ulongArrayOf(
            0x6a09e667f3bcc908UL,
            0xbb67ae8584caa73bUL,
            0x3c6ef372fe94f82bUL,
            0xa54ff53a5f1d36f1UL
        )
        val secretBytes = secret.toByteArray(StandardCharsets.UTF_8)
        val totalLen = secretBytes.size + challenge.size
        for (i in 0 until totalLen) {
            val b = if (i < secretBytes.size) secretBytes[i] else challenge[i - secretBytes.size]
            val uByte = (b.toInt() and 0xFF).toULong()
            val lane = i and 3
            val nextLane = (lane + 1) and 3
            val mixed = (state[lane] + (uByte * 0x9e3779b97f4a7c15UL)).rotateLeft(13)
            state[lane] = mixed xor state[nextLane]
        }
        for (round in 0 until 8) {
            for (lane in 0 until 4) {
                state[lane] = ((state[lane] * 0xbf58476d1ce4e5b9UL) + round.toULong()).rotateRight(17)
            }
        }
        val buf = ByteBuffer.allocate(32).order(ByteOrder.LITTLE_ENDIAN)
        for (word in state) {
            buf.putLong(word.toLong())
        }
        return buf.array()
    }

    fun decodeV10Request(secret: String, frame: ByteArray): ByteArray? {
        if (frame.size < 32) return null
        if (!frame.copyOfRange(0, 4).contentEquals(HANDSHAKE_MAGIC_V10)) return null
        val nonce = frame.copyOfRange(4, 12)
        val expected = computeClusterAuthToken(secret, HANDSHAKE_CHALLENGE + nonce)
        var diff = 0
        for (i in 0 until 20) {
            diff = diff or ((expected[i].toInt() and 0xFF) xor (frame[12 + i].toInt() and 0xFF))
        }
        return if (diff == 0) nonce else null
    }

    private fun replyMacV10(secret: String, nonce: ByteArray, cap: Int, cores: Int, flags: Int, status: Int): ByteArray {
        val data = REPLY_CHALLENGE_V10 + nonce +
            ByteBuffer.allocate(4).order(ByteOrder.LITTLE_ENDIAN).putInt(cap).array() +
            byteArrayOf(cores.toByte()) +
            ByteBuffer.allocate(2).order(ByteOrder.LITTLE_ENDIAN).putShort(flags.toShort()).array() +
            byteArrayOf(status.toByte())
        val token = computeClusterAuthToken(secret, data)
        return byteArrayOf(
            (token[8].toInt() xor token[24].toInt()).toByte(),
            (token[9].toInt() xor token[25].toInt()).toByte(),
            (token[10].toInt() xor token[26].toInt()).toByte(),
            (token[11].toInt() xor token[27].toInt()).toByte(),
            (token[12].toInt() xor token[28].toInt()).toByte(),
            (token[13].toInt() xor token[29].toInt()).toByte(),
            (token[14].toInt() xor token[30].toInt()).toByte(),
            (token[15].toInt() xor token[31].toInt()).toByte()
        )
    }

    fun buildV10Reply(secret: String, nonce: ByteArray, cap: Int, cores: Int, flags: Int, status: Int): ByteArray {
        val out = ByteBuffer.allocate(32).order(ByteOrder.LITTLE_ENDIAN)
        out.put("GGUF".toByteArray(StandardCharsets.US_ASCII))
        out.putInt(10)
        out.put(nonce)
        out.put(replyMacV10(secret, nonce, cap, cores, flags, status))
        out.putInt(cap)
        val packed = (status and 0xFF) or ((flags and 0xFFFF) shl 8) or ((cores and 0xFF) shl 24)
        out.putInt(packed)
        return out.array()
    }

    private fun hmacSha256(secret: String, message: ByteArray): ByteArray {
        val mac = Mac.getInstance("HmacSHA256")
        mac.init(SecretKeySpec(secret.toByteArray(StandardCharsets.UTF_8), "HmacSHA256"))
        return mac.doFinal(message)
    }

    fun decodeV11Request(secret: String, frame: ByteArray): ByteArray? {
        if (frame.size < 32) return null
        if (!frame.copyOfRange(0, 4).contentEquals(HANDSHAKE_MAGIC_V11)) return null
        if (RustWorkerBridge.isAvailable) {
            return RustWorkerBridge.decodeV11Request(secret, frame)
        }
        val nonce = frame.copyOfRange(4, 12)
        val expected = hmacSha256(secret, HANDSHAKE_CHALLENGE_V11 + nonce).copyOfRange(0, 20)
        return if (MessageDigest.isEqual(expected, frame.copyOfRange(12, 32))) nonce else null
    }

    private fun replyMacV11(secret: String, nonce: ByteArray, cap: Int, cores: Int, flags: Int, status: Int): ByteArray {
        val data = REPLY_CHALLENGE_V11 + nonce +
            ByteBuffer.allocate(4).order(ByteOrder.LITTLE_ENDIAN).putInt(cap).array() +
            byteArrayOf(cores.toByte()) +
            ByteBuffer.allocate(2).order(ByteOrder.LITTLE_ENDIAN).putShort(flags.toShort()).array() +
            byteArrayOf(status.toByte())
        return hmacSha256(secret, data).copyOfRange(0, 8)
    }

    fun buildV11Reply(secret: String, nonce: ByteArray, cap: Int, cores: Int, flags: Int, status: Int): ByteArray {
        RustWorkerBridge.buildV11Reply(secret, nonce, cap, cores, flags, status)?.let { return it }
        val out = ByteBuffer.allocate(32).order(ByteOrder.LITTLE_ENDIAN)
        out.put("GGUF".toByteArray(StandardCharsets.US_ASCII))
        out.putInt(11)
        out.put(nonce)
        out.put(replyMacV11(secret, nonce, cap, cores, flags, status))
        out.putInt(cap)
        val packed = (status and 0xFF) or ((flags and 0xFFFF) shl 8) or ((cores and 0xFF) shl 24)
        out.putInt(packed)
        return out.array()
    }

    fun verifyClusterAuthToken(secret: String, received: ByteArray): Boolean {
        if (received.size < 32) return false
        val expected = computeClusterAuthToken(secret, HANDSHAKE_CHALLENGE)
        var diff = 0
        for (i in 0 until 32) {
            diff = diff or ((expected[i].toInt() and 0xFF) xor (received[i].toInt() and 0xFF))
        }
        return diff == 0
    }

    fun isDefaultOrBlankSecret(secret: String?): Boolean {
        val trimmed = secret?.trim().orEmpty()
        return trimmed.isEmpty() || trimmed == "clusterd-default-hmac-key"
    }

    fun serveIncomingMasterSocket(
        socket: Socket,
        clusterSecret: String,
        capMb: Int,
        bigCoreCount: Int,
        flags: Int,
        status: Int,
        onLog: (String) -> Unit,
        onHandshakeVerified: () -> Unit
    ) {
        socket.use { sock ->
            sock.soTimeout = 4000
            val input: InputStream = sock.getInputStream()
            val output: OutputStream = sock.getOutputStream()

            val firstByte = ByteArray(1)
            if ((runCatching { input.read(firstByte, 0, 1) }.getOrDefault(-1)) != 1) return
            if (firstByte[0] != 'N'.code.toByte()) return

            val incoming = ByteArray(32)
            incoming[0] = firstByte[0]
            var totalRead = 1
            while (totalRead < 32) {
                val n = runCatching { input.read(incoming, totalRead, 32 - totalRead) }.getOrDefault(-1)
                if (n <= 0) break
                totalRead += n
            }

            val isV11 = totalRead >= 32 && incoming.copyOfRange(0, 4).contentEquals(HANDSHAKE_MAGIC_V11)
            if (!isV11) {
                onLog("Rejected non-v11 handshake from ${sock.inetAddress.hostAddress}")
                return
            }
            val nonce = decodeV11Request(clusterSecret, incoming)
            if (nonce == null) {
                onLog("Rejected unauthorized v11 handshake from ${sock.inetAddress.hostAddress} (nonce MAC mismatch)")
                return
            }

            val response = buildV11Reply(clusterSecret, nonce, capMb, bigCoreCount, flags, status)
            output.write(response)
            output.flush()
            onHandshakeVerified()
            if (totalRead > 0) {
                onLog("Verified nonce-bound GGUF RPC v11 (HMAC-SHA256) handshake with Master (${sock.inetAddress.hostAddress})")
            }

            val bwHeader = ByteArray(8)
            if (readFully(input, bwHeader) &&
                bwHeader.copyOfRange(0, 4).contentEquals("BWPR".toByteArray(StandardCharsets.US_ASCII))
            ) {
                val length = ByteBuffer.wrap(bwHeader, 4, 4).order(ByteOrder.LITTLE_ENDIAN).int
                if (length in 1..(4 * 1024 * 1024)) {
                    val payload = ByteArray(length)
                    if (readFully(input, payload)) {
                        output.write("BWOK".toByteArray(StandardCharsets.US_ASCII))
                        output.write(ByteBuffer.allocate(4).order(ByteOrder.LITTLE_ENDIAN).putInt(length).array())
                        output.write(payload)
                        output.flush()
                    }
                }
            }
        }
    }
}
