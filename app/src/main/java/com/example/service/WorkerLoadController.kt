package com.example.service
import android.app.ActivityManager
import android.app.ApplicationExitInfo
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.ComponentCallbacks2
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.wifi.WifiManager
import android.os.BatteryManager
import android.os.Binder
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import android.provider.Settings
import android.os.Process as AndroidProcess
import android.os.StatFs
import androidx.core.app.NotificationCompat
import com.example.BuildConfig
import com.example.MainActivity
import com.example.R
import com.example.data.AndroidKeystoreSecretProtector
import com.example.data.SilicaPreferencesRepository
import com.example.service.connect.AndroidMasterDiscovery
import com.example.service.connect.ConnectFailure
import com.example.service.connect.ConnectRequest
import com.example.service.connect.DiscoveryPolicy
import com.example.service.connect.MasterCandidate
import com.example.service.connect.MasterCandidateSource
import com.example.service.connect.MasterConnectionCoordinator
import com.example.service.connect.MasterConnectionState
import com.example.service.connect.MasterDiscovery
import com.example.service.connect.MasterLinkKind
import com.example.service.connect.MasterSession
import com.example.service.connect.MasterSessionStore
import com.example.service.connect.PairingRequirement
import com.example.service.connect.WorkerController
import com.example.service.connect.WorkerStartResult
import com.example.service.rpc.*
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import java.io.File
import java.io.InputStream
import java.io.OutputStream
import java.net.InetSocketAddress
import java.net.ServerSocket
import java.net.Socket
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.nio.charset.StandardCharsets
import java.security.MessageDigest
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import javax.crypto.Mac
import javax.crypto.spec.SecretKeySpec
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToLong
import kotlin.math.sqrt

object WorkerLoadController {
    private val lock = Any()
    @Volatile
    private var current = WorkerLoadStateSnapshot()

    fun snapshot(): WorkerLoadStateSnapshot = synchronized(lock) { current }

    fun reset() {
        synchronized(lock) {
            current = WorkerLoadStateSnapshot()
        }
    }

    fun recordDiskManifest(
        modelId: String,
        layerStart: Int,
        layerEnd: Int,
        diskCacheMb: Double,
        nativeRpcReady: Boolean,
        nowMs: Long = System.currentTimeMillis()
    ): WorkerLoadStateSnapshot = synchronized(lock) {
        val verified = nativeRpcReady &&
            current.residentLayersVerified &&
            current.residentShardMb > 0.0 &&
            current.verificationStatus == "verified"
        val nextPhase = when {
            !nativeRpcReady && (current.phase == "ready" || current.phase == "verifying") -> "failed"
            current.phase == "ready" && !verified -> "verifying"
            else -> current.phase
        }
        val nextVerificationStatus = when {
            !nativeRpcReady && (current.phase == "ready" || current.phase == "verifying") -> "failed"
            verified && nextPhase == "ready" -> "verified"
            current.phase == "failed" -> "failed"
            else -> "unverified"
        }
        val nextErrorCode = if (!nativeRpcReady && (current.phase == "ready" || current.phase == "verifying")) {
            current.errorCode ?: "NATIVE_RPC_UNAVAILABLE"
        } else {
            current.errorCode
        }
        val nextErrorDetail = if (!nativeRpcReady && (current.phase == "ready" || current.phase == "verifying")) {
            current.errorDetail ?: "Native RPC worker process became unavailable"
        } else {
            current.errorDetail
        }
        current = current.copy(
            modelId = if (current.modelId.isBlank()) modelId else current.modelId,
            phase = nextPhase,
            diskCacheMb = max(0.0, diskCacheMb),
            nativeRpcReady = nativeRpcReady,
            residentLayersVerified = verified && nextPhase == "ready",
            verificationStatus = nextVerificationStatus,
            computeLatencyMs = if (verified && nextPhase == "ready") current.computeLatencyMs else null,
            computeChecksum = if (verified && nextPhase == "ready") current.computeChecksum else null,
            errorCode = nextErrorCode,
            errorDetail = nextErrorDetail,
            updatedAtMs = nowMs
        )
        current
    }

    fun prepare(
        assignmentEpoch: Long,
        modelFingerprint: String,
        engineFingerprint: String,
        modelId: String,
        layerStart: Int,
        layerEnd: Int,
        assignedLayers: Int,
        expectedMb: Double,
        safeCapMb: Double,
        diskCacheMb: Double = current.diskCacheMb,
        nowMs: Long = System.currentTimeMillis()
    ): WorkerLoadControlResult = synchronized(lock) {
        var next = current
        if (next.modelFingerprint.isNotEmpty() && next.modelFingerprint != modelFingerprint) {
            next = next.copy(
                residentShardMb = 0.0,
                residentLayersVerified = false,
                assignedLayers = 0,
                layerStart = -1,
                layerEnd = -1
            )
        }
        if (!expectedMb.isFinite() || expectedMb < 0.0 || !safeCapMb.isFinite()) {
            val err = "Invalid shard size ($expectedMb MB) or safe cap ($safeCapMb MB)"
            next = next.copy(
                assignmentEpoch = assignmentEpoch,
                modelFingerprint = modelFingerprint,
                engineFingerprint = engineFingerprint,
                modelId = modelId,
                phase = "failed",
                residentShardMb = 0.0,
                diskCacheMb = max(0.0, diskCacheMb),
                residentLayersVerified = false,
                verificationStatus = "failed",
                computeLatencyMs = null,
                computeChecksum = null,
                errorCode = "INVALID_SHARD_SIZE",
                errorDetail = err,
                updatedAtMs = nowMs
            )
            current = next
            return WorkerLoadControlResult(false, 422, "INVALID_SHARD_SIZE", err, next, status = "failed")
        }
        if (expectedMb > safeCapMb + 1.0) {
            val err = "Shard ${"%.0f".format(expectedMb)} MB exceeds safe cap ${"%.0f".format(safeCapMb)} MB"
            next = next.copy(
                assignmentEpoch = assignmentEpoch,
                modelFingerprint = modelFingerprint,
                engineFingerprint = engineFingerprint,
                modelId = modelId,
                phase = "failed",
                residentShardMb = 0.0,
                diskCacheMb = max(0.0, diskCacheMb),
                residentLayersVerified = false,
                verificationStatus = "failed",
                computeLatencyMs = null,
                computeChecksum = null,
                errorCode = "SAFE_CAP_EXCEEDED",
                errorDetail = err,
                updatedAtMs = nowMs
            )
            current = next
            return WorkerLoadControlResult(false, 422, "SAFE_CAP_EXCEEDED", err, next, status = "failed")
        }
        next = next.copy(
            assignmentEpoch = assignmentEpoch,
            modelFingerprint = modelFingerprint,
            engineFingerprint = engineFingerprint,
            modelId = modelId,
            phase = "preparing",
            layerStart = layerStart,
            layerEnd = layerEnd,
            assignedLayers = assignedLayers,
            diskCacheMb = max(0.0, diskCacheMb),
            residentLayersVerified = false,
            verificationStatus = "unverified",
            computeLatencyMs = null,
            computeChecksum = null,
            errorCode = null,
            errorDetail = null,
            updatedAtMs = nowMs
        )
        current = next
        WorkerLoadControlResult(true, 200, null, null, next, status = "pending")
    }

    fun load(
        assignmentEpoch: Long,
        modelFingerprint: String,
        engineFingerprint: String,
        modelId: String,
        layerStart: Int,
        layerEnd: Int,
        assignedLayers: Int,
        expectedMb: Double,
        safeCapMb: Double,
        nativeRpcReady: Boolean,
        diskCacheMb: Double = current.diskCacheMb,
        nowMs: Long = System.currentTimeMillis()
    ): WorkerLoadControlResult = synchronized(lock) {
        if (!nativeRpcReady) {
            val err = "Native ggml RPC worker is unavailable (manifest_only mode cannot bind live tensors)"
            val next = current.copy(
                assignmentEpoch = assignmentEpoch,
                modelFingerprint = modelFingerprint,
                engineFingerprint = engineFingerprint,
                modelId = modelId,
                phase = "failed",
                residentShardMb = 0.0,
                diskCacheMb = max(0.0, diskCacheMb),
                residentLayersVerified = false,
                nativeRpcReady = false,
                verificationStatus = "failed",
                computeLatencyMs = null,
                computeChecksum = null,
                errorCode = "NATIVE_RPC_UNAVAILABLE",
                errorDetail = err,
                updatedAtMs = nowMs
            )
            current = next
            return WorkerLoadControlResult(false, 503, "NATIVE_RPC_UNAVAILABLE", err, next, status = "failed")
        }
        if (current.assignmentEpoch > 0L && assignmentEpoch < current.assignmentEpoch) {
            val err = "Stale load epoch $assignmentEpoch < active epoch ${current.assignmentEpoch}"
            val next = current.copy(
                phase = "failed",
                residentLayersVerified = false,
                verificationStatus = "failed",
                computeLatencyMs = null,
                computeChecksum = null,
                errorCode = "EPOCH_MISMATCH",
                errorDetail = err,
                updatedAtMs = nowMs
            )
            current = next
            return WorkerLoadControlResult(false, 409, "EPOCH_MISMATCH", err, next, status = "failed")
        }
        if (current.phase == "preparing" &&
            current.modelFingerprint.isNotEmpty() &&
            current.modelFingerprint != modelFingerprint
        ) {
            val err = "Model fingerprint mismatch between prepare ('${current.modelFingerprint}') and load ('$modelFingerprint')"
            val next = current.copy(
                phase = "failed",
                residentLayersVerified = false,
                verificationStatus = "failed",
                computeLatencyMs = null,
                computeChecksum = null,
                errorCode = "MODEL_FINGERPRINT_MISMATCH",
                errorDetail = err,
                updatedAtMs = nowMs
            )
            current = next
            return WorkerLoadControlResult(false, 409, "MODEL_FINGERPRINT_MISMATCH", err, next, status = "failed")
        }
        if (!expectedMb.isFinite() || expectedMb < 0.0 || !safeCapMb.isFinite()) {
            val err = "Invalid shard size ($expectedMb MB) or safe cap ($safeCapMb MB)"
            val next = current.copy(
                assignmentEpoch = assignmentEpoch,
                modelFingerprint = modelFingerprint,
                engineFingerprint = engineFingerprint,
                modelId = modelId,
                phase = "failed",
                residentShardMb = 0.0,
                diskCacheMb = max(0.0, diskCacheMb),
                residentLayersVerified = false,
                nativeRpcReady = true,
                verificationStatus = "failed",
                computeLatencyMs = null,
                computeChecksum = null,
                errorCode = "INVALID_SHARD_SIZE",
                errorDetail = err,
                updatedAtMs = nowMs
            )
            current = next
            return WorkerLoadControlResult(false, 422, "INVALID_SHARD_SIZE", err, next, status = "failed")
        }
        if (expectedMb > safeCapMb + 1.0) {
            val err = "Shard ${"%.0f".format(expectedMb)} MB exceeds safe cap ${"%.0f".format(safeCapMb)} MB"
            val next = current.copy(
                assignmentEpoch = assignmentEpoch,
                modelFingerprint = modelFingerprint,
                engineFingerprint = engineFingerprint,
                modelId = modelId,
                phase = "failed",
                residentShardMb = 0.0,
                diskCacheMb = max(0.0, diskCacheMb),
                residentLayersVerified = false,
                nativeRpcReady = true,
                verificationStatus = "failed",
                computeLatencyMs = null,
                computeChecksum = null,
                errorCode = "SAFE_CAP_EXCEEDED",
                errorDetail = err,
                updatedAtMs = nowMs
            )
            current = next
            return WorkerLoadControlResult(false, 422, "SAFE_CAP_EXCEEDED", err, next, status = "failed")
        }
        val next = current.copy(
            assignmentEpoch = assignmentEpoch,
            modelFingerprint = modelFingerprint,
            engineFingerprint = engineFingerprint,
            modelId = modelId,
            phase = "verifying",
            layerStart = layerStart,
            layerEnd = layerEnd,
            assignedLayers = assignedLayers,
            residentShardMb = max(0.0, expectedMb),
            diskCacheMb = max(0.0, diskCacheMb),
            residentLayersVerified = false,
            nativeRpcReady = true,
            verificationStatus = "unverified",
            computeLatencyMs = null,
            computeChecksum = null,
            errorCode = null,
            errorDetail = null,
            updatedAtMs = nowMs
        )
        current = next
        WorkerLoadControlResult(true, 200, null, null, next, status = "pending")
    }

    fun statusLabel(state: WorkerLoadStateSnapshot = snapshot()): String =
        if (state.phase == "ready" && state.residentLayersVerified) {
            "verified"
        } else if (state.phase == "failed") {
            "failed"
        } else {
            "pending"
        }

    fun runMicroTensorMatmulCheck(
        layers: Int,
        epoch: Long,
        modelFingerprint: String
    ): Pair<Double, String> {
        require(layers > 0) { "Cannot verify 0 assigned layers" }
        val dim = 8
        val startedNs = System.nanoTime()

        var fpHash = -3750763034362895579L xor epoch // 0xcbf29ce484222325
        for (byte in modelFingerprint.toByteArray(StandardCharsets.UTF_8)) {
            fpHash = fpHash xor (byte.toLong() and 0xffL)
            fpHash *= 1099511628211L
        }

        val scale = sqrt(1.0f / dim.toFloat())
        val a = Array(dim) { r ->
            FloatArray(dim) { c ->
                val mixA = ((fpHash ushr ((r + c) % 32)) and 0xffL).toFloat()
                (0.125f + mixA * 0.0025f + r * 0.03f) * scale
            }
        }
        val b = Array(dim) { r ->
            FloatArray(dim) { c ->
                val mixB = ((layers.toLong() + (r * 13 + c * 7).toLong()) and 0x7fL).toFloat()
                (0.25f + mixB * 0.003f + c * 0.02f) * scale
            }
        }
        val out = Array(dim) { FloatArray(dim) }
        for (r in 0 until dim) {
            for (c in 0 until dim) {
                var acc = 0.0f
                for (k in 0 until dim) {
                    acc += a[r][k] * b[k][c]
                }
                out[r][c] = acc
            }
        }

        var checksumHash = -3750763034362895579L
        var energy = 0.0
        for (row in out) {
            var sqSum = 0.0f
            for (v in row) {
                check(v.isFinite()) { "Micro-tensor matmul produced non-finite output" }
                sqSum += v * v
            }
            val invRms = 1.0f / sqrt(sqSum / dim.toFloat() + 1e-6f)
            for (v in row) {
                val normed = v * invRms
                check(normed.isFinite()) { "Micro-tensor RMSNorm produced non-finite output" }
                energy += abs(normed).toDouble()
                val q = (normed * 10000.0).roundToLong()
                for (shift in 0..56 step 8) {
                    val byte = ((q ushr shift) and 0xffL)
                    checksumHash = checksumHash xor byte
                    checksumHash *= 1099511628211L
                }
            }
        }
        check(energy.isFinite() && energy > 0.0) { "Micro-tensor output collapsed to zero energy" }

        val elapsedMs = (System.nanoTime() - startedNs) / 1_000_000.0
        val latencyMs = max(0.001, (elapsedMs * 1000.0).roundToLong() / 1000.0)
        val hex = "%016x".format(checksumHash)
        return latencyMs to hex
    }

    fun verify(
        expectedEpoch: Long? = null,
        expectedModelFingerprint: String? = null,
        nativeRpcReady: Boolean,
        rpcReachable: Boolean,
        nowMs: Long = System.currentTimeMillis(),
        computeRunner: (Int, Long, String) -> Pair<Double, String> = ::runMicroTensorMatmulCheck
    ): WorkerLoadControlResult = synchronized(lock) {
        if (expectedEpoch != null && current.assignmentEpoch != expectedEpoch) {
            val err = "Assignment epoch mismatch: worker has ${current.assignmentEpoch}, expected $expectedEpoch"
            val next = current.copy(
                phase = "failed",
                residentLayersVerified = false,
                verificationStatus = "failed",
                computeLatencyMs = null,
                computeChecksum = null,
                errorCode = "EPOCH_MISMATCH",
                errorDetail = err,
                updatedAtMs = nowMs
            )
            current = next
            return WorkerLoadControlResult(false, 422, "EPOCH_MISMATCH", err, next, status = "failed")
        }
        if (!expectedModelFingerprint.isNullOrBlank() && current.modelFingerprint != expectedModelFingerprint) {
            val err = "Model fingerprint mismatch: worker has '${current.modelFingerprint}', expected '$expectedModelFingerprint'"
            val next = current.copy(
                phase = "failed",
                residentLayersVerified = false,
                verificationStatus = "failed",
                computeLatencyMs = null,
                computeChecksum = null,
                errorCode = "MODEL_FINGERPRINT_MISMATCH",
                errorDetail = err,
                updatedAtMs = nowMs
            )
            current = next
            return WorkerLoadControlResult(false, 422, "MODEL_FINGERPRINT_MISMATCH", err, next, status = "failed")
        }
        if (current.assignedLayers <= 0 || current.layerEnd < current.layerStart || current.residentShardMb <= 0.0) {
            val err = "No resident tensor shard loaded for compute verification"
            val next = current.copy(
                phase = "failed",
                residentLayersVerified = false,
                verificationStatus = "failed",
                computeLatencyMs = null,
                computeChecksum = null,
                errorCode = "SHARD_NOT_RESIDENT",
                errorDetail = err,
                updatedAtMs = nowMs
            )
            current = next
            return WorkerLoadControlResult(false, 422, "SHARD_NOT_RESIDENT", err, next, status = "failed")
        }
        if (!nativeRpcReady || !rpcReachable) {
            val err = if (!nativeRpcReady) {
                "Native RPC worker process is unavailable during verification"
            } else {
                "Worker RPC socket did not accept verification TCP connection"
            }
            val next = current.copy(
                phase = "failed",
                nativeRpcReady = nativeRpcReady,
                residentLayersVerified = false,
                verificationStatus = "failed",
                computeLatencyMs = null,
                computeChecksum = null,
                errorCode = "RPC_SOCKET_UNREACHABLE",
                errorDetail = err,
                updatedAtMs = nowMs
            )
            current = next
            return WorkerLoadControlResult(false, 503, "RPC_SOCKET_UNREACHABLE", err, next, status = "failed")
        }
        val computeRes = runCatching {
            computeRunner(current.assignedLayers, current.assignmentEpoch, current.modelFingerprint)
        }
        return computeRes.fold(
            onSuccess = { (latencyMs, checksum) ->
                val next = current.copy(
                    phase = "ready",
                    nativeRpcReady = true,
                    residentLayersVerified = true,
                    verificationStatus = "verified",
                    computeLatencyMs = latencyMs,
                    computeChecksum = checksum,
                    errorCode = null,
                    errorDetail = null,
                    updatedAtMs = nowMs
                )
                current = next
                val metrics = WorkerVerifyMetrics(
                    verified = true,
                    computeLatencyMs = latencyMs,
                    checksum = checksum,
                    rpcReachable = true,
                    assignedLayers = next.assignedLayers,
                    layerStart = next.layerStart,
                    layerEnd = next.layerEnd
                )
                WorkerLoadControlResult(true, 200, null, null, next, status = "verified", verification = metrics)
            },
            onFailure = { err ->
                val msg = "Micro-tensor compute check failed: ${err.message ?: "unknown error"}"
                val next = current.copy(
                    phase = "failed",
                    residentLayersVerified = false,
                    verificationStatus = "failed",
                    computeLatencyMs = null,
                    computeChecksum = null,
                    errorCode = "COMPUTE_VERIFY_FAILED",
                    errorDetail = msg,
                    updatedAtMs = nowMs
                )
                current = next
                WorkerLoadControlResult(false, 422, "COMPUTE_VERIFY_FAILED", msg, next, status = "failed")
            }
        )
    }

    fun unload(
        reason: String? = null,
        nativeRpcReady: Boolean = current.nativeRpcReady,
        nowMs: Long = System.currentTimeMillis()
    ): WorkerLoadStateSnapshot = synchronized(lock) {
        val next = current.copy(
            phase = "idle",
            layerStart = -1,
            layerEnd = -1,
            assignedLayers = 0,
            residentShardMb = 0.0,
            residentLayersVerified = false,
            nativeRpcReady = nativeRpcReady,
            verificationStatus = null,
            computeLatencyMs = null,
            computeChecksum = null,
            errorCode = null,
            errorDetail = reason,
            updatedAtMs = nowMs
        )
        current = next
        next
    }

    fun toJson(state: WorkerLoadStateSnapshot = snapshot()): org.json.JSONObject =
        org.json.JSONObject().apply {
            put("assignmentEpoch", state.assignmentEpoch)
            put("modelFingerprint", state.modelFingerprint)
            put("engineFingerprint", state.engineFingerprint)
            put("modelId", state.modelId)
            put("phase", state.phase)
            put("layerStart", state.layerStart)
            put("layerEnd", state.layerEnd)
            put("assignedLayers", state.assignedLayers)
            put("residentShardMb", state.residentShardMb)
            put("diskCacheMb", state.diskCacheMb)
            put("residentLayersVerified", state.residentLayersVerified)
            put("nativeRpcReady", state.nativeRpcReady)
            if (state.verificationStatus != null) put("verificationStatus", state.verificationStatus)
            if (state.computeLatencyMs != null) put("computeLatencyMs", state.computeLatencyMs)
            if (state.computeChecksum != null) put("computeChecksum", state.computeChecksum)
            if (state.errorCode != null) put("errorCode", state.errorCode) else put("errorCode", org.json.JSONObject.NULL)
            if (state.errorDetail != null) put("errorDetail", state.errorDetail) else put("errorDetail", org.json.JSONObject.NULL)
            put("updatedAtMs", state.updatedAtMs)
        }
}
