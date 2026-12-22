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

enum class ComputeBackend(val label: String) {
    VULKAN_FP16("Vulkan 1.2+ Compute (VK_KHR_16bit_storage)"),
    ARM_V8_2_DOTPROD("ARMv8.2+ NEON DotProd / i8mm"),
    ARM_V8_0_NEON("ARMv8.0-A NEON (Multi-Threaded CPU)")
}

enum class WorkerRunState(val badge: String) {
    STOPPED("STOPPED"),
    PROBING("PROBING HARDWARE"),
    RUNNING_USB("ONLINE (USB :50055)"),
    RUNNING_WIFI("ONLINE (Wi-Fi :50055)"),
    THROTTLED_THERMAL("PAUSED (THERMAL / BATTERY)"),
    SHEDDING_MEMORY("EMERGENCY SHED_LAYERS (LMKD GUARD)")
}

enum class ThermalScalingTier(val label: String, val policyCode: String) {
    BOOST_COOL("BOOST (<40°C)", "performance"),
    BALANCED_WARM("BALANCED (40–48°C)", "balanced"),
    THROTTLE_HOT("THROTTLED (>48°C)", "throttle"),
    SHED_LAYERS_CRITICAL("SHED LAYERS (>=52°C)", "shed_layers")
}

data class ThermalScalingDecision(
    val tier: ThermalScalingTier,
    val targetThreads: Int,
    val contextWindowTokens: Int,
    val loadAllocationScale: Float,
    val safeRamCapPercent: Int,
    val threadNicePriority: Int,
    val shouldShedLayers: Boolean,
    val allowGpuOffload: Boolean,
    val reason: String
)

data class LayerSheddingPlan(
    val activeLayersAssigned: Int,
    val assignedLayerStart: Int,
    val assignedLayerEnd: Int,
    val assignedRamMb: Long,
    val layersShedCount: Int,
    val didShed: Boolean
)

data class WorkerLoadStateSnapshot(
    val assignmentEpoch: Long = 0L,
    val modelFingerprint: String = "",
    val engineFingerprint: String = "",
    val modelId: String = "",
    val phase: String = "idle",
    val layerStart: Int = -1,
    val layerEnd: Int = -1,
    val assignedLayers: Int = 0,
    val residentShardMb: Double = 0.0,
    val diskCacheMb: Double = 0.0,
    val residentLayersVerified: Boolean = false,
    val nativeRpcReady: Boolean = false,
    val verificationStatus: String? = null,
    val computeLatencyMs: Double? = null,
    val computeChecksum: String? = null,
    val errorCode: String? = null,
    val errorDetail: String? = null,
    val updatedAtMs: Long = 0L
)

data class WorkerVerifyMetrics(
    val verified: Boolean,
    val computeLatencyMs: Double,
    val checksum: String,
    val rpcReachable: Boolean,
    val assignedLayers: Int,
    val layerStart: Int,
    val layerEnd: Int
) {
    fun toJson(): org.json.JSONObject =
        org.json.JSONObject().apply {
            put("verified", verified)
            put("computeLatencyMs", computeLatencyMs)
            put("checksum", checksum)
            put("rpcReachable", rpcReachable)
            put("assignedLayers", assignedLayers)
            put("layerStart", layerStart)
            put("layerEnd", layerEnd)
        }
}

data class WorkerLoadControlResult(
    val ok: Boolean,
    val httpStatus: Int,
    val errorCode: String? = null,
    val errorDetail: String? = null,
    val loadState: WorkerLoadStateSnapshot,
    val status: String = if (ok) "pending" else "failed",
    val verification: WorkerVerifyMetrics? = null
)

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
                errorCode = "EPOCH_MISMATCH",
                errorDetail = err,
                updatedAtMs = nowMs
            )
            current = next
            return WorkerLoadControlResult(false, 422, "EPOCH_MISMATCH", err, next, status = "failed")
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

/**
 * Dynamic thermal-aware scaling policy for the Android RPC worker:
 * - Below 40.0°C: elevates thread priority (nice -8), boosts performance thread budget,
 *   full 4096-token context window, and 100% safe load allocation.
 * - 40.0°C .. 48.0°C: balanced thermal sustain stepping threads, context window (3072 -> 2048),
 *   and load allocation (0.85 -> 0.70) to avoid overheating.
 * - Above 48.0°C internal heat: progressively throttles threads (2 -> 1), drops priority (nice +8/+12),
 *   shrinks context window to 1024 tokens, disables GPU offload, and sheds layers (0.50 -> 0.25).
 * - >= 52.0°C internal heat (or >= 45.0°C battery / <15% unplugged): full layer shed (0.0 load, 0L)
 *   and thermal pause until cooled.
 */
object ThermalScalingPolicy {
    const val COOL_BOOST_THRESHOLD_C = 40.0f
    const val COOL_RESUME_HYSTERESIS_C = 38.5f
    const val INTERNAL_THROTTLE_THRESHOLD_C = 48.0f
    const val CRITICAL_SHED_THRESHOLD_C = 52.0f
    const val BATTERY_CRITICAL_C = 45.0f

    fun evaluate(
        internalHeatC: Float,
        batteryTempC: Float,
        thermalHeadroom: Float = 0.25f,
        batteryPercent: Int = 100,
        isPluggedIn: Boolean = true,
        totalCores: Int = 8,
        bigCores: Int = 4,
        totalRamMb: Long = 8192L,
        legacyHardwareMode: Boolean = false,
        threadOverride: Int = 0,
        previousTier: ThermalScalingTier = ThermalScalingTier.BOOST_COOL
    ): ThermalScalingDecision {
        val safeTotalCores = totalCores.coerceAtLeast(1)
        val safeBigCores = bigCores.coerceIn(1, safeTotalCores)
        val effectiveHeatC = max(internalHeatC, batteryTempC)

        val maxPerfCores = when {
            legacyHardwareMode -> min(safeBigCores, 2)
            safeTotalCores >= 6 -> max(4, min(safeTotalCores - 2, 6))
            else -> max(2, safeBigCores).coerceAtMost(safeTotalCores)
        }
        val boostedThreads = if (threadOverride > 0) {
            threadOverride.coerceIn(1, safeTotalCores)
        } else {
            max(safeBigCores, maxPerfCores).coerceIn(1, max(maxPerfCores, safeBigCores))
        }
        val maxRamPct = if (totalRamMb <= 2048L || legacyHardwareMode) 40 else 50
        val fullContext = if (legacyHardwareMode || totalRamMb <= 3072L) 2048 else 4096

        val lowBatteryUnplugged = batteryPercent < 15 && !isPluggedIn
        val criticalAdpf = !thermalHeadroom.isNaN() && thermalHeadroom >= 1.0f && effectiveHeatC >= INTERNAL_THROTTLE_THRESHOLD_C
        val criticalHeat = effectiveHeatC >= CRITICAL_SHED_THRESHOLD_C || batteryTempC >= BATTERY_CRITICAL_C

        // 1. Critical heat / battery -> emergency full layer shed (0L)
        if (lowBatteryUnplugged || criticalHeat || criticalAdpf) {
            val why = when {
                lowBatteryUnplugged -> "Unplugged battery ${batteryPercent}% (<15%) — shedding all layers"
                batteryTempC >= BATTERY_CRITICAL_C -> "Battery ${"%.1f".format(batteryTempC)}°C (>=45°C) — emergency layer shed"
                criticalHeat -> "Internal heat ${"%.1f".format(effectiveHeatC)}°C (>=52°C) — emergency layer shed"
                else -> "ADPF thermal saturation (${"%.2f".format(thermalHeadroom)}) at ${"%.1f".format(effectiveHeatC)}°C — shedding all layers"
            }
            return ThermalScalingDecision(
                tier = ThermalScalingTier.SHED_LAYERS_CRITICAL,
                targetThreads = 1,
                contextWindowTokens = 512,
                loadAllocationScale = 0.0f,
                safeRamCapPercent = 25,
                threadNicePriority = AndroidProcess.THREAD_PRIORITY_LOWEST,
                shouldShedLayers = true,
                allowGpuOffload = false,
                reason = why
            )
        }

        // 2. Internal heat exceeds 48°C -> progressive throttle & partial layer shedding
        if (effectiveHeatC > INTERNAL_THROTTLE_THRESHOLD_C) {
            val severeBand = effectiveHeatC >= 50.0f
            val throttledThreads = if (severeBand) {
                1
            } else {
                min(2, boostedThreads).coerceAtLeast(1)
            }
            val loadScale = if (severeBand) 0.25f else 0.50f
            val ramPct = min(maxRamPct, if (severeBand) 30 else 35)
            val nice = if (severeBand) 12 else 8
            return ThermalScalingDecision(
                tier = ThermalScalingTier.THROTTLE_HOT,
                targetThreads = throttledThreads,
                contextWindowTokens = 1024,
                loadAllocationScale = loadScale,
                safeRamCapPercent = ramPct,
                threadNicePriority = nice,
                shouldShedLayers = true,
                allowGpuOffload = false,
                reason = "Internal heat ${"%.1f".format(effectiveHeatC)}°C (>48°C) — throttling to $throttledThreads thread(s), 1024 ctx, ${(loadScale * 100).toInt()}% load"
            )
        }

        // 3. Below 40°C (with hysteresis when stepping back up from hot tiers) -> boost priority, threads, context & load
        val coolResumeCeiling = when (previousTier) {
            ThermalScalingTier.THROTTLE_HOT, ThermalScalingTier.SHED_LAYERS_CRITICAL -> COOL_RESUME_HYSTERESIS_C
            ThermalScalingTier.BALANCED_WARM -> 39.0f
            ThermalScalingTier.BOOST_COOL -> COOL_BOOST_THRESHOLD_C
        }
        if (effectiveHeatC < coolResumeCeiling) {
            return ThermalScalingDecision(
                tier = ThermalScalingTier.BOOST_COOL,
                targetThreads = boostedThreads,
                contextWindowTokens = fullContext,
                loadAllocationScale = 1.0f,
                safeRamCapPercent = maxRamPct,
                threadNicePriority = -8,
                shouldShedLayers = false,
                allowGpuOffload = !legacyHardwareMode,
                reason = "Cool (${"%.1f".format(effectiveHeatC)}°C < 40°C) — boosted priority (nice -8), $boostedThreads threads, $fullContext ctx, 100% load"
            )
        }

        // 4. Warm balanced band (40°C .. 48°C) -> progressive step-down before 48°C threshold
        val upperWarmBand = effectiveHeatC >= 44.0f
        val balancedThreads = if (upperWarmBand) {
            max(2, boostedThreads - 2).coerceAtMost(boostedThreads)
        } else {
            max(2, boostedThreads - 1).coerceAtMost(boostedThreads)
        }
        val balancedCtx = if (upperWarmBand || legacyHardwareMode) 2048 else min(fullContext, 3072)
        val balancedScale = if (upperWarmBand) 0.70f else 0.85f
        val balancedRamPct = min(maxRamPct, if (upperWarmBand) 40 else 45)
        val balancedNice = if (upperWarmBand) 4 else 0
        return ThermalScalingDecision(
            tier = ThermalScalingTier.BALANCED_WARM,
            targetThreads = balancedThreads,
            contextWindowTokens = balancedCtx,
            loadAllocationScale = balancedScale,
            safeRamCapPercent = balancedRamPct,
            threadNicePriority = balancedNice,
            shouldShedLayers = false,
            allowGpuOffload = !legacyHardwareMode && !upperWarmBand,
            reason = "Warm (${"%.1f".format(effectiveHeatC)}°C) — balanced $balancedThreads threads, $balancedCtx ctx, ${(balancedScale * 100).toInt()}% load"
        )
    }

    /**
     * Computes deterministic automatic layer-shedding when temperature exceeds 48.0°C (THROTTLE_HOT)
     * or hits emergency/RAM critical ceilings (SHED_LAYERS_CRITICAL):
     * - Normal (<40°C) and balanced (40..48°C): preserves all assigned layers (didShed = false).
     * - Hot (>48°C, scale 0.50..0.25): immediately sheds >=50%..75% of assigned layers (at least 1 layer).
     * - Critical (>=52°C or scale <= 0.0): sheds 100% of assigned layers (0L).
     */
    fun computeAutomaticLayerShedding(
        currentLayers: Int,
        layerStart: Int,
        layerEnd: Int,
        assignedRamMb: Long,
        decision: ThermalScalingDecision
    ): LayerSheddingPlan {
        val safeLayers = currentLayers.coerceAtLeast(0)
        if (!decision.shouldShedLayers || safeLayers <= 0) {
            return LayerSheddingPlan(
                activeLayersAssigned = safeLayers,
                assignedLayerStart = if (safeLayers > 0 && layerStart >= 0) layerStart else -1,
                assignedLayerEnd = if (safeLayers > 0 && layerEnd >= layerStart) layerEnd else -1,
                assignedRamMb = if (safeLayers > 0) assignedRamMb.coerceAtLeast(0L) else 0L,
                layersShedCount = 0,
                didShed = false
            )
        }
        if (decision.tier == ThermalScalingTier.SHED_LAYERS_CRITICAL || decision.loadAllocationScale <= 0.0f) {
            return LayerSheddingPlan(
                activeLayersAssigned = 0,
                assignedLayerStart = -1,
                assignedLayerEnd = -1,
                assignedRamMb = 0L,
                layersShedCount = safeLayers,
                didShed = true
            )
        }
        val scaledKeep = (safeLayers * decision.loadAllocationScale).toInt()
        val retainedLayers = min(safeLayers - 1, scaledKeep).coerceAtLeast(0)
        val shedCount = (safeLayers - retainedLayers).coerceAtLeast(0)
        if (retainedLayers <= 0) {
            return LayerSheddingPlan(
                activeLayersAssigned = 0,
                assignedLayerStart = -1,
                assignedLayerEnd = -1,
                assignedRamMb = 0L,
                layersShedCount = safeLayers,
                didShed = shedCount > 0
            )
        }
        val safeStart = if (layerStart >= 0) layerStart else 0
        val newEnd = safeStart + retainedLayers - 1
        val newRamMb = max(0L, (assignedRamMb.coerceAtLeast(0L) * retainedLayers.toLong()) / safeLayers.toLong())
        return LayerSheddingPlan(
            activeLayersAssigned = retainedLayers,
            assignedLayerStart = safeStart,
            assignedLayerEnd = newEnd,
            assignedRamMb = newRamMb,
            layersShedCount = shedCount,
            didShed = shedCount > 0
        )
    }
}

data class DeviceTelemetryState(
    val apiLevel: Int = Build.VERSION.SDK_INT,
    val releaseName: String = Build.VERSION.RELEASE ?: "Android",
    val deviceModel: String = "${Build.MANUFACTURER} ${Build.MODEL}",
    val socHardware: String = Build.HARDWARE ?: "arm64-v8a",
    val totalRamMb: Long = 0L,
    val availableRamMb: Long = 0L,
    val safeCapMb: Long = 0L,
    val swapTotalMb: Long = 0L,
    val swapFreeMb: Long = 0L,
    val ramBoostBonusMb: Long = 0L,
    val isLowMemory: Boolean = false,
    val ramBoostEnabled: Boolean = true,
    val ramBoostTier: String = "None",
    val workerVmRssMb: Long = 0L,
    val workerVmSwapMb: Long = 0L,
    val recentLmkKill: Boolean = false,
    val lmkBackoffStepCount: Int = 0,
    val dualGpuCpuEnabled: Boolean = true,
    val secondaryCpuRpcPort: Int = 0,
    val secondaryCpuSafeCapMb: Long = 0L,
    val bigCoreCount: Int = 4,
    val totalCoreCount: Int = Runtime.getRuntime().availableProcessors(),
    val threadOverride: Int = 0,
    val safeRamPercentOverride: Int = 0,
    val cpuFeatures: String = "asimd",
    val hasDotProd: Boolean = false,
    val hasI8mm: Boolean = false,
    val vulkanProbePassed: Boolean = false,
    val hasVulkan16BitStorage: Boolean = false,
    val vulkanApiVersion: String = "None",
    val vulkanDeviceName: String = "Not Probed",
    val activeBackend: ComputeBackend = ComputeBackend.ARM_V8_0_NEON,
    val batteryPercent: Int = 100,
    val isPluggedIn: Boolean = true,
    val temperatureCelsius: Float = 31.0f,
    val internalHeatCelsius: Float = 31.0f,
    val thermalSensorSource: String = "battery",
    val thermalHeadroom: Float = 0.25f,
    val thermalStatusLabel: String = "THERMAL_STATUS_NONE",
    val thermalScalingTier: ThermalScalingTier = ThermalScalingTier.BOOST_COOL,
    val targetContextTokens: Int = 4096,
    val loadAllocationScale: Float = 1.0f,
    val threadNicePriority: Int = -8,
    val shouldShedLayers: Boolean = false,
    val layersShedCount: Int = 0,
    val workerState: WorkerRunState = WorkerRunState.STOPPED,
    val usbLoopbackOnly: Boolean = true,
    val bindAddress: String = "0.0.0.0:50055",
    val clusterSecret: String = "clusterd-default-hmac-key",
    val nativeBinaryPath: String = "",
    val nativeBinaryPresent: Boolean = false,
    val pageAlignment16KbReady: Boolean = true,
    val activeLayersAssigned: Int = 0,
    val assignedLayerStart: Int = -1,
    val assignedLayerEnd: Int = -1,
    val assignedRamMb: Long = 0L,
    val vulkanFallbackActive: Boolean = false,
    /** True only once the native rpc_server reports it actually serves a GPU device. */
    val nativeGpuDeviceActive: Boolean = false,
    /** Selected dynamic ggml-cpu backend library (e.g. libggml-cpu-android_armv8.2_1.so). */
    val nativeCpuVariant: String = "",
    val thermalThrottleThreads: Int = 0,
    val handshakesCompleted: Int = 0,
    val lastTrimLevel: Int = 0,
    val pairedMasterAddress: String = "Not Paired (:50055 Ready)",
    val isScanningMaster: Boolean = false,
    val pairingQrPayload: String = "clusterd://pair?master=127.0.0.1:3000&rpc=50055",
    val calibration: CalibrationProfile = CalibrationProfile(),
    val diagnosticReport: DiagnosticReport? = null,
    val isDiagnosing: Boolean = false,
    val developerModeEnabled: Boolean = false,
    val legacyHardwareMode: Boolean = false,
    val legacyGraphicsMode: Boolean = false,
    val graphicsTierLabel: String = "Auto",
    val tempSlopeCPerMin: Float = 0.0f,
    val thermalPressureScore: Float = 0.0f,
    val ramPressureScore: Float = 0.0f,
    val masterAdaptiveLoadFactor: Float = 1.0f,
    val masterRecommendedContextTokens: Int = 0,
    val masterThreadCap: Int = 0,
    val loadBalancerReason: String = "Nominal",
    val eventLogs: List<String> = emptyList(),
    val workerId: String = "",
    val workerLoadPhase: String = "idle",
    val workerVerificationStatus: String = "unverified",
    val workerVerifiedLatencyMs: Double? = null
) {
    /**
     * Compute backend actually serving this worker. The probe-derived [activeBackend] is only
     * shown while a GPU device is live; otherwise this reports the NEON CPU backend the native
     * process fell back to, so the worker's own UI cannot claim a GPU it is not using.
     */
    val servedBackend: ComputeBackend
        get() = if (RpcService.advertiseVulkanGpu(this)) activeBackend else ComputeBackend.ARM_V8_0_NEON

    val servedBackendLabel: String
        get() = servedBackend.label
}

internal typealias GgmlRpcDeviceTelemetry = com.example.service.rpc.GgmlRpcDeviceTelemetry

class RpcService : Service(), ComponentCallbacks2, WorkerController, WorkerRuntimeOps {

    companion object {
        internal fun advertiseVulkanGpu(snap: DeviceTelemetryState): Boolean =
            NativeRpcProcessManager.advertiseVulkanGpu(snap)

        fun isVulkanRuntimeFaultLine(line: String): Boolean =
            NativeRpcProcessManager.isVulkanRuntimeFaultLine(line)

        fun shouldTriggerNeonFallback(
            useGpu: Boolean,
            runtimeFailureDetected: Boolean,
            fatalCrashSignal: Boolean,
            fastVulkanCrash: Boolean
        ): Boolean = NativeRpcProcessManager.shouldTriggerNeonFallback(
            useGpu = useGpu,
            runtimeFailureDetected = runtimeFailureDetected,
            fatalCrashSignal = fatalCrashSignal,
            fastVulkanCrash = fastVulkanCrash
        )

        internal fun vulkanProbeLogLine(
            snap: DeviceTelemetryState,
            vk: HardwareProbe.VulkanProbeResult
        ): String = NativeRpcProcessManager.vulkanProbeLogLine(snap, vk)

        internal fun advertiseVulkanGpu(
            probePassed: Boolean,
            has16BitStorage: Boolean,
            nativeGpuDeviceActive: Boolean,
            legacyHardwareMode: Boolean,
            vulkanFallbackActive: Boolean
        ): Boolean = NativeRpcProcessManager.advertiseVulkanGpu(
            probePassed = probePassed,
            has16BitStorage = has16BitStorage,
            nativeGpuDeviceActive = nativeGpuDeviceActive,
            legacyHardwareMode = legacyHardwareMode,
            vulkanFallbackActive = vulkanFallbackActive
        )

        internal fun parseNativeChildPid(line: String): Int? =
            NativeRpcProcessManager.parseNativeChildPid(line)

        internal fun parseNativeProcMemMb(line: String): Pair<Long, Long>? =
            NativeRpcProcessManager.parseNativeProcMemMb(line)

        /**
         * Memory watchdog tripwire replacing deprecated Android 14+ `onTrimMemory` callbacks:
         * sheds layers when active child `VmSwap >= 64 MB`, `ActivityManager.MemoryInfo.lowMemory`
         * is flagged, or physical `MemAvailable < RAM_CRITICAL_TIER_MB` (400 MB).
         */
        internal fun shouldTripMemoryWatchdog(
            availableMb: Long,
            isLowMemory: Boolean,
            workerVmSwapMb: Long,
            hasActiveProcess: Boolean
        ): Boolean =
            (hasActiveProcess && workerVmSwapMb >= 64L) ||
                isLowMemory ||
                availableMb < DynamicLoadBalancer.RAM_CRITICAL_TIER_MB

        /** Upper bound for one supervisor [WorkerRuntimeOps.bind] attempt waiting for worker ready. */
        internal const val WORKER_BIND_TIMEOUT_MS = 90_000L

        /** Poll interval while a supervisor bind() waits for the worker to reach a running state. */
        internal const val SUPERVISOR_BIND_POLL_MS = 250L

        /** Stable serving time before a persisted LMK backoff is cleared automatically. */
        internal const val LMK_BACKOFF_STABLE_RESET_MS = 10 * 60_000L

        /**
         * Maps a telemetry snapshot to a reconnect-defer reason (null = reconnect may proceed):
         * an active memory shed / thermal throttle, low memory, or an LMK backoff in effect.
         * Shared by [WorkerRuntimeOps.deferReason] and the unit tests so the gate is pure.
         */
        internal fun computeDeferReason(tel: DeviceTelemetryState): String? = when {
            tel.workerState == WorkerRunState.SHEDDING_MEMORY -> "memory shedding active (LMK guard)"
            tel.workerState == WorkerRunState.THROTTLED_THERMAL -> "thermal throttled"
            tel.isLowMemory -> "low memory"
            tel.recentLmkKill || tel.lmkBackoffStepCount > 0 -> "LMK backoff active (step ${tel.lmkBackoffStepCount})"
            else -> null
        }

        internal fun applyNativeChildTelemetry(
            line: String,
            onChildPid: ((Int) -> Unit)? = null
        ) {
            parseNativeChildPid(line)?.let { pid ->
                onChildPid?.invoke(pid)
                return
            }
            parseNativeProcMemMb(line)?.let { (rssMb, swapMb) ->
                _telemetry.update { it.copy(workerVmRssMb = rssMb, workerVmSwapMb = swapMb) }
                return
            }
            val trimmed = line.trim()
            if (trimmed.startsWith("ggml_cpu_variant=")) {
                val variant = trimmed.removePrefix("ggml_cpu_variant=").trim()
                if (variant.isNotEmpty()) {
                    _telemetry.update { it.copy(nativeCpuVariant = variant) }
                }
                return
            }
            val active = GgmlRpcDeviceTelemetry.parseType(line) ?: return
            _telemetry.update { it.copy(nativeGpuDeviceActive = active) }
        }

        /**
         * Records the ggml device the native rpc_server reports it actually serves.
         * Advertisement stays off until it says GPU; see [advertiseVulkanGpu].
         */
        internal fun applyGgmlRpcDeviceTelemetry(line: String) {
            applyNativeChildTelemetry(line, null)
        }

        internal fun clearNativeGpuDeviceTelemetry() {
            if (_telemetry.value.nativeGpuDeviceActive) {
                _telemetry.update { it.copy(nativeGpuDeviceActive = false) }
            }
        }

        internal fun readFully(input: InputStream, buffer: ByteArray): Boolean =
            RpcHandshakeProtocol.readFully(input, buffer)

        const val DEFAULT_RPC_PORT = 50055
        const val CHANNEL_ID = "clusterd_worker_channel"
        const val NOTIFICATION_ID = 50055

        /** Watchdog restart budget before a crashed shared worker parks in Degraded. */
        const val MAX_WORKER_RECONNECT_ATTEMPTS = 5
        const val ACTION_START_WORKER = "com.example.service.action.START_WORKER"
        const val ACTION_CONNECT = "com.example.service.action.CONNECT"
        const val ACTION_FORGET_MASTER = "com.example.service.action.FORGET_MASTER"
        const val ACTION_PAIR_QR = "com.example.service.action.PAIR_QR"
        const val ACTION_SET_SHARE_PHONE = "com.example.service.action.SET_SHARE_PHONE"
        const val ACTION_RECONNECT_WORKER = "com.example.service.action.RECONNECT_WORKER"
        const val ACTION_STOP_FREE_RAM = "com.example.service.action.STOP_FREE_RAM"
        const val ACTION_SIMULATE_TRIM = "com.example.service.action.SIMULATE_TRIM"
        const val ACTION_TOGGLE_BIND_MODE = "com.example.service.action.TOGGLE_BIND_MODE"
        const val ACTION_AUTO_DETECT_MASTER = "com.example.service.action.AUTO_DETECT_MASTER"
        const val ACTION_PAIR_QR_URI = "com.example.service.action.PAIR_QR_URI"
        const val ACTION_AUTO_CALIBRATE = "com.example.service.action.AUTO_CALIBRATE"
        const val ACTION_RUN_DIAGNOSTICS = "com.example.service.action.RUN_DIAGNOSTICS"
        const val EXTRA_USB_ONLY = "extra_usb_only"
        const val EXTRA_CLUSTER_SECRET = "extra_cluster_secret"
        const val EXTRA_API_TOKEN = "extra_api_token"
        const val EXTRA_FORCE_EMBEDDED_RPC = "extra_force_embedded_rpc"
        const val EXTRA_NATIVE_RPC = "extra_native_rpc"
        const val EXTRA_RPC_PORT = "extra_rpc_port"
        const val EXTRA_QR_URI = "extra_qr_uri"
        const val EXTRA_HEADLESS = "extra_headless"
        const val EXTRA_CONNECT_TARGET = "extra_connect_target"
        const val EXTRA_SHARE_PHONE = "extra_share_phone"
        const val EXTRA_USER_INITIATED = "extra_user_initiated"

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

        private val _telemetry = MutableStateFlow(DeviceTelemetryState())
        val telemetry: StateFlow<DeviceTelemetryState> = _telemetry.asStateFlow()

        @Volatile
        private var activeService: RpcService? = null

        // Phase 2.6c: exit-137 (OOM kill) latch. When a child process is killed
        // by the kernel (exit code 137 = 128 + SIGKILL), this latch is set to
        // prevent immediate respawn and allow memory to be reclaimed.
        @Volatile
        private var oomKillLatch: Boolean = false

        @Volatile
        private var oomKillLatchMs: Long = 0L

        /** Set the exit-137 latch with a cooldown timestamp. */
        fun setOomKillLatch() {
            oomKillLatch = true
            oomKillLatchMs = System.currentTimeMillis()
        }

        /**
         * Records either child exit-137 (SIGKILL) or parent `ApplicationExitInfo.REASON_LOW_MEMORY`,
         * arms the 30s respawn cooldown latch, and steps down the physical RAM ceiling by 5%
         * (down to 25% minimum) so subsequent loads remain LMK-safe.
         */
        fun recordLmkBackoff(context: Context?, source: String) {
            setOomKillLatch()
            val untilMs = oomKillLatchMs + 30_000L
            var newPct = DynamicLoadBalancer.SAFE_RAM_PERCENT_DEFAULT
            var newSteps = 1
            _telemetry.update { cur ->
                val basePct = DynamicLoadBalancer.effectiveSafeRamPercent(cur.safeRamPercentOverride)
                newPct = (basePct - 5).coerceIn(
                    DynamicLoadBalancer.SAFE_RAM_PERCENT_MIN,
                    DynamicLoadBalancer.SAFE_RAM_PERCENT_MAX
                )
                newSteps = cur.lmkBackoffStepCount + 1
                val boundedCap = if (cur.totalRamMb > 0L) {
                    val recomputed = DynamicLoadBalancer.androidSpawnSafeCapMb(
                        cur.totalRamMb,
                        max(cur.availableRamMb, 769L),
                        Long.MAX_VALUE,
                        newPct
                    )
                    if (cur.availableRamMb <= 768L) 0L else recomputed
                } else {
                    cur.safeCapMb
                }
                cur.copy(
                    safeRamPercentOverride = newPct,
                    safeCapMb = boundedCap,
                    recentLmkKill = true,
                    lmkBackoffStepCount = newSteps,
                    workerVmRssMb = 0L,
                    workerVmSwapMb = 0L,
                    loadBalancerReason = "LMK backoff ($source): stepped safe cap to $newPct%"
                )
            }
            if (context != null) {
                runCatching {
                    context.getSharedPreferences("silica_worker_prefs", MODE_PRIVATE).edit()
                        .putLong("oom_latch_until_ms", untilMs)
                        .putInt("lmk_safe_ram_pct", newPct)
                        .putInt("lmk_backoff_steps", newSteps)
                        .putBoolean("recent_lmk_kill", true)
                        .apply()
                }
            }
        }

        fun clearLmkBackoff(context: Context?) {
            clearOomKillLatch()
            _telemetry.update { cur ->
                if (!cur.recentLmkKill && cur.lmkBackoffStepCount == 0) cur
                else cur.copy(recentLmkKill = false, lmkBackoffStepCount = 0)
            }
            if (context != null) {
                runCatching {
                    context.getSharedPreferences("silica_worker_prefs", MODE_PRIVATE).edit()
                        .remove("oom_latch_until_ms")
                        .remove("lmk_safe_ram_pct")
                        .remove("lmk_backoff_steps")
                        .putBoolean("recent_lmk_kill", false)
                        .apply()
                }
            }
        }

        /** Whether the exit-137 latch is currently active (within 30s cooldown). */
        fun isOomKillLatched(): Boolean {
            if (!oomKillLatch) return false
            val elapsed = System.currentTimeMillis() - oomKillLatchMs
            if (elapsed > 30_000L) {
                oomKillLatch = false
                return false
            }
            return true
        }

        /** Clear the exit-137 latch manually. */
        fun clearOomKillLatch() {
            oomKillLatch = false
            oomKillLatchMs = 0L
        }

        @OptIn(ExperimentalUnsignedTypes::class)
        fun computeClusterAuthToken(
            secret: String,
            challenge: ByteArray = HANDSHAKE_CHALLENGE
        ): ByteArray = RpcHandshakeProtocol.computeClusterAuthToken(secret, challenge)

        fun decodeV10Request(secret: String, frame: ByteArray): ByteArray? =
            RpcHandshakeProtocol.decodeV10Request(secret, frame)

        fun buildV10Reply(secret: String, nonce: ByteArray, cap: Int, cores: Int, flags: Int, status: Int): ByteArray =
            RpcHandshakeProtocol.buildV10Reply(secret, nonce, cap, cores, flags, status)

        fun decodeV11Request(secret: String, frame: ByteArray): ByteArray? =
            RpcHandshakeProtocol.decodeV11Request(secret, frame)

        fun buildV11Reply(secret: String, nonce: ByteArray, cap: Int, cores: Int, flags: Int, status: Int): ByteArray =
            RpcHandshakeProtocol.buildV11Reply(secret, nonce, cap, cores, flags, status)

        fun verifyClusterAuthToken(secret: String, received: ByteArray): Boolean =
            RpcHandshakeProtocol.verifyClusterAuthToken(secret, received)

        internal fun isWorkerControlAuthorized(
            isLoopbackPeer: Boolean,
            authorizationHeader: String?,
            expectedToken: String?
        ): Boolean = WorkerControlHttpServer.isWorkerControlAuthorized(
            isLoopbackPeer = isLoopbackPeer,
            authorizationHeader = authorizationHeader,
            expectedToken = expectedToken
        )

        internal fun isDefaultOrBlankSecret(secret: String?): Boolean =
            RpcHandshakeProtocol.isDefaultOrBlankSecret(secret)

        fun setDeveloperMode(enabled: Boolean) {
            _telemetry.update { it.copy(developerModeEnabled = enabled) }
            appendLog(if (enabled) "Developer Mode enabled" else "Switched back to Simple Mode")
        }

        fun applyEngineOverrides(threads: Int, safeRamPercent: Int, restartWorkerIfRunning: Boolean = true) {
            val requestedPct = DynamicLoadBalancer.clampSafeRamPercent(safeRamPercent)
            _telemetry.update { state ->
                // Manual/automatic configuration must never erase an LMK step-down or
                // widen its ceiling. The backoff remains latched until explicit recovery.
                val pct = if (state.recentLmkKill &&
                    state.safeRamPercentOverride in DynamicLoadBalancer.SAFE_RAM_PERCENT_MIN..DynamicLoadBalancer.SAFE_RAM_PERCENT_MAX
                ) {
                    minOf(requestedPct, state.safeRamPercentOverride)
                } else {
                    requestedPct
                }
                val boundedThreads = if (threads > 0) {
                    threads.coerceIn(1, max(1, state.totalCoreCount))
                } else {
                    state.calibration.recommendedThreads.coerceIn(1, max(1, state.totalCoreCount))
                }
                val total = if (state.totalRamMb > 0L) state.totalRamMb else 4096L
                val avail = if (state.availableRamMb > 0L) state.availableRamMb else total
                val boundedRam = DynamicLoadBalancer.androidSpawnSafeCapMb(total, avail, Long.MAX_VALUE, pct)
                val layers = (boundedRam / 110L).toInt().coerceIn(2, 28)
                state.copy(
                    threadOverride = if (threads > 0) boundedThreads else 0,
                    safeRamPercentOverride = pct,
                    bigCoreCount = boundedThreads,
                    safeCapMb = boundedRam,
                    activeLayersAssigned = if (state.workerState == WorkerRunState.RUNNING_USB || state.workerState == WorkerRunState.RUNNING_WIFI) layers else state.activeLayersAssigned
                )
            }

            activeService?.let { service ->
                val curState = _telemetry.value.workerState
                if (restartWorkerIfRunning && (curState == WorkerRunState.RUNNING_USB || curState == WorkerRunState.RUNNING_WIFI)) {
                    val usbOnly = _telemetry.value.usbLoopbackOnly
                    val secret = _telemetry.value.clusterSecret
                    appendLog("Applying updated thread budget (${_telemetry.value.bigCoreCount} cores) — reloading RPC server process")
                    service.launchNativeOrEmbeddedRpcServer(usbOnly, secret)
                    val master = service.lastPairedMasterHostPort ?: "127.0.0.1:3000"
                    service.notifyMasterViaUdpOrHttp(master, usbOnly)
                }
            }
        }

        fun syncAssignedLayersFromMaster(
            layers: Int,
            layerStart: Int,
            layerEnd: Int,
            allocatedMb: Long
        ) {
            _telemetry.update { state ->
                val clampedLayers = layers.coerceAtLeast(0)
                if (clampedLayers > 0 && state.shouldShedLayers) {
                    val syntheticDecision = ThermalScalingDecision(
                        tier = state.thermalScalingTier,
                        targetThreads = if (state.thermalThrottleThreads > 0) state.thermalThrottleThreads else state.bigCoreCount,
                        contextWindowTokens = state.targetContextTokens,
                        loadAllocationScale = state.loadAllocationScale,
                        safeRamCapPercent = DynamicLoadBalancer.effectiveSafeRamPercent(state.safeRamPercentOverride),
                        threadNicePriority = state.threadNicePriority,
                        shouldShedLayers = true,
                        allowGpuOffload = false,
                        reason = state.loadBalancerReason
                    )
                    val shedPlan = ThermalScalingPolicy.computeAutomaticLayerShedding(
                        currentLayers = clampedLayers,
                        layerStart = layerStart,
                        layerEnd = layerEnd,
                        assignedRamMb = allocatedMb,
                        decision = syntheticDecision
                    )
                    state.copy(
                        activeLayersAssigned = shedPlan.activeLayersAssigned,
                        assignedLayerStart = shedPlan.assignedLayerStart,
                        assignedLayerEnd = shedPlan.assignedLayerEnd,
                        assignedRamMb = shedPlan.assignedRamMb,
                        layersShedCount = shedPlan.layersShedCount
                    )
                } else {
                    state.copy(
                        activeLayersAssigned = clampedLayers,
                        assignedLayerStart = if (clampedLayers > 0 && layerStart >= 0) layerStart else -1,
                        assignedLayerEnd = if (clampedLayers > 0 && layerEnd >= layerStart) layerEnd else -1,
                        assignedRamMb = if (clampedLayers > 0) allocatedMb.coerceAtLeast(0L) else 0L,
                        layersShedCount = if (clampedLayers == 0 && state.shouldShedLayers) state.layersShedCount else 0
                    )
                }
            }
        }

        fun syncWorkerVerificationTelemetry(ls: WorkerLoadStateSnapshot) {
            val resolvedVerificationStatus = ls.verificationStatus ?: when {
                ls.phase == "ready" && ls.residentLayersVerified -> "verified"
                ls.phase == "failed" -> "failed"
                else -> "unverified"
            }
            _telemetry.update { state ->
                val clearLayers = ls.phase == "idle" || ls.phase == "failed"
                state.copy(
                    workerLoadPhase = ls.phase,
                    workerVerificationStatus = resolvedVerificationStatus,
                    workerVerifiedLatencyMs = ls.computeLatencyMs,
                    activeLayersAssigned = if (clearLayers) 0 else state.activeLayersAssigned,
                    assignedLayerStart = if (clearLayers) -1 else state.assignedLayerStart,
                    assignedLayerEnd = if (clearLayers) -1 else state.assignedLayerEnd,
                    assignedRamMb = if (clearLayers) 0L else state.assignedRamMb
                )
            }
        }

        fun currentPairedApiToken(): String? = activeService?.pairedApiToken

        /** Reads the paired token from disk so master calls work before [RpcService] starts. */
        fun loadPairedApiToken(context: Context): String {
            val raw = context.getSharedPreferences("silica_worker_prefs", MODE_PRIVATE)
                .getString("paired_api_token", null)
                ?: return ""
            return runCatching { pairedTokenProtector.unprotect(raw) }
                .getOrDefault("")
                .trim()
        }

        fun savePairedApiToken(context: Context, apiToken: String) {
            val token = apiToken.trim()
            val stored = if (token.isEmpty()) "" else {
                runCatching { pairedTokenProtector.protect(token) }.getOrNull() ?: run {
                    appendLog("Failed to encrypt paired API token; keeping previous token")
                    return
                }
            }
            context.getSharedPreferences("silica_worker_prefs", MODE_PRIVATE).edit()
                .putString("paired_api_token", stored)
                .apply()
            activeService?.pairedApiToken = token.ifBlank { null }
            appendLog(if (token.isNotEmpty()) "Paired master API token updated" else "Paired master API token cleared")
        }

        private val pairedTokenProtector = AndroidKeystoreSecretProtector()

        fun setRamBoostEnabled(context: Context, enabled: Boolean) {
            context.getSharedPreferences("silica_worker_prefs", MODE_PRIVATE).edit()
                .putBoolean("ram_boost_enabled", enabled)
                .apply()
            val mem = HardwareProbe.readProcMemInfo()
            _telemetry.update {
                it.copy(
                    ramBoostEnabled = enabled,
                    swapTotalMb = mem.swapTotalMb,
                    swapFreeMb = mem.swapFreeMb,
                    ramBoostTier = mem.ramBoostTier,
                    ramBoostBonusMb = 0L
                )
            }
            appendLog(
                if (enabled) "OEM RAM Boost (${mem.ramBoostTier}) telemetry tracked — physical MemAvailable governs safe cap (<=50%)"
                else "OEM RAM Boost telemetry muted — physical MemAvailable governs safe cap (<=50%)"
            )
            activeService?.let { svc ->
                svc.lastPairedMasterHostPort?.let { master ->
                    svc.notifyMasterViaUdpOrHttp(master, _telemetry.value.usbLoopbackOnly)
                }
            }
        }

        fun setDualGpuCpuEnabled(context: Context, enabled: Boolean) {
            context.getSharedPreferences("silica_worker_prefs", MODE_PRIVATE).edit()
                .putBoolean("dual_gpu_cpu_enabled", enabled)
                .apply()
            _telemetry.update { it.copy(dualGpuCpuEnabled = enabled) }
            appendLog(
                if (enabled) "Dual Worker GPU + CPU sharing enabled"
                else "Dual Worker GPU + CPU sharing disabled — single primary backend only"
            )
        }

        fun logEngineEvent(message: String) {
            appendLog(message)
        }

        fun clearEventLogs() {
            _telemetry.update { it.copy(eventLogs = emptyList()) }
        }

        private val calibrationLock = Any()

        /**
         * Runs the fast on-device auto-calibration benchmark and locks safe RAM cap &
         * optimal performance thread count automatically for the user.
         *
         * This explicit entry point forces a fresh calibration. Worker startup should use
         * [ensureAutoCalibration] so concurrent callers share one completed result.
         */
        fun runAutoCalibration(context: Context): CalibrationProfile = synchronized(calibrationLock) {
            runAutoCalibrationLocked(context, preProbedVk = null)
        }

        internal fun ensureAutoCalibration(
            context: Context,
            preProbedVk: HardwareProbe.VulkanProbeResult? = null
        ): CalibrationProfile {
            _telemetry.value.calibration.takeIf { it.isCalibrated }?.let { return it }
            return synchronized(calibrationLock) {
                // A caller that waited for the lock must reuse the first caller's result.
                _telemetry.value.calibration.takeIf { it.isCalibrated }
                    ?: runAutoCalibrationLocked(context, preProbedVk)
            }
        }

        private fun runAutoCalibrationLocked(
            context: Context,
            preProbedVk: HardwareProbe.VulkanProbeResult?
        ): CalibrationProfile {
            // Calibration measures capacity; it is not an LMK recovery operation.
            _telemetry.update {
                it.copy(calibration = it.calibration.copy(isCalibrating = true))
            }
            try {
                val vk = preProbedVk ?: initializeStartupBackend(
                    context = context,
                    forceRefresh = false
                ).vulkan
                val profile = NodeAutoCalibrator.runCalibration(
                    context = context,
                    preProbedVk = vk
                )
                _telemetry.update { state ->
                    val override = state.threadOverride
                    val cores = if (override > 0) {
                        override.coerceIn(1, max(1, state.totalCoreCount))
                    } else {
                        profile.recommendedThreads
                    }
                    val freshMem = HardwareProbe.readProcMemInfo()
                    val total = if (state.totalRamMb > 0L) state.totalRamMb else freshMem.totalMb
                    val avail = if (freshMem.availableMb > 0L) freshMem.availableMb else state.availableRamMb
                    val effectivePct = DynamicLoadBalancer.effectiveSafeRamPercent(state.safeRamPercentOverride)
                    val boundedRam = DynamicLoadBalancer.androidSpawnSafeCapMb(total, avail, profile.recommendedSafeRamMb, effectivePct)
                    val ramCap = if (boundedRam > 0L) boundedRam else profile.recommendedSafeRamMb
                    state.copy(
                        calibration = profile,
                        safeCapMb = ramCap,
                        bigCoreCount = cores
                    )
                }
                appendLog(
                    "Auto-Calibrated: ${profile.tierLabel} (Score ${profile.performanceScore}/100, " +
                        "SafeRAM=${profile.recommendedSafeRamMb}MB, Threads=${profile.recommendedThreads}, ${profile.benchmarkDurationMs}ms)"
                )
                return profile
            } catch (t: Throwable) {
                _telemetry.update {
                    it.copy(calibration = it.calibration.copy(isCalibrating = false))
                }
                throw t
            }
        }

        /**
         * Runs the live zero-jargon troubleshooting diagnostics suite (network, PC reachability,
         * sharing status, memory, thermal/battery, and calibration) and publishes a fixable report.
         */
        fun runAutoDiagnostics(context: Context): DiagnosticReport {
            _telemetry.update { it.copy(isDiagnosing = true) }
            refreshStaticHardwareSnapshot(context)
            val report = NodeAutoDiagnoser.runDiagnostics(context, _telemetry.value)
            _telemetry.update {
                it.copy(
                    isDiagnosing = false,
                    diagnosticReport = report
                )
            }
            appendLog("Auto-Diagnosis: ${report.headline} (${report.checks.size} checks)")
            return report
        }

        // Type aliases so RpcService.Companion stays source-compatible while delegating to rpc/
        internal typealias TieredInterfaceCandidate = WorkerNetworkSelector.TieredInterfaceCandidate
        typealias QrPairingDetails = MasterRegistrationLoop.QrPairingDetails
        typealias ClaimedPairingResult = MasterRegistrationLoop.ClaimedPairingResult

        internal fun resolveTieredAddressFromInterfaces(
            candidates: List<TieredInterfaceCandidate>,
            usbOnly: Boolean
        ): Pair<String, String>? = WorkerNetworkSelector.resolveTieredAddressFromInterfaces(candidates, usbOnly)

        internal fun resolveTieredInterfaceAddress(
            usbOnly: Boolean,
            targetHost: String = "192.168.1.1"
        ): Pair<String, String> = WorkerNetworkSelector.resolveTieredInterfaceAddress(usbOnly, targetHost)

        /** Detects the Android device's active Wi-Fi LAN IPv4 address via zero-packet UDP route lookup. */
        fun detectLocalLanIpv4(targetHost: String = "192.168.1.1"): String =
            WorkerNetworkSelector.detectLocalLanIpv4(targetHost)

        fun parseQrPairingDetails(raw: String): QrPairingDetails? =
            MasterRegistrationLoop.parseQrPairingDetails(raw)

        fun redeemSingleUsePairingCode(masterAddr: String, code: String): ClaimedPairingResult =
            MasterRegistrationLoop.redeemSingleUsePairingCode(masterAddr, code)

        fun parseQrPairingPayload(raw: String): Triple<String, String, Boolean>? =
            MasterRegistrationLoop.parseQrPairingPayload(raw)

        fun parseQrApiToken(raw: String): String? =
            MasterRegistrationLoop.parseQrApiToken(raw)

        /**
         * Explicit RpcService startup probe & backend selector:
         * - Probes `VK_KHR_16bit_storage`, `storageBuffer16BitAccess`, `maxPushConstantsSize`,
         *   dEQP conformance, and persistent driver stability verdicts via `RpcInitializer`.
         * - When `VK_KHR_16bit_storage` is unavailable or drivers are unreliable, immediately
         *   locks `vulkanFallbackActive = true` and forces the NEON-optimized CPU backend.
         */
        fun initializeStartupBackend(
            context: Context,
            nativeBinary: File? = null,
            libDir: String? = null,
            forceRefresh: Boolean = false
        ): RpcStartupProbeSnapshot {
            val mem = HardwareProbe.readProcMemInfo()
            val nativeDir = context.applicationInfo.nativeLibraryDir ?: ""
            val candidateExecs = listOf(
                File(nativeDir, "librpc_server_exec.so"),
                File(context.filesDir, "librpc_server_exec.so")
            )
            val execFile = nativeBinary
                ?: candidateExecs.firstOrNull { it.exists() && (it.canExecute() || it.name.endsWith(".so")) }
            val probeFile = execFile ?: File(nativeDir, "librpc_server_exec.so")
            val resolvedLibDir = libDir ?: "${probeFile.parentFile?.absolutePath ?: nativeDir}:$nativeDir"

            val priorState = _telemetry.value
            val provisionalLegacy = HardwareProbe.detectLegacyHardwareProfile(
                context = context,
                memInfo = mem,
                vkInfo = priorState.let {
                    HardwareProbe.VulkanProbeResult(
                        supported = it.vulkanProbePassed,
                        reason = it.vulkanDeviceName,
                        has16BitStorage = it.hasVulkan16BitStorage
                    )
                }
            )
            val startupProbe = RpcInitializer.prepareStartupInitialization(
                context = context,
                activeBin = execFile,
                nativeDir = nativeDir,
                legacyHardwareMode = provisionalLegacy.legacyHardwareMode,
                vulkanFallbackActive = priorState.vulkanFallbackActive,
                forceRefresh = forceRefresh
            )
            val cpu = startupProbe.cpu
            val vk = startupProbe.vulkan
            val legacy = HardwareProbe.detectLegacyHardwareProfile(context, mem, vk)
            val battery = HardwareProbe.readBatteryAndThermal(context)

            _telemetry.update { current ->
                val lbDecision = DynamicLoadBalancer.evaluate(
                    LoadBalanceInput(
                        internalHeatC = battery.internalHeatCelsius,
                        batteryTempC = battery.tempCelsius,
                        tempSlopeCPerMin = current.tempSlopeCPerMin,
                        thermalHeadroom = battery.thermalHeadroom,
                        thermalStatusLabel = battery.thermalStatusLabel,
                        availableRamMb = mem.availableMb,
                        totalRamMb = mem.totalMb,
                        lastTrimLevel = current.lastTrimLevel,
                        isLowMemory = current.isLowMemory,
                        batteryPercent = battery.levelPercent,
                        isPluggedIn = battery.isPlugged,
                        totalCores = cpu.totalCoreCount,
                        bigCores = cpu.bigCoreCount,
                        legacyHardwareMode = legacy.legacyHardwareMode,
                        threadOverride = current.threadOverride,
                        safeRamPercentOverride = current.safeRamPercentOverride,
                        masterAdaptiveLoadFactor = current.masterAdaptiveLoadFactor,
                        masterRecommendedContextTokens = current.masterRecommendedContextTokens,
                        masterThreadCap = current.masterThreadCap,
                        previousTier = current.thermalScalingTier
                    )
                )
                val effectiveFallback = current.vulkanFallbackActive ||
                    startupProbe.effectiveFallback ||
                    legacy.legacyHardwareMode ||
                    !vk.supported ||
                    !vk.hasVulkanCompute ||
                    !vk.has16BitStorage ||
                    !vk.driverStable
                val vkReady = startupProbe.vulkanReady &&
                    !effectiveFallback &&
                    lbDecision.allowGpuOffload
                val backend = VulkanComputeProber.selectOptimalComputeBackend(
                    vk = vk,
                    cpu = cpu,
                    legacyHardwareMode = legacy.legacyHardwareMode,
                    vulkanFallbackActive = effectiveFallback || !lbDecision.allowGpuOffload
                )
                val override = current.threadOverride
                val cores = if (override > 0) {
                    override.coerceIn(1, max(1, cpu.totalCoreCount))
                } else if (legacy.legacyHardwareMode) {
                    min(cpu.bigCoreCount, 2)
                } else {
                    cpu.bigCoreCount
                }
                current.copy(
                    totalRamMb = mem.totalMb,
                    availableRamMb = mem.availableMb,
                    safeCapMb = lbDecision.safeRamCapMb,
                    swapTotalMb = mem.swapTotalMb,
                    swapFreeMb = mem.swapFreeMb,
                    ramBoostTier = mem.ramBoostTier,
                    ramBoostBonusMb = if (current.ramBoostEnabled) mem.ramBoostBonusMb else 0L,
                    bigCoreCount = cores,
                    totalCoreCount = cpu.totalCoreCount,
                    cpuFeatures = cpu.featuresSummary,
                    hasDotProd = cpu.hasDotProd,
                    hasI8mm = cpu.hasI8mm,
                    vulkanFallbackActive = effectiveFallback,
                    vulkanProbePassed = vkReady,
                    hasVulkan16BitStorage = vk.has16BitStorage && vk.driverStable && !legacy.legacyHardwareMode && !effectiveFallback,
                    vulkanApiVersion = vk.vulkanApiVersion,
                    vulkanDeviceName = vk.reason,
                    activeBackend = backend,
                    batteryPercent = battery.levelPercent,
                    isPluggedIn = battery.isPlugged,
                    temperatureCelsius = battery.tempCelsius,
                    internalHeatCelsius = battery.internalHeatCelsius,
                    thermalSensorSource = battery.sensorSource,
                    thermalHeadroom = battery.thermalHeadroom,
                    thermalStatusLabel = battery.thermalStatusLabel,
                    thermalScalingTier = lbDecision.tier,
                    targetContextTokens = lbDecision.contextWindowTokens,
                    loadAllocationScale = lbDecision.loadAllocationScale,
                    threadNicePriority = lbDecision.threadNicePriority,
                    shouldShedLayers = lbDecision.shouldShedLayers,
                    thermalThrottleThreads = lbDecision.targetThreads,
                    thermalPressureScore = lbDecision.thermalPressureScore,
                    ramPressureScore = lbDecision.ramPressureScore,
                    loadBalancerReason = lbDecision.reason,
                    nativeBinaryPath = probeFile.absolutePath,
                    nativeBinaryPresent = probeFile.exists() && probeFile.canExecute(),
                    legacyHardwareMode = legacy.legacyHardwareMode,
                    legacyGraphicsMode = legacy.legacyGraphicsMode,
                    graphicsTierLabel = legacy.graphicsTierLabel
                )
            }
            return startupProbe
        }

        fun refreshStaticHardwareSnapshot(
            context: Context,
            nativeBinary: File? = null,
            libDir: String? = null
        ) {
            initializeStartupBackend(
                context = context,
                nativeBinary = nativeBinary,
                libDir = libDir,
                forceRefresh = false
            )
        }

        private const val EVENT_LOG_MAX_ENTRIES = 200
        private val logTimestampFormat = object : ThreadLocal<java.text.SimpleDateFormat>() {
            override fun initialValue() = java.text.SimpleDateFormat("HH:mm:ss", java.util.Locale.US)
        }

        private fun appendLog(message: String) {
            android.util.Log.i("SilicaRpcService", message)
            val timestamp = logTimestampFormat.get()!!.format(java.util.Date())
            _telemetry.update { state ->
                val updated = (listOf("[$timestamp] $message") + state.eventLogs)
                    .take(EVENT_LOG_MAX_ENTRIES)
                state.copy(eventLogs = updated)
            }
        }
    }

    inner class LocalBinder : Binder() {
        fun getService(): RpcService = this@RpcService
    }

    private val binder = LocalBinder()
    private val serviceScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    @Volatile private var monitorJob: Job? = null
    @Volatile private var pipelineInitJob: Job? = null
    @Volatile private var rpcServerJob: Job? = null
    @Volatile private var controlServerJob: Job? = null
    @Volatile private var heartbeatJob: Job? = null
    @Volatile private var cacheMaintenanceJob: Job? = null
    @Volatile private var cachedTensorStats: TensorCacheStats? = null
    @Volatile private var forceEmbeddedRpc: Boolean = false
    @Volatile private var rpcPortOverride: Int = 0
    @Volatile private var headlessProvisioning: Boolean = false
    private val discoveryPolicy = DiscoveryPolicy()
    private val masterDiscovery: MasterDiscovery by lazy {
        AndroidMasterDiscovery(applicationContext)
    }
    private val masterCoordinator: MasterConnectionCoordinator
        get() = MasterConnectionCoordinator.get(applicationContext)

    /**
     * Transactional worker-reconnect engine (Phase 3). Lazily built and driven
     * when [BuildConfig.SILICA_SUPERVISOR_RECONNECT] is on (the shipped default since
     * hardware validation); the automatic crash-recovery watchdog inside the native
     * spawn loop remains the fallback if the flag is rolled off with
     * -PsilicaSupervisorReconnect=false. `this` implements [WorkerRuntimeOps] by
     * delegating to the existing runtime primitives.
     */
    @Volatile
    private var supervisorInstance: WorkerRuntimeSupervisor? = null
    private val workerSupervisor: WorkerRuntimeSupervisor
        get() = supervisorInstance ?: synchronized(this) {
            supervisorInstance ?: WorkerRuntimeSupervisor(
                ops = this,
                onStateChange = { state ->
                    val detail = state.detail?.takeIf { it.isNotBlank() }?.let { " ($it)" }.orEmpty()
                    appendLog("[supervisor] ${state.phase} attempt=${state.attempt}$detail")
                }
            ).also { supervisorInstance = it }
        }
    @Volatile private var ggmlRpcOpcodeReady: Boolean = false
    @Volatile private var ggmlRpcPort: Int = 0
    @Volatile private var secondaryCpuProcess: Process? = null
    @Volatile private var secondaryCpuGgmlPort: Int = 0
    @Volatile private var secondaryCpuSafeCapMb: Long = 0L

    private fun effectiveRpcPort(): Int =
        if (rpcPortOverride in 1..65535) rpcPortOverride else DEFAULT_RPC_PORT

    private fun effectiveControlPort(): Int =
        (effectiveRpcPort() + 2000).coerceAtMost(65535)
    @Volatile private var nativeProcess: Process? = null
    @Volatile private var nativeProcessPid: Int = 0
    @Volatile private var workerServingSinceMs: Long = 0L
    @Volatile private var serverSocket: ServerSocket? = null
    @Volatile private var controlServerSocket: ServerSocket? = null
    @Volatile private var lastPairedMasterHostPort: String? = null
    private var peakPausedTempCelsius: Float = 0f
    private var cooldownStartedEpochMs: Long = 0L
    @Volatile private var lastRpcReloadEpochMs: Long = 0L
    @Volatile private var measuredMemBwGbps: Double = 0.0
    @Volatile private var measuredDiskReadSeqMbps: Double? = null
    @Volatile private var measuredDiskReadRndMbps: Double? = null
    @Volatile private var diskReadProbeAttempted: Boolean = false
    @Volatile private var lastAppliedAssignmentEpoch: Long = 0L
    @Volatile private var lastResidency: LayerResidency? = null
    private val registerInFlight = AtomicBoolean(false)

    private fun hasResidentWorkerShard(): Boolean {
        val ls = WorkerLoadController.snapshot()
        if (ls.assignedLayers > 0 && ls.phase != "idle" && ls.phase != "failed") {
            return true
        }
        val alive = runCatching { nativeProcess?.isAlive == true }.getOrDefault(false)
        return alive && _telemetry.value.workerVmRssMb >= 64L
    }
    @Volatile private var lastSampledTempC: Float = Float.NaN
    @Volatile private var lastSampledTempEpochMs: Long = 0L
    @Volatile private var workerWakeLock: PowerManager.WakeLock? = null
    @Volatile private var workerWifiLock: WifiManager.WifiLock? = null
    private var transportNetworkCallback: ConnectivityManager.NetworkCallback? = null

    private fun acquireWorkerLocks(usbOnly: Boolean) {
        if (workerWakeLock == null) {
            runCatching {
                val pm = applicationContext.getSystemService(Context.POWER_SERVICE) as? PowerManager
                workerWakeLock = pm?.newWakeLock(
                    PowerManager.PARTIAL_WAKE_LOCK,
                    "SilicaCluster::WorkerComputeWakeLock"
                )?.apply {
                    setReferenceCounted(false)
                    acquire(6 * 60 * 60 * 1000L)
                }
            }
        }
        if (!usbOnly && workerWifiLock == null) {
            runCatching {
                val wm = applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
                @Suppress("DEPRECATION")
                val mode = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                    WifiManager.WIFI_MODE_FULL_LOW_LATENCY
                } else {
                    WifiManager.WIFI_MODE_FULL_HIGH_PERF
                }
                workerWifiLock = wm?.createWifiLock(mode, "SilicaCluster::WorkerWifiLock")?.apply {
                    setReferenceCounted(false)
                    acquire()
                }
            }
        }
    }

    private fun releaseWorkerLocks() {
        runCatching {
            if (workerWakeLock?.isHeld == true) workerWakeLock?.release()
        }
        workerWakeLock = null
        runCatching {
            if (workerWifiLock?.isHeld == true) workerWifiLock?.release()
        }
        workerWifiLock = null
    }

    private fun workerIdentity(): Pair<String, String> {
        val prefs = applicationContext.getSharedPreferences("silica_worker_identity", Context.MODE_PRIVATE)
        val storedId = prefs.getString("node_id", null)
        if (!storedId.isNullOrBlank()) {
            return storedId to (prefs.getString("identity_source", "persisted") ?: "persisted")
        }
        val serial = runCatching { Build.getSerial() }.getOrNull()
            ?.takeIf { it.isNotBlank() && !it.equals("unknown", ignoreCase = true) }
        val androidId = runCatching {
            Settings.Secure.getString(contentResolver, Settings.Secure.ANDROID_ID)
        }.getOrNull()?.takeIf { it.isNotBlank() }
        val (raw, source) = when {
            serial != null -> serial to "build_serial"
            androidId != null -> androidId to "android_id"
            else -> java.util.UUID.randomUUID().toString() to "persisted_uuid"
        }
        val digest = runCatching {
            MessageDigest.getInstance("SHA-256").digest(raw.toByteArray(StandardCharsets.UTF_8))
        }.getOrElse { raw.toByteArray(StandardCharsets.UTF_8) }
        val suffix = digest.joinToString("") { "%02x".format(it) }.take(16)
        val shortModel = "${Build.MANUFACTURER}-${Build.MODEL}"
            .lowercase()
            .replace(Regex("[^a-z0-9]+"), "-")
            .trim('-')
            .take(20)
        val id = listOf("android", shortModel, suffix).filter { it.isNotBlank() }.joinToString("-")
        prefs.edit()
            .putString("node_id", id)
            .putString("identity_source", source)
            .apply()
        appendLog("Worker identity resolved via $source: $id")
        return id to source
    }

    private fun shortIdentityTag(): String = workerIdentity().first.substringAfterLast('-').take(6)

    private fun buildDeviceWorkerId(): String = workerIdentity().first

    @Volatile
    private var pairedApiToken: String? = null

    @Volatile
    private var hasExplicitSessionApiToken: Boolean = false

    private fun savePairingPrefs(masterHostPort: String?, apiToken: String?, usbOnly: Boolean) {
        val prefs = getSharedPreferences("silica_worker_prefs", MODE_PRIVATE)
        val trimmedToken = apiToken?.trim().orEmpty()
        val edit = prefs.edit()
            .putString("paired_master", masterHostPort ?: "")
            .putBoolean("usb_loopback_only", usbOnly)
        if (trimmedToken.isEmpty()) {
            edit.putString("paired_api_token", "")
        } else {
            val encrypted = runCatching { pairedTokenProtector.protect(trimmedToken) }.getOrNull()
            if (encrypted != null) {
                edit.putString("paired_api_token", encrypted)
            } else {
                appendLog("Failed to encrypt paired API token in savePairingPrefs; keeping previous stored token")
            }
        }
        edit.apply()
    }

    private fun loadPairingPrefs() {
        val prefs = getSharedPreferences("silica_worker_prefs", MODE_PRIVATE)
        val savedMaster = prefs.getString("paired_master", null)?.takeIf { it.isNotBlank() }
        val savedRawToken = prefs.getString("paired_api_token", null)?.takeIf { it.isNotBlank() }
        val savedToken = savedRawToken?.let { raw ->
            runCatching { pairedTokenProtector.unprotect(raw) }.getOrDefault("").trim().takeIf { it.isNotEmpty() }
        }
        if (savedMaster != null && lastPairedMasterHostPort == null) {
            lastPairedMasterHostPort = savedMaster
        }
        if (savedToken != null && pairedApiToken == null) {
            pairedApiToken = savedToken
        }
        val ramBoostEnabled = prefs.getBoolean("ram_boost_enabled", true)
        val dualGpuCpuEnabled = prefs.getBoolean("dual_gpu_cpu_enabled", true)
        val latchUntilMs = prefs.getLong("oom_latch_until_ms", 0L)
        if (latchUntilMs > System.currentTimeMillis()) {
            oomKillLatch = true
            oomKillLatchMs = latchUntilMs - 30_000L
        }
        val persistedLmkPct = prefs.getInt("lmk_safe_ram_pct", 0)
        val persistedLmkSteps = prefs.getInt("lmk_backoff_steps", 0)
        val persistedRecentLmk = prefs.getBoolean("recent_lmk_kill", false)
        val mem = HardwareProbe.readProcMemInfo()
        _telemetry.update {
            it.copy(
                usbLoopbackOnly = if (prefs.contains("usb_loopback_only")) prefs.getBoolean("usb_loopback_only", true) else it.usbLoopbackOnly,
                pairedMasterAddress = savedMaster ?: it.pairedMasterAddress,
                ramBoostEnabled = ramBoostEnabled,
                dualGpuCpuEnabled = dualGpuCpuEnabled,
                swapTotalMb = mem.swapTotalMb,
                swapFreeMb = mem.swapFreeMb,
                ramBoostTier = mem.ramBoostTier,
                ramBoostBonusMb = if (ramBoostEnabled) mem.ramBoostBonusMb else 0L,
                safeRamPercentOverride = if (persistedLmkPct in DynamicLoadBalancer.SAFE_RAM_PERCENT_MIN..DynamicLoadBalancer.SAFE_RAM_PERCENT_MAX) persistedLmkPct else it.safeRamPercentOverride,
                recentLmkKill = persistedRecentLmk,
                lmkBackoffStepCount = persistedLmkSteps
            )
        }
    }

    private fun checkHistoricalLowMemoryExitReasons() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return
        runCatching {
            val am = getSystemService(Context.ACTIVITY_SERVICE) as? ActivityManager ?: return
            val reasons = am.getHistoricalProcessExitReasons(packageName, 0, 5)
            val prefs = getSharedPreferences("silica_worker_prefs", MODE_PRIVATE)
            val lastHandledTs = prefs.getLong("lmk_last_exit_ts", 0L)
            val latestLmk = reasons.firstOrNull {
                it.reason == ApplicationExitInfo.REASON_LOW_MEMORY && it.timestamp > lastHandledTs
            } ?: return
            prefs.edit().putLong("lmk_last_exit_ts", latestLmk.timestamp).apply()
            recordLmkBackoff(this, "ApplicationExitInfo.REASON_LOW_MEMORY")
            appendLog("[lmk-history] Detected previous REASON_LOW_MEMORY kill — stepped safe RAM cap down 5% to ${_telemetry.value.safeRamPercentOverride}%")
        }
    }

    override fun onCreate() {
        super.onCreate()
        activeService = this
        createNotificationChannel()
        loadPairingPrefs()
        checkHistoricalLowMemoryExitReasons()
        val cpuStartup = HardwareProbe.probeCpuAndCores()
        _telemetry.update {
            it.copy(
                workerId = buildDeviceWorkerId(),
                bigCoreCount = cpuStartup.bigCoreCount,
                totalCoreCount = cpuStartup.totalCoreCount,
                hasDotProd = cpuStartup.hasDotProd,
                hasI8mm = cpuStartup.hasI8mm,
                cpuFeatures = cpuStartup.featuresSummary
            )
        }
        val (activeBin, nativeDir) = resolveNativeRpcBinary(cpuStartup.hasDotProd)
        val startupLibDir = activeBin?.parentFile?.absolutePath ?: nativeDir
        val startupProbe = initializeStartupBackend(
            context = this,
            nativeBinary = activeBin,
            libDir = "$startupLibDir:$nativeDir",
            forceRefresh = true
        )
        appendLog(vulkanProbeLogLine(_telemetry.value, startupProbe.vulkan))
        registerTransportCallback()
        masterCoordinator.attachWorker(this)
    }

    private fun registerTransportCallback() {
        transportNetworkCallback = WorkerNetworkSelector.registerNetworkCallback(this) {
            refreshNetworkTransportAsync()
        }
    }

    private fun unregisterTransportCallback() {
        WorkerNetworkSelector.unregisterNetworkCallback(this, transportNetworkCallback)
        transportNetworkCallback = null
    }

    private fun refreshNetworkTransportAsync() {
        val master = lastPairedMasterHostPort ?: return
        val usbOnly = _telemetry.value.usbLoopbackOnly
        serviceScope.launch(Dispatchers.IO) {
            notifyMasterViaUdpOrHttp(master, usbOnly)
        }
    }

    override fun onBind(intent: Intent?): IBinder = binder

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.hasExtra(EXTRA_FORCE_EMBEDDED_RPC) == true) {
            forceEmbeddedRpc = intent.getBooleanExtra(EXTRA_FORCE_EMBEDDED_RPC, false)
        } else if (intent?.action == ACTION_START_WORKER || intent?.action == ACTION_AUTO_DETECT_MASTER) {
            forceEmbeddedRpc = false
        }
        if (intent?.hasExtra(EXTRA_RPC_PORT) == true) {
            rpcPortOverride = intent.getIntExtra(EXTRA_RPC_PORT, 0)
        }
        if (intent?.getBooleanExtra(EXTRA_HEADLESS, false) == true) {
            headlessProvisioning = true
        }
        intent?.getStringExtra(EXTRA_CLUSTER_SECRET)?.takeIf { it.isNotBlank() }?.let { secret ->
            _telemetry.update { it.copy(clusterSecret = secret) }
        }
        if (intent?.hasExtra(EXTRA_API_TOKEN) == true) {
            hasExplicitSessionApiToken = true
            pairedApiToken = intent.getStringExtra(EXTRA_API_TOKEN)?.takeIf { it.isNotBlank() }
        } else if (
            intent?.getBooleanExtra(EXTRA_HEADLESS, false) == true &&
            intent.getStringExtra(EXTRA_QR_URI).isNullOrBlank()
        ) {
            hasExplicitSessionApiToken = false
            pairedApiToken = null
        }
        when (intent?.action) {
            ACTION_CONNECT -> {
                startForegroundSafely()
                val target = intent.getStringExtra(EXTRA_CONNECT_TARGET)
                    ?.trim()
                    ?.takeIf { it.isNotEmpty() }
                val sharePhone = if (intent.hasExtra(EXTRA_SHARE_PHONE)) {
                    intent.getBooleanExtra(EXTRA_SHARE_PHONE, false)
                } else {
                    null
                }
                val userInitiated = intent.getBooleanExtra(EXTRA_USER_INITIATED, false)
                val allowLegacyLoopbackFallback =
                    discoveryPolicy.allowLegacyLoopbackFallback(headlessProvisioning)
                _telemetry.update { it.copy(isScanningMaster = true) }
                serviceScope.launch {
                    val state = masterCoordinator.connect(
                        ConnectRequest(
                            explicitTarget = target,
                            sharePhone = sharePhone,
                            userInitiated = userInitiated,
                            allowLegacyLoopbackFallback = allowLegacyLoopbackFallback,
                        )
                    )
                    applyCoordinatorState(state)
                    appendLog("Master connect result: ${describeConnectionState(state)}")
                    withContext(Dispatchers.Main.immediate) {
                        stopServiceIfWorkerNotSharing(state, startId)
                    }
                }
                return START_STICKY
            }
            ACTION_PAIR_QR -> {
                startForegroundSafely()
                val rawQr = intent.getStringExtra(EXTRA_QR_URI).orEmpty()
                val sharePhone = if (intent.hasExtra(EXTRA_SHARE_PHONE)) {
                    intent.getBooleanExtra(EXTRA_SHARE_PHONE, false)
                } else {
                    null
                }
                serviceScope.launch {
                    val state = masterCoordinator.pairQr(rawQr, sharePhone)
                    applyCoordinatorState(state)
                    appendLog("QR pair result: ${describeConnectionState(state)}")
                    withContext(Dispatchers.Main.immediate) {
                        stopServiceIfWorkerNotSharing(state, startId)
                    }
                }
                return START_STICKY
            }
            ACTION_SET_SHARE_PHONE -> {
                startForegroundSafely()
                val enabled = intent.getBooleanExtra(EXTRA_SHARE_PHONE, false)
                serviceScope.launch {
                    val state = if (enabled) {
                        if (masterCoordinator.state.value is MasterConnectionState.Connected) {
                            masterCoordinator.setShareEnabled(true)
                        } else {
                            _telemetry.update { it.copy(isScanningMaster = true) }
                            masterCoordinator.connect(
                                ConnectRequest(
                                    sharePhone = true,
                                    userInitiated = true,
                                    allowLegacyLoopbackFallback =
                                        discoveryPolicy.allowLegacyLoopbackFallback(headlessProvisioning),
                                )
                            )
                        }
                    } else {
                        val result = masterCoordinator.setShareEnabled(false)
                        // A worker started through the legacy path is not tracked by the
                        // coordinator, so stop it explicitly when sharing is turned off.
                        withContext(Dispatchers.Main.immediate) {
                            if (_telemetry.value.workerState != WorkerRunState.STOPPED) {
                                stopWorkerAndFreeRam("sharing disabled")
                            }
                        }
                        result
                    }
                    applyCoordinatorState(state)
                    appendLog(
                        "Share phone ${if (enabled) "enabled" else "disabled"}: " +
                            describeConnectionState(state)
                    )
                    withContext(Dispatchers.Main.immediate) {
                        stopServiceIfWorkerNotSharing(state, startId)
                    }
                }
                return START_STICKY
            }
            ACTION_RECONNECT_WORKER -> {
                // Phase 5 Home "Reconnect" CTA: the service may have been recreated by
                // startForegroundService, in which case onCreate has already re-attached
                // the coordinator and loadPairingPrefs has restored the paired master.
                startForegroundSafely()
                requestManualReconnect()
                return START_STICKY
            }
            ACTION_FORGET_MASTER -> {
                startForegroundSafely()
                serviceScope.launch {
                    val state = masterCoordinator.forget()
                    applyCoordinatorState(state)
                    appendLog("Master pairing forgotten (${state::class.simpleName})")
                    withContext(Dispatchers.Main.immediate) {
                        // Only tear down when this forget actually won; a superseded round
                        // returns the newer state and must keep the service alive.
                        if (state is MasterConnectionState.Idle) {
                            if (_telemetry.value.workerState != WorkerRunState.STOPPED) {
                                stopWorkerAndFreeRam("Master forgotten")
                            }
                            stopForeground(STOP_FOREGROUND_REMOVE)
                            stopSelf(startId)
                        }
                    }
                }
                return START_NOT_STICKY
            }
            ACTION_STOP_FREE_RAM -> {
                appendLog("1-Tap 'Stop & Free RAM' triggered — shedding layers & halting worker.")
                stopWorkerAndFreeRam("User requested Stop & Free RAM")
                stopForeground(STOP_FOREGROUND_REMOVE)
                stopSelf()
                return START_NOT_STICKY
            }
            ACTION_SIMULATE_TRIM -> {
                @Suppress("DEPRECATION")
                onTrimMemory(ComponentCallbacks2.TRIM_MEMORY_RUNNING_CRITICAL)
                return START_STICKY
            }
            ACTION_TOGGLE_BIND_MODE -> {
                val usbOnly = intent.getBooleanExtra(EXTRA_USB_ONLY, true)
                val secret = intent.getStringExtra(EXTRA_CLUSTER_SECRET)
                    ?: _telemetry.value.clusterSecret
                val wasRunning = _telemetry.value.workerState == WorkerRunState.RUNNING_USB ||
                    _telemetry.value.workerState == WorkerRunState.RUNNING_WIFI
                _telemetry.update {
                    it.copy(
                        usbLoopbackOnly = usbOnly,
                        bindAddress = "0.0.0.0:${effectiveRpcPort()}",
                        clusterSecret = secret
                    )
                }
                appendLog(
                    if (usbOnly) {
                        "Switched bind policy to USB ADB Loopback (:50055)"
                    } else {
                        "Switched bind policy to Wi-Fi Proxy with HMAC cluster_secret enforcement (:50055)"
                    }
                )
                serviceScope.launch { persistClusterSecret(secret) }
                savePairingPrefs(lastPairedMasterHostPort, pairedApiToken, usbOnly)
                val targetMaster = lastPairedMasterHostPort
                if (!usbOnly && (targetMaster == null || targetMaster.startsWith("127.0.0.1"))) {
                    startForegroundSafely()
                    autoDetectMasterNode(forceWifi = true)
                } else if (wasRunning) {
                    startWorkerControlServer(usbOnly)
                    launchNativeOrEmbeddedRpcServer(usbOnly, secret)
                    targetMaster?.let { master ->
                        startMasterHeartbeatLoop(master, usbOnly)
                    }
                } else if (!usbOnly) {
                    startForegroundSafely()
                    startWorkerPipeline(usbOnly = false, clusterSecret = secret)
                    if (targetMaster != null && !targetMaster.startsWith("127.0.0.1")) {
                        startMasterHeartbeatLoop(targetMaster, false)
                    }
                }
                return START_STICKY
            }
            ACTION_PAIR_QR_URI -> {
                val rawQr = intent.getStringExtra(EXTRA_QR_URI).orEmpty()
                val details = parseQrPairingDetails(rawQr)
                val parsed = parseQrPairingPayload(rawQr)
                if (parsed != null) {
                    val (initialMasterAddr, parsedSecret, initialIsUsb) = parsed
                    val initialSecret = parsedSecret.takeIf { it.isNotBlank() }
                        ?: _telemetry.value.clusterSecret
                    val pairingCode = details?.pairingCode
                    if (pairingCode != null) {
                        startForegroundSafely()
                        serviceScope.launch {
                            appendLog("Claiming single-use pairing code against $initialMasterAddr...")
                            val claim = withContext(Dispatchers.IO) {
                                redeemSingleUsePairingCode(initialMasterAddr, pairingCode)
                            }
                            if (!claim.ok) {
                                appendLog("Pairing claim rejected (${claim.httpStatus}): ${claim.error ?: "unknown error"}")
                                _telemetry.update {
                                    it.copy(
                                        pairedMasterAddress = "Pairing Rejected (${claim.httpStatus})",
                                        isScanningMaster = false
                                    )
                                }
                                return@launch
                            }
                            val resolvedMaster = claim.endpoint ?: initialMasterAddr
                            val resolvedUsb = resolvedMaster.startsWith("127.0.0.1") || resolvedMaster.startsWith("localhost")
                            val resolvedSecret = claim.clusterSecret
                                ?: details.secret?.takeIf { it.isNotBlank() }
                                ?: _telemetry.value.clusterSecret
                            persistClusterSecret(resolvedSecret)
                            pairedApiToken = claim.apiToken ?: parseQrApiToken(rawQr) ?: pairedApiToken
                            lastPairedMasterHostPort = resolvedMaster
                            savePairingPrefs(resolvedMaster, pairedApiToken, resolvedUsb)
                            _telemetry.update {
                                it.copy(
                                    pairedMasterAddress = resolvedMaster,
                                    clusterSecret = resolvedSecret,
                                    usbLoopbackOnly = resolvedUsb,
                                    bindAddress = "0.0.0.0:${effectiveRpcPort()}",
                                    pairingQrPayload = "clusterd://pair?master=$resolvedMaster&rpc=${effectiveRpcPort()}"
                                )
                            }
                            appendLog("Redeemed single-use QR pairing with Master $resolvedMaster (${if (resolvedUsb) "USB Loopback" else "Wi-Fi LAN"})")
                            startWorkerPipeline(usbOnly = resolvedUsb, clusterSecret = resolvedSecret)
                            delay(200L)
                            notifyMasterViaUdpOrHttp(resolvedMaster, resolvedUsb)
                            startMasterHeartbeatLoop(resolvedMaster, resolvedUsb)
                        }
                    } else {
                        pairedApiToken = parseQrApiToken(rawQr) ?: pairedApiToken
                        lastPairedMasterHostPort = initialMasterAddr
                        savePairingPrefs(initialMasterAddr, pairedApiToken, initialIsUsb)
                        _telemetry.update {
                            it.copy(
                                pairedMasterAddress = initialMasterAddr,
                                clusterSecret = initialSecret,
                                usbLoopbackOnly = initialIsUsb,
                                bindAddress = "0.0.0.0:${effectiveRpcPort()}",
                                pairingQrPayload = "clusterd://pair?master=$initialMasterAddr&rpc=${effectiveRpcPort()}"
                            )
                        }
                        appendLog("Paired via QR with Master $initialMasterAddr (${if (initialIsUsb) "USB Loopback" else "Wi-Fi LAN"})")
                        startForegroundSafely()
                        startWorkerPipeline(usbOnly = initialIsUsb, clusterSecret = initialSecret)
                        serviceScope.launch {
                            persistClusterSecret(initialSecret)
                            // Allow TCP listener to bind before notifying Master so Master's
                            // immediate handshake probe succeeds without ECONNREFUSED.
                            delay(200L)
                            lastPairedMasterHostPort = initialMasterAddr
                            notifyMasterViaUdpOrHttp(initialMasterAddr, initialIsUsb)
                            startMasterHeartbeatLoop(initialMasterAddr, initialIsUsb)
                        }
                    }
                } else {
                    appendLog("Invalid QR pairing code: $rawQr")
                }
                return START_STICKY
            }
            ACTION_AUTO_DETECT_MASTER -> {
                startForegroundSafely()
                val forceWifi = if (intent.hasExtra(EXTRA_USB_ONLY)) {
                    !intent.getBooleanExtra(EXTRA_USB_ONLY, true)
                } else {
                    false
                }
                autoDetectMasterNode(forceWifi = forceWifi)
                return START_STICKY
            }
            ACTION_START_WORKER -> {
                // Legacy explicit headless start (ACTION_START_WORKER): unchanged
                // behavior for RpcControlActivity/scripts. A null intent or unknown
                // action must NOT fall through here — see the else branch below.
                val usbOnly = intent.getBooleanExtra(
                    EXTRA_USB_ONLY,
                    _telemetry.value.usbLoopbackOnly
                )
                val secret = intent.getStringExtra(EXTRA_CLUSTER_SECRET)
                    ?: _telemetry.value.clusterSecret

                startForegroundSafely()
                serviceScope.launch { persistClusterSecret(secret) }
                startWorkerPipeline(usbOnly = usbOnly, clusterSecret = secret)
                val targetMaster = lastPairedMasterHostPort
                if (targetMaster != null && (usbOnly || !targetMaster.startsWith("127.0.0.1"))) {
                    startMasterHeartbeatLoop(targetMaster, usbOnly)
                } else if (usbOnly) {
                    startMasterHeartbeatLoop("127.0.0.1:3000", true)
                } else {
                    autoDetectMasterNode()
                }
                return START_STICKY
            }
            else -> {
                // A sticky restart (null intent) or an unrecognized action must never
                // start the worker pipeline or a loopback heartbeat: doing so silently
                // advertises this phone as a worker without any pairing or onboarding
                // consent. Sharing only starts from an explicit connect/QR/headless
                // ACTION_START_WORKER. Stop cleanly (still starting foreground first so
                // a startForegroundService() caller never trips the FGS timeout).
                val why = if (intent == null) "sticky restart" else "unrecognized action ${intent.action}"
                appendLog("Ignoring RpcService start ($why) — not starting worker")
                startForegroundSafely()
                stopForeground(STOP_FOREGROUND_REMOVE)
                stopSelf(startId)
                return START_NOT_STICKY
            }
        }
    }

    private fun describeConnectionState(state: MasterConnectionState): String = when (state) {
        is MasterConnectionState.Connected ->
            "connected ${state.session.masterHostPort} (${state.session.linkKind}, sharing=${state.sharing})"
        is MasterConnectionState.PairingRequired ->
            "pairing required (${state.requirement}) for ${state.candidate.hostPort}"
        is MasterConnectionState.Failed -> "failed (${state.failure})"
        is MasterConnectionState.Connecting -> "connecting ${state.candidate.hostPort}"
        is MasterConnectionState.Searching -> "searching"
        is MasterConnectionState.Degraded -> "degraded (${state.reason})"
        MasterConnectionState.Idle -> "idle"
    }

    /**
     * Tears the service down after a coordinator round that did not start a shared
     * worker. Only terminal states count: a superseded round returns the newer
     * round's transient [MasterConnectionState.Searching]/[MasterConnectionState.Connecting]
     * and must not kill the service while that round is still running. [stopSelf] uses
     * the start id so a newer intent's service survives this round.
     */
    private fun stopServiceIfWorkerNotSharing(state: MasterConnectionState, startId: Int) {
        val terminal = state is MasterConnectionState.Connected ||
            state is MasterConnectionState.PairingRequired ||
            state is MasterConnectionState.Failed ||
            state is MasterConnectionState.Idle
        val sharing = (state as? MasterConnectionState.Connected)?.sharing == true
        if (terminal && !sharing && _telemetry.value.workerState == WorkerRunState.STOPPED) {
            stopForeground(STOP_FOREGROUND_REMOVE)
            stopSelf(startId)
        }
    }

    /**
     * Mirrors a coordinator result into the service's in-memory pairing fields and
     * telemetry so the legacy UI — which still reads [telemetry] — stays consistent
     * with the coordinator. The cluster secret is re-read from DataStore so the
     * single source of truth is never clobbered by a stale telemetry value.
     */
    internal suspend fun applyCoordinatorState(state: MasterConnectionState) {
        val storedSecret = readStoredClusterSecret()
        when (state) {
            is MasterConnectionState.Connected -> {
                val session = state.session
                val usbOnly = session.linkKind == MasterLinkKind.USB_LOOPBACK ||
                    MasterSessionStore.isLoopbackHostPort(session.masterHostPort)
                val token = session.apiToken?.trim()?.takeIf { it.isNotEmpty() }
                pairedApiToken = token
                hasExplicitSessionApiToken = token != null
                lastPairedMasterHostPort = session.masterHostPort
                _telemetry.update {
                    it.copy(
                        pairedMasterAddress = session.masterHostPort,
                        clusterSecret = storedSecret ?: it.clusterSecret,
                        usbLoopbackOnly = usbOnly,
                        bindAddress = "${if (usbOnly) "127.0.0.1" else "0.0.0.0"}:${effectiveRpcPort()}",
                        pairingQrPayload = "clusterd://pair?master=${session.masterHostPort}&rpc=${effectiveRpcPort()}",
                        isScanningMaster = false
                    )
                }
            }

            is MasterConnectionState.PairingRequired -> {
                val label = when (state.requirement) {
                    PairingRequirement.TOKEN_REQUIRED -> "Token Required"
                    PairingRequirement.SECURE_SECRET_REQUIRED -> "Pairing Required"
                }
                appendLog(
                    when (state.requirement) {
                        PairingRequirement.TOKEN_REQUIRED ->
                            "Master at ${state.candidate.hostPort} requires a CLUSTER_API_TOKEN — " +
                                "enter it via Master Endpoint settings or scan a desktop QR."
                        PairingRequirement.SECURE_SECRET_REQUIRED ->
                            "Sharing this phone over LAN needs a secure cluster secret — " +
                                "pair via the desktop QR before sharing."
                    }
                )
                _telemetry.update {
                    it.copy(
                        pairedMasterAddress = "${state.candidate.hostPort} ($label)",
                        clusterSecret = storedSecret ?: it.clusterSecret,
                        isScanningMaster = false
                    )
                }
            }

            is MasterConnectionState.Failed -> {
                val address = when (val failure = state.failure) {
                    ConnectFailure.NoMasterFound -> {
                        appendLog("No Master found. The worker stays stopped; retry or scan the desktop QR.")
                        "No Master Found"
                    }

                    is ConnectFailure.PairingRejected -> {
                        appendLog(
                            "Pairing claim rejected (${failure.httpStatus}): ${failure.reason ?: "unknown error"}"
                        )
                        "Pairing Rejected (${failure.httpStatus})"
                    }

                    is ConnectFailure.Unreachable -> {
                        appendLog("Master unreachable at ${failure.hostPort}.")
                        null
                    }

                    ConnectFailure.InvalidQr -> {
                        appendLog("Invalid QR pairing code.")
                        null
                    }

                    is ConnectFailure.WorkerVerifyFailed -> {
                        appendLog("Worker verification failed: ${failure.reason}")
                        null
                    }

                    is ConnectFailure.Unexpected -> {
                        appendLog("Connection error: ${failure.message}")
                        null
                    }
                }
                _telemetry.update {
                    it.copy(
                        pairedMasterAddress = address ?: it.pairedMasterAddress,
                        clusterSecret = storedSecret ?: it.clusterSecret,
                        isScanningMaster = false
                    )
                }
            }

            MasterConnectionState.Idle -> {
                pairedApiToken = null
                hasExplicitSessionApiToken = false
                lastPairedMasterHostPort = null
                _telemetry.update {
                    it.copy(
                        pairedMasterAddress = "Not Paired (:50055 Ready)",
                        clusterSecret = storedSecret ?: it.clusterSecret,
                        isScanningMaster = false
                    )
                }
            }

            // Transient states are owned by the round that publishes them.
            is MasterConnectionState.Searching,
            is MasterConnectionState.Connecting,
            is MasterConnectionState.Degraded -> Unit
        }
    }

    private suspend fun readStoredClusterSecret(): String? = try {
        SilicaPreferencesRepository(applicationContext)
            .configFlow
            .first()
            .clusterSecret
            .takeIf { it.isNotBlank() }
    } catch (e: CancellationException) {
        throw e
    } catch (_: Exception) {
        null
    }

    /**
     * Persist a secret discovered/claimed by a legacy service action (QR pair or
     * auto-detect/headless provisioning) so DataStore stays the single source of truth
     * for the coordinator and future app launches.
     */
    private suspend fun persistClusterSecret(secret: String) {
        val trimmed = secret.trim()
        if (trimmed.isEmpty()) return
        try {
            SilicaPreferencesRepository(applicationContext).updateConfig { cfg ->
                if (cfg.clusterSecret == trimmed) cfg else cfg.copy(clusterSecret = trimmed)
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            appendLog("Failed to persist cluster secret: ${e.message}")
        }
    }

    /**
     * Multi-generation Foreground Service promotion.
     *
     * Uses `connectedDevice` (external-device network/USB interaction) rather than `dataSync`:
     * apps targeting Android 15+ have their `dataSync` foreground services limited to 6 hours
     * per 24 hours while in the background, which is unsuitable for a long-lived worker.
     * API 29+ supports the typed call; API 28 falls back to the 2-arg startForeground().
     */
    private fun startForegroundSafely() {
        val notification = buildForegroundNotification(
            statusText = "Safe Cap: ${_telemetry.value.safeCapMb} MB • ${_telemetry.value.servedBackendLabel}"
        )
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                startForeground(
                    NOTIFICATION_ID,
                    notification,
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE
                )
            } else {
                startForeground(NOTIFICATION_ID, notification)
            }
        } catch (se: SecurityException) {
            if (runCatching { startForeground(NOTIFICATION_ID, notification) }.isFailure) {
                appendLog("Foreground start rejected on API ${Build.VERSION.SDK_INT}: ${se.message}")
            }
        } catch (e: IllegalStateException) {
            appendLog("Foreground start not allowed in current state: ${e.message}")
        }
    }

    private fun resolveNativeRpcBinary(@Suppress("UNUSED_PARAMETER") forcePreferDotProd: Boolean? = null): Pair<File?, String> =
        NativeRpcProcessManager.resolveUnifiedRpcBinary(
            context = this,
            forceEmbeddedRpc = forceEmbeddedRpc,
            cachedNativeBinaryPath = _telemetry.value.nativeBinaryPath
        )

    private fun startWorkerPipeline(usbOnly: Boolean, clusterSecret: String) {
        pipelineInitJob?.cancel()
        acquireWorkerLocks(usbOnly)
        _telemetry.update {
            it.copy(
                workerState = WorkerRunState.PROBING,
                usbLoopbackOnly = usbOnly,
                bindAddress = "${if (usbOnly) "127.0.0.1" else "0.0.0.0"}:${effectiveRpcPort()}",
                clusterSecret = clusterSecret
            )
        }

        pipelineInitJob = serviceScope.launch(Dispatchers.IO) {
            // Stage 1: Explicit startup probe for VK_KHR_16bit_storage, driver stability, RAM, and thermal state.
            val (activeBin, nativeDir) = resolveNativeRpcBinary()
            val startupLibDir = activeBin?.parentFile?.absolutePath ?: nativeDir
            val startupProbe = initializeStartupBackend(
                context = this@RpcService,
                nativeBinary = activeBin,
                libDir = "$startupLibDir:$nativeDir",
                forceRefresh = true
            )
            if (!isActive) return@launch
            if (!_telemetry.value.calibration.isCalibrated) {
                ensureAutoCalibration(
                    context = this@RpcService,
                    preProbedVk = startupProbe.vulkan
                )
            }
            if (!isActive) return@launch
            val snap = _telemetry.value
            appendLog(
                "RAM Guard: MemTotal=${snap.totalRamMb}MB, MemAvail=${snap.availableRamMb}MB -> Calibrated SafeCap=${snap.safeCapMb}MB (<=50%)"
            )

            // Stage 2: Launch native RPC server with verified Vulkan 1.1+ / FP16 or immediate multi-threaded ARM NEON fallback.
            startWorkerControlServer(usbOnly)
            launchNativeOrEmbeddedRpcServer(usbOnly, clusterSecret, preProbedStartup = startupProbe)
            startSafetyTelemetryMonitor()
            startCacheMaintenanceJob()
        }
    }

    private fun resolveWorkerBindHost(usbOnly: Boolean, forceEmbedded: Boolean = false): String {
        if (usbOnly || forceEmbedded) return "127.0.0.1"
        val (lanIp, _) = resolveTieredInterfaceAddress(usbOnly = false)
        return if (lanIp.isNotBlank() && lanIp != "0.0.0.0") lanIp else "127.0.0.1"
    }

    private fun extractMasterPeerIp(): String? {
        val raw = lastPairedMasterHostPort ?: _telemetry.value.pairedMasterAddress
        val host = raw.substringAfter("://", raw).substringBefore(" ").substringBefore(":").trim()
        return host.takeIf { it.isNotEmpty() && it != "127.0.0.1" && !it.equals("localhost", ignoreCase = true) }
    }

    private fun startWorkerControlServer(usbOnly: Boolean) {
        controlServerJob?.cancel()
        runCatching { controlServerSocket?.close() }
        controlServerSocket = null
        val port = effectiveControlPort()
        val bindHost = resolveWorkerBindHost(usbOnly)
        if (bindHost != "127.0.0.1" && pairedApiToken.isNullOrBlank()) {
            appendLog("[worker-ctrl] Refusing non-loopback control bind on $bindHost:$port without paired API token; binding 127.0.0.1.")
        }
        val effectiveBindHost = if (bindHost != "127.0.0.1" && pairedApiToken.isNullOrBlank()) "127.0.0.1" else bindHost
        controlServerJob = serviceScope.launch(Dispatchers.IO) {
            // A silent bind failure here makes every `/worker/prepare` unreachable and
            // forces the master into master-only fallback. Log and retry instead.
            while (isActive) {
                var sock: ServerSocket? = null
                try {
                    val active = ServerSocket()
                    active.reuseAddress = true
                    active.bind(InetSocketAddress(effectiveBindHost, port))
                    sock = active
                    controlServerSocket = active
                    appendLog("[worker-ctrl] Control HTTP listener active on $effectiveBindHost:$port")
                    while (isActive) {
                        val client = active.accept()
                        serviceScope.launch(Dispatchers.IO) {
                            handleWorkerControlConnection(client, port)
                        }
                    }
                } catch (e: Exception) {
                    if (isActive) {
                        appendLog("[worker-ctrl] Listener on $effectiveBindHost:$port failed: ${e.message}; retrying in 1000ms")
                    }
                } finally {
                    if (controlServerSocket === sock) controlServerSocket = null
                    runCatching { sock?.close() }
                }
                if (isActive) delay(1000L)
            }
        }
    }

    private fun handleWorkerControlConnection(client: Socket, ctrlPort: Int) {
        runCatching {
            client.use { sock ->
                sock.soTimeout = 3000
                val parsedReq = WorkerControlHttpServer.readHttpRequest(sock.getInputStream())
                val method = parsedReq.method
                val path = parsedReq.path
                val headers = parsedReq.headers
                val bodyText = parsedReq.bodyText

                val expectedToken = pairedApiToken?.takeIf { it.isNotBlank() }
                val isLoopbackPeer = sock.inetAddress?.isLoopbackAddress == true
                if (!isWorkerControlAuthorized(isLoopbackPeer, headers["authorization"], expectedToken)) {
                    writeHttpJsonResponse(
                        sock.getOutputStream(),
                        401,
                        org.json.JSONObject().apply {
                            put("ok", false)
                            put("error", "Unauthorized worker control request")
                        }.toString()
                    )
                    return
                }

                val curTel = _telemetry.value
                val cacheStats = TensorCacheManager.getStats(applicationContext, enabled = true)
                val diskMb = cacheStats.cachedBytes / (1024.0 * 1024.0)
                val ggmlPort = effectiveRpcPort() + 1000
                val ggmlReadyNow = ggmlRpcOpcodeReady || (
                    BuildConfig.SILICA_GGML_RPC &&
                        File(TensorCacheManager.getCacheDir(applicationContext), "ggml_rpc_ready_$ggmlPort").exists()
                )
                if (ggmlReadyNow && !ggmlRpcOpcodeReady) {
                    ggmlRpcOpcodeReady = true
                    ggmlRpcPort = ggmlPort
                }
                val nativeReady = (nativeProcess?.isAlive == true) && ggmlReadyNow && !forceEmbeddedRpc
                val currentResidentMb = WorkerLoadController.snapshot()
                    .takeIf { it.phase in setOf("loading", "verifying", "ready") && it.residentShardMb > 0.0 }
                    ?.residentShardMb?.toLong() ?: 0L
                val replanAvailMb = min(curTel.totalRamMb, curTel.availableRamMb + currentResidentMb)
                val effectivePct = DynamicLoadBalancer.effectiveSafeRamPercent(curTel.safeRamPercentOverride)
                val localMaxSafeCapMb = if (currentResidentMb > 0L && curTel.totalRamMb > 0L) {
                    maxOf(
                        curTel.safeCapMb.toDouble(),
                        DynamicLoadBalancer.androidSpawnSafeCapMb(
                            curTel.totalRamMb,
                            replanAvailMb,
                            Long.MAX_VALUE,
                            effectivePct
                        ).toDouble()
                    )
                } else {
                    curTel.safeCapMb.toDouble()
                }
                val reqJson = if (bodyText.isNotBlank()) {
                    try {
                        org.json.JSONObject(bodyText)
                    } catch (_: Exception) {
                        writeHttpJsonResponse(
                            sock.getOutputStream(),
                            400,
                            org.json.JSONObject().apply {
                                put("ok", false)
                                put("error", "Malformed JSON request body")
                            }.toString()
                        )
                        return
                    }
                } else {
                    org.json.JSONObject()
                }
                val requestedSafeCapMb = reqJson.optDouble("safeCapMb", Double.NaN)
                val guardSafeCapMb = if (requestedSafeCapMb.isFinite() && requestedSafeCapMb > 0.0) {
                    minOf(requestedSafeCapMb, localMaxSafeCapMb)
                } else {
                    localMaxSafeCapMb
                }

                val (statusCode, respJson) = when {
                    method == "GET" && path == "/worker/status" -> {
                        val ls = WorkerLoadController.snapshot()
                        200 to org.json.JSONObject().apply {
                            put("ok", true)
                            put("status", WorkerLoadController.statusLabel(ls))
                            put("nodeId", buildDeviceWorkerId())
                            put("controlPort", ctrlPort)
                            put("loadState", WorkerLoadController.toJson(ls))
                        }
                    }
                    method == "POST" && path == "/worker/prepare" -> {
                        val res = WorkerLoadController.prepare(
                            assignmentEpoch = reqJson.optLong("assignmentEpoch", 1L),
                            modelFingerprint = reqJson.optString("modelFingerprint", ""),
                            engineFingerprint = reqJson.optString("engineFingerprint", ""),
                            modelId = reqJson.optString("modelId", ""),
                            layerStart = reqJson.optInt("layerStart", -1),
                            layerEnd = reqJson.optInt("layerEnd", -1),
                            assignedLayers = reqJson.optInt("assignedLayers", 0),
                            expectedMb = reqJson.optDouble("expectedMb", 0.0),
                            safeCapMb = guardSafeCapMb,
                            diskCacheMb = diskMb
                        )
                        syncWorkerVerificationTelemetry(res.loadState)
                        res.httpStatus to org.json.JSONObject().apply {
                            put("ok", res.ok)
                            put("status", res.status)
                            put("nodeId", buildDeviceWorkerId())
                            put("controlPort", ctrlPort)
                            if (res.errorCode != null) put("errorCode", res.errorCode)
                            if (res.errorDetail != null) put("error", res.errorDetail)
                            put("loadState", WorkerLoadController.toJson(res.loadState))
                        }
                    }
                    method == "POST" && path == "/worker/load" -> {
                        val res = WorkerLoadController.load(
                            assignmentEpoch = reqJson.optLong("assignmentEpoch", 1L),
                            modelFingerprint = reqJson.optString("modelFingerprint", ""),
                            engineFingerprint = reqJson.optString("engineFingerprint", ""),
                            modelId = reqJson.optString("modelId", ""),
                            layerStart = reqJson.optInt("layerStart", -1),
                            layerEnd = reqJson.optInt("layerEnd", -1),
                            assignedLayers = reqJson.optInt("assignedLayers", 0),
                            expectedMb = reqJson.optDouble("expectedMb", 0.0),
                            safeCapMb = guardSafeCapMb,
                            nativeRpcReady = nativeReady,
                            diskCacheMb = diskMb
                        )
                        if (res.ok) {
                            syncAssignedLayersFromMaster(
                                layers = res.loadState.assignedLayers,
                                layerStart = res.loadState.layerStart,
                                layerEnd = res.loadState.layerEnd,
                                allocatedMb = res.loadState.residentShardMb.toLong()
                            )
                            lastAppliedAssignmentEpoch = res.loadState.assignmentEpoch
                            appendLog(
                                "Shard loaded (${res.loadState.assignedLayers}L ${res.loadState.layerStart}-${res.loadState.layerEnd}) — verifying compute & RPC"
                            )
                        } else {
                            appendLog("Worker load rejected (${res.errorCode}): ${res.errorDetail}")
                        }
                        syncWorkerVerificationTelemetry(res.loadState)
                        updateNotification()
                        res.httpStatus to org.json.JSONObject().apply {
                            put("ok", res.ok)
                            put("status", res.status)
                            put("nodeId", buildDeviceWorkerId())
                            put("controlPort", ctrlPort)
                            if (res.errorCode != null) put("errorCode", res.errorCode)
                            if (res.errorDetail != null) put("error", res.errorDetail)
                            put("loadState", WorkerLoadController.toJson(res.loadState))
                        }
                    }
                    method == "POST" && path == "/worker/verify" -> {
                        val expectedEpoch = if (reqJson.has("assignmentEpoch") && !reqJson.isNull("assignmentEpoch")) {
                            reqJson.optLong("assignmentEpoch")
                        } else {
                            null
                        }
                        val expectedFp = if (reqJson.has("modelFingerprint") && !reqJson.isNull("modelFingerprint")) {
                            reqJson.optString("modelFingerprint", "")
                        } else {
                            null
                        }
                        val rpcReachable = nativeReady && probeLocalRpcSocket(effectiveRpcPort())
                        val res = WorkerLoadController.verify(
                            expectedEpoch = expectedEpoch,
                            expectedModelFingerprint = expectedFp,
                            nativeRpcReady = nativeReady,
                            rpcReachable = rpcReachable
                        )
                        if (!res.ok) {
                            syncAssignedLayersFromMaster(layers = 0, layerStart = -1, layerEnd = -1, allocatedMb = 0L)
                            appendLog("Compute verification failed (${res.errorCode}): ${res.errorDetail}")
                        } else {
                            appendLog(
                                "Compute & RPC verified (${res.verification?.computeLatencyMs} ms, checksum=${res.verification?.checksum})"
                            )
                        }
                        syncWorkerVerificationTelemetry(res.loadState)
                        updateNotification()
                        res.httpStatus to org.json.JSONObject().apply {
                            put("ok", res.ok)
                            put("status", res.status)
                            put("nodeId", buildDeviceWorkerId())
                            put("controlPort", ctrlPort)
                            if (res.verification != null) put("verification", res.verification.toJson())
                            if (res.errorCode != null) put("errorCode", res.errorCode)
                            if (res.errorDetail != null) put("error", res.errorDetail)
                            put("loadState", WorkerLoadController.toJson(res.loadState))
                        }
                    }
                    method == "POST" && path == "/worker/unload" -> {
                        val reason = reqJson.optString("reason", "master_unload").takeIf { it.isNotBlank() }
                        val ls = WorkerLoadController.unload(reason = reason, nativeRpcReady = nativeReady)
                        lastResidency = null
                        syncAssignedLayersFromMaster(layers = 0, layerStart = -1, layerEnd = -1, allocatedMb = 0L)
                        syncWorkerVerificationTelemetry(ls)
                        updateNotification()
                        200 to org.json.JSONObject().apply {
                            put("ok", true)
                            put("nodeId", buildDeviceWorkerId())
                            put("controlPort", ctrlPort)
                            put("loadState", WorkerLoadController.toJson(ls))
                        }
                    }
                    else -> {
                        404 to org.json.JSONObject().apply {
                            put("ok", false)
                            put("error", "Unknown worker control endpoint: $method $path")
                        }
                    }
                }
                writeHttpJsonResponse(sock.getOutputStream(), statusCode, respJson.toString())
            }
        }
    }

    private fun probeLocalRpcSocket(port: Int): Boolean =
        WorkerControlHttpServer.probeLocalRpcSocket(port)

    private fun writeHttpJsonResponse(out: OutputStream, status: Int, body: String) =
        WorkerControlHttpServer.writeHttpJsonResponse(out, status, body)

    private fun isPortFree(port: Int, hostIp: String = "0.0.0.0"): Boolean {
        if (port !in 1..65535) return false
        return try {
            ServerSocket().use { sock ->
                sock.reuseAddress = true
                sock.bind(InetSocketAddress(hostIp, port))
                true
            }
        } catch (_: Exception) {
            false
        }
    }

    internal fun launchNativeOrEmbeddedRpcServer(
        usbOnly: Boolean,
        clusterSecret: String,
        preProbedStartup: RpcStartupProbeSnapshot? = null
    ) {
        rpcServerJob?.cancel()
        runCatching { serverSocket?.close() }
        serverSocket = null
        val prevNative = nativeProcess
        val prevSecondary = secondaryCpuProcess
        runCatching { prevNative?.destroyForcibly() }
        runCatching { prevSecondary?.destroyForcibly() }
        nativeProcess = null
        secondaryCpuProcess = null
        secondaryCpuGgmlPort = 0
        secondaryCpuSafeCapMb = 0L
        runCatching {
            File(TensorCacheManager.getCacheDir(applicationContext), "ggml_rpc_ready_${effectiveRpcPort() + 1000}").delete()
        }

        val requestedBind = resolveWorkerBindHost(usbOnly, forceEmbeddedRpc)
        val lanSecurityMissing = requestedBind != "127.0.0.1" &&
            (isDefaultOrBlankSecret(clusterSecret) || pairedApiToken.isNullOrBlank())
        if (lanSecurityMissing) {
            appendLog("[rpc-security] Refusing non-loopback RPC bind on $requestedBind without non-default CLUSTER_SECRET and paired API token; falling back to 127.0.0.1.")
        }
        val hostIp = if (lanSecurityMissing) "127.0.0.1" else requestedBind
        val (activeBin, nativeDir) = resolveNativeRpcBinary()

        rpcServerJob = serviceScope.launch(Dispatchers.IO) {
            runCatching { prevNative?.waitFor(1200, java.util.concurrent.TimeUnit.MILLISECONDS) }
            runCatching { prevSecondary?.waitFor(400, java.util.concurrent.TimeUnit.MILLISECONDS) }
            val cacheDir = TensorCacheManager.getCacheDir(applicationContext)
            var chosenPort = effectiveRpcPort()
            val bindCheckHost = if (usbOnly) "127.0.0.1" else "0.0.0.0"

            // Wait briefly for kernel socket teardown on our pinned ADB/control port before
            // treating the port as occupied by an external process.
            var portAvailable = isPortFree(chosenPort, bindCheckHost)
            if (!portAvailable && prevNative != null) {
                repeat(20) {
                    if (!isActive || portAvailable) return@repeat
                    delay(75L)
                    portAvailable = isPortFree(chosenPort, bindCheckHost)
                }
            }

            // If port is already bound (e.g. orphan process or system daemon), check if it's a live Silica RPC server
            if (!portAvailable) {
                val isRpcAlive = try {
                    Socket().use { s ->
                        s.soTimeout = 600
                        s.connect(InetSocketAddress("127.0.0.1", chosenPort), 400)
                        val hello = ByteArray(33)
                        hello[0] = 14
                        hello[1] = 24
                        s.outputStream.write(hello)
                        s.outputStream.flush()
                        // Read handshake reply before closing to prevent Expected HELLO log spam
                        val resp = ByteArray(8)
                        s.inputStream.read(resp) > 0
                    }
                } catch (_: Exception) { false }

                if (isRpcAlive) {
                    appendLog("Port $chosenPort is already actively bound and listening — adopting running RPC server.")
                    _telemetry.update {
                        it.copy(
                            bindAddress = "$hostIp:$chosenPort",
                            workerState = if (usbOnly) WorkerRunState.RUNNING_USB else WorkerRunState.RUNNING_WIFI,
                            pairingQrPayload = "clusterd://pair?master=${it.pairedMasterAddress.substringAfter("http://").substringBefore(" ")}&rpc=$chosenPort"
                        )
                    }
                    updateNotification()
                    while (isActive && !isPortFree(chosenPort, bindCheckHost)) {
                        delay(2500L)
                    }
                    if (!isActive) return@launch
                } else {
                    val fallbackPort = ((chosenPort + 1)..(chosenPort + 40)).firstOrNull { candidate ->
                        isPortFree(candidate, bindCheckHost) &&
                            isPortFree(candidate + 1000, bindCheckHost) &&
                            isPortFree(candidate + 2000, bindCheckHost)
                    }
                    if (fallbackPort != null) {
                        appendLog("Port $chosenPort is occupied by another process — switching RPC listener to free port $fallbackPort.")
                        rpcPortOverride = fallbackPort
                        chosenPort = fallbackPort
                        startWorkerControlServer(usbOnly)
                        _telemetry.update {
                            it.copy(
                                bindAddress = "$hostIp:$chosenPort",
                                pairingQrPayload = "clusterd://pair?master=${it.pairedMasterAddress.substringAfter("http://").substringBefore(" ")}&rpc=$chosenPort"
                            )
                        }
                    } else {
                        appendLog("Port $chosenPort is occupied and no fallback port in ${chosenPort + 1}..${chosenPort + 30} is free.")
                    }
                }
            }

            // Explicit Vulkan 1.2+ & VK_KHR_16bit_storage startup evaluation shared across
            // both native librpc_server_exec.so and embedded GGUF handshake execution paths.
            val initialSnap = _telemetry.value
            val startupProbe = preProbedStartup ?: RpcInitializer.prepareStartupInitialization(
                context = applicationContext,
                activeBin = activeBin,
                nativeDir = nativeDir,
                legacyHardwareMode = initialSnap.legacyHardwareMode,
                vulkanFallbackActive = initialSnap.vulkanFallbackActive
            )
            val cpuInfo = startupProbe.cpu
            val startupVk = startupProbe.vulkan

            _telemetry.update { cur ->
                val effectiveFallback = cur.vulkanFallbackActive || startupProbe.effectiveFallback
                val vkReady = startupProbe.vulkanReady && !cur.legacyHardwareMode && !effectiveFallback
                val selectedBackend = VulkanComputeProber.selectOptimalComputeBackend(
                    vk = startupVk,
                    cpu = cpuInfo,
                    legacyHardwareMode = cur.legacyHardwareMode,
                    vulkanFallbackActive = effectiveFallback
                )
                cur.copy(
                    vulkanFallbackActive = effectiveFallback,
                    vulkanProbePassed = vkReady,
                    hasVulkan16BitStorage = vkReady,
                    vulkanApiVersion = startupVk.vulkanApiVersion,
                    vulkanDeviceName = startupVk.reason,
                    activeBackend = selectedBackend,
                    hasDotProd = cpuInfo.hasDotProd,
                    hasI8mm = cpuInfo.hasI8mm,
                    cpuFeatures = cpuInfo.featuresSummary
                )
            }

            val probedSnap = _telemetry.value
            appendLog(vulkanProbeLogLine(probedSnap, startupVk))

            if (activeBin != null) {

                var restartAttempt = 0
                var pendingImmediateFallbackPlan: RpcInitializationPlan? = null
                while (isActive) {
                    var proc: Process? = null
                    try {
                        while (isActive && RpcService.isOomKillLatched()) {
                            appendLog("[oom-latch] Holding native RPC spawn during 30s post-OOM cooldown...")
                            delay(2000L)
                        }
                        if (!isActive) break
                        val currentSnap = _telemetry.value
                        if (!forceEmbeddedRpc && (
                                currentSnap.workerState == WorkerRunState.THROTTLED_THERMAL ||
                                currentSnap.workerState == WorkerRunState.SHEDDING_MEMORY ||
                                currentSnap.workerState == WorkerRunState.STOPPED
                            )
                        ) {
                            appendLog("Native RPC watchdog paused while in state ${currentSnap.workerState.name}.")
                            while (isActive && (_telemetry.value.workerState == WorkerRunState.THROTTLED_THERMAL || _telemetry.value.workerState == WorkerRunState.SHEDDING_MEMORY)) {
                                delay(1000L)
                            }
                            if (!isActive || _telemetry.value.workerState == WorkerRunState.STOPPED) break
                        }

                        val liveMem = HardwareProbe.readProcMemInfo()
                        val liveThermal = HardwareProbe.readBatteryAndThermal(applicationContext)
                        val loadDecision = DynamicLoadBalancer.evaluate(
                            LoadBalanceInput(
                                internalHeatC = liveThermal.internalHeatCelsius,
                                batteryTempC = liveThermal.tempCelsius,
                                tempSlopeCPerMin = currentSnap.tempSlopeCPerMin,
                                thermalHeadroom = liveThermal.thermalHeadroom,
                                thermalStatusLabel = liveThermal.thermalStatusLabel,
                                availableRamMb = liveMem.availableMb,
                                totalRamMb = liveMem.totalMb,
                                lastTrimLevel = currentSnap.lastTrimLevel,
                                isLowMemory = currentSnap.isLowMemory,
                                batteryPercent = liveThermal.levelPercent,
                                isPluggedIn = liveThermal.isPlugged,
                                totalCores = currentSnap.totalCoreCount,
                                bigCores = currentSnap.bigCoreCount,
                                legacyHardwareMode = currentSnap.legacyHardwareMode,
                                threadOverride = currentSnap.threadOverride,
                                safeRamPercentOverride = currentSnap.safeRamPercentOverride,
                                masterAdaptiveLoadFactor = currentSnap.masterAdaptiveLoadFactor,
                                masterRecommendedContextTokens = currentSnap.masterRecommendedContextTokens,
                                masterThreadCap = currentSnap.masterThreadCap,
                                previousTier = currentSnap.thermalScalingTier
                            )
                        )
                        val spawnSafeRamPct =
                            if (currentSnap.safeRamPercentOverride in
                                DynamicLoadBalancer.SAFE_RAM_PERCENT_MIN..DynamicLoadBalancer.SAFE_RAM_PERCENT_MAX
                            ) {
                                currentSnap.safeRamPercentOverride
                            } else {
                                DynamicLoadBalancer.clampSafeRamPercent(loadDecision.safeRamCapPercent)
                            }
                        val spawnSafeCapMb = DynamicLoadBalancer.androidSpawnSafeCapMb(
                            liveMem.totalMb,
                            liveMem.availableMb,
                            loadDecision.safeRamCapMb,
                            spawnSafeRamPct
                        )
                        if ((loadDecision.tier == ThermalScalingTier.SHED_LAYERS_CRITICAL || spawnSafeCapMb <= 0L) && pendingImmediateFallbackPlan == null && !forceEmbeddedRpc) {
                            @Suppress("DEPRECATION")
                            val ramTriggeredShed = spawnSafeCapMb <= 0L || liveMem.availableMb < 400L || currentSnap.lastTrimLevel >= ComponentCallbacks2.TRIM_MEMORY_RUNNING_CRITICAL
                            val pauseState = if (ramTriggeredShed) WorkerRunState.SHEDDING_MEMORY else WorkerRunState.THROTTLED_THERMAL
                            cooldownStartedEpochMs = System.currentTimeMillis()
                            appendLog("[load-balancer] Deferring RPC launch (${pauseState.name}, avail=${liveMem.availableMb}MB, safeCap=${spawnSafeCapMb}MB): ${loadDecision.reason}")
                            _telemetry.update {
                                it.copy(
                                    workerState = pauseState,
                                    totalRamMb = liveMem.totalMb,
                                    availableRamMb = liveMem.availableMb,
                                    safeCapMb = spawnSafeCapMb,
                                    thermalScalingTier = loadDecision.tier,
                                    targetContextTokens = loadDecision.contextWindowTokens,
                                    loadAllocationScale = 0.0f,
                                    threadNicePriority = loadDecision.threadNicePriority,
                                    thermalPressureScore = loadDecision.thermalPressureScore,
                                    ramPressureScore = loadDecision.ramPressureScore,
                                    loadBalancerReason = loadDecision.reason
                                )
                            }
                            delay(2000L)
                            continue
                        }
                        val thermalDecision = loadDecision.toThermalScalingDecision()
                        val effectiveVk = if (currentSnap.vulkanFallbackActive || !currentSnap.vulkanProbePassed || !currentSnap.hasVulkan16BitStorage) {
                            startupVk.copy(
                                supported = false,
                                has16BitStorage = false,
                                driverStable = false
                            )
                        } else {
                            startupVk
                        }
                        val explicitThrottleCap = if (currentSnap.thermalThrottleThreads > 0 && currentSnap.thermalThrottleThreads < loadDecision.targetThreads) {
                            currentSnap.thermalThrottleThreads
                        } else {
                            0
                        }
                        val initPlan = pendingImmediateFallbackPlan ?: RpcInitializer.buildInitializationPlan(
                            vk = effectiveVk,
                            cpu = cpuInfo,
                            loadBalance = loadDecision,
                            legacyHardwareMode = currentSnap.legacyHardwareMode,
                            vulkanFallbackActive = currentSnap.vulkanFallbackActive,
                            hostIp = hostIp,
                            port = chosenPort,
                            activeBinPath = activeBin.absolutePath,
                            cacheDirPath = cacheDir.absolutePath,
                            libDir = activeBin.parentFile?.absolutePath ?: nativeDir,
                            nativeDir = nativeDir,
                            thermalThrottleThreadCap = explicitThrottleCap
                        )
                        pendingImmediateFallbackPlan = null

                        runCatching { AndroidProcess.setThreadPriority(initPlan.threadNicePriority) }

                        // Direct exec (no shell): argv values are passed as discrete
                        // arguments, so hostIp/paths can never be shell-interpreted.
                        val pb = ProcessBuilder(initPlan.argv)
                        pb.directory(cacheDir)
                        val env = pb.environment()
                        env.remove("GGML_VK_VISIBLE_DEVICES")
                        env.remove("GGML_VK_DISABLE_F16")
                        env.remove("GGML_VK_FORCE_MAX_ALLOCATION_SIZE")
                        env.remove("SILICA_GPU_BACKEND_DISABLED")
                        env.remove("SILICA_ZERO_FALLBACK_CPU")
                        env.remove("GGML_ARM_DISABLE_DOTPROD")
                        env.remove("GGML_ARM_DISABLE_I8MM")
                        env.remove("SILICA_CPU_EXEC_PATH")
                        env.remove("OMP_PROC_BIND")
                        env.remove("OMP_PLACES")
                        env.remove("SILICA_ARM_NEON_FASTPATH")
                        env["SILICA_CLUSTER_SECRET"] = currentSnap.clusterSecret
                        env["SILICA_SAFE_CAP_MB"] = spawnSafeCapMb.toString()
                        env.remove("SILICA_ALLOWED_PEER_IP")
                        if (hostIp != "127.0.0.1") {
                            extractMasterPeerIp()?.let { peerIp ->
                                env["SILICA_ALLOWED_PEER_IP"] = peerIp
                            }
                        }
                        env.remove("SILICA_NEON_THREADS")
                        env.putAll(initPlan.processEnv)

                        val useGpu = !initPlan.forceNeonCpu
                        // A freshly spawned process has not reported its ggml device yet; fail
                        // closed so a stale "GPU" from the previous run is never advertised.
                        clearNativeGpuDeviceTelemetry()
                        val spawnStartMs = System.currentTimeMillis()
                        lastRpcReloadEpochMs = spawnStartMs
                        runCatching { File(cacheDir, "ggml-rpc").mkdirs() }
                        runCatching { File(cacheDir, "ggml_rpc_ready_${chosenPort + 1000}").delete() }
                        val vulkanRuntimeFailureDetected = AtomicBoolean(false)
                        proc = pb.start()
                        nativeProcess = proc
                        nativeProcessPid = 0
                        _telemetry.update { it.copy(workerVmRssMb = 0L, workerVmSwapMb = 0L) }

                        // Optional dual GPU + CPU RPC worker when device has Vulkan GPU + sufficient RAM/RAM-Boost & thermals
                        runCatching { secondaryCpuProcess?.destroyForcibly() }
                        secondaryCpuProcess = null
                        secondaryCpuGgmlPort = 0
                        secondaryCpuSafeCapMb = 0L
                        // RAM-Boost/zram is telemetry only: a resident worker shard must fit in
                        // physical RAM, so zram never inflates the spawn gate or the safe cap.
                        val effectiveTotalPool = liveMem.totalMb
                        val boostTelemetryMb = if (currentSnap.ramBoostEnabled) liveMem.ramBoostBonusMb else 0L
                        if (useGpu &&
                            currentSnap.dualGpuCpuEnabled &&
                            BuildConfig.SILICA_GGML_RPC &&
                            // Gate on the live device decision (useGpu) rather than the compile
                            // flag: useGpu already implies a served Vulkan GPU via advertiseVulkanGpu.
                            effectiveTotalPool >= 5000L &&
                            currentSnap.totalCoreCount >= 6 &&
                            liveThermal.tempCelsius < 40.0f
                        ) {
                            val cpuCtrlPort = ((chosenPort + 1)..(chosenPort + 25)).firstOrNull { cand ->
                                cand != chosenPort && isPortFree(cand) && isPortFree(cand + 1000)
                            }
                            if (cpuCtrlPort != null) {
                                val cpuGgmlPort = cpuCtrlPort + 1000
                                val cpuThreads = min(4, max(2, currentSnap.bigCoreCount / 2 + 1))
                                val cpuCapMb = (spawnSafeCapMb * 35L) / 100L
                                val backendDir = activeBin.parentFile?.absolutePath ?: nativeDir
                                // Direct exec (no shell): former `export` statements moved
                                // into ProcessBuilder.environment(); args passed discretely.
                                val cpuPb = ProcessBuilder(
                                    listOf(
                                        activeBin.absolutePath,
                                        "-H", hostIp,
                                        "-p", cpuCtrlPort.toString(),
                                        "--ggml-rpc-port", cpuGgmlPort.toString(),
                                        "--backend-dir", backendDir,
                                        "-d", "CPU",
                                        "--disable-gpu",
                                        "-t", cpuThreads.toString(),
                                    )
                                )
                                cpuPb.directory(cacheDir)
                                cpuPb.environment()["LD_LIBRARY_PATH"] = "$backendDir:$nativeDir"
                                cpuPb.environment()["XDG_CACHE_HOME"] = cacheDir.absolutePath
                                cpuPb.environment()["HOME"] = cacheDir.absolutePath
                                cpuPb.environment()["GGML_NUM_THREADS"] = cpuThreads.toString()
                                cpuPb.environment()["SILICA_NATIVE_LIB_DIR"] = backendDir
                                cpuPb.environment()["SILICA_CLUSTER_SECRET"] = currentSnap.clusterSecret
                                cpuPb.environment()["SILICA_SAFE_CAP_MB"] = cpuCapMb.toString()
                                cpuPb.environment()["SILICA_FORCE_CPU"] = "1"
                                cpuPb.environment()["SILICA_GPU_BACKEND_DISABLED"] = "1"
                                cpuPb.environment()["GGML_VK_VISIBLE_DEVICES"] = ""
                                val cpuProc = runCatching { cpuPb.start() }.getOrNull()
                                if (cpuProc != null) {
                                    secondaryCpuProcess = cpuProc
                                    secondaryCpuGgmlPort = cpuGgmlPort
                                    secondaryCpuSafeCapMb = cpuCapMb
                                    appendLog("[dual-rpc] Spawned secondary CPU worker on $hostIp:$cpuCtrlPort (ggml=$cpuGgmlPort, threads=$cpuThreads, cap=${cpuCapMb}MB)")
                                }
                            }
                        }

                        _telemetry.update {
                            it.copy(
                                bindAddress = "$hostIp:$chosenPort",
                                workerState = if (usbOnly) WorkerRunState.RUNNING_USB else WorkerRunState.RUNNING_WIFI,
                                activeBackend = initPlan.selectedBackend,
                                totalRamMb = liveMem.totalMb,
                                availableRamMb = liveMem.availableMb,
                                safeCapMb = spawnSafeCapMb,
                                swapTotalMb = liveMem.swapTotalMb,
                                swapFreeMb = liveMem.swapFreeMb,
                                ramBoostTier = liveMem.ramBoostTier,
                                ramBoostBonusMb = boostTelemetryMb,
                                secondaryCpuRpcPort = secondaryCpuGgmlPort,
                                secondaryCpuSafeCapMb = secondaryCpuSafeCapMb,
                                thermalScalingTier = loadDecision.tier,
                                targetContextTokens = loadDecision.contextWindowTokens,
                                loadAllocationScale = loadDecision.loadAllocationScale,
                                threadNicePriority = initPlan.threadNicePriority,
                                thermalPressureScore = loadDecision.thermalPressureScore,
                                ramPressureScore = loadDecision.ramPressureScore,
                                loadBalancerReason = loadDecision.reason,
                                pairingQrPayload = "clusterd://pair?master=${it.pairedMasterAddress.substringAfter("http://").substringBefore(" ")}&rpc=$chosenPort"
                            )
                        }
                        updateNotification()
                        appendLog(
                            if (useGpu) {
                                "[rpc-init] Spawned ${activeBin.name} on $hostIp:$chosenPort (-t ${initPlan.threads}, Vulkan fp16 Compute, ctx=${loadDecision.contextWindowTokens}, safeCap=${loadDecision.safeRamCapMb}MB, avail=${liveMem.availableMb}MB, tier=${loadDecision.tier.label}, nice=${initPlan.threadNicePriority}, cache: ${cacheDir.name})"
                            } else {
                                "[rpc-init] Spawned ${activeBin.name} on $hostIp:$chosenPort (-d CPU -t ${initPlan.threads}, ${initPlan.selectedBackend.label}, NEON fastpath, ctx=${loadDecision.contextWindowTokens}, safeCap=${loadDecision.safeRamCapMb}MB, avail=${liveMem.availableMb}MB, tier=${loadDecision.tier.label}, nice=${initPlan.threadNicePriority}, cache: ${cacheDir.name})"
                            }
                        )

                        // Single consumer for the native child's stdout and stderr: the
                        // two blocks were byte-identical except for the stream and the
                        // Vulkan fault label, so one helper owns the telemetry, the
                        // worker-restored signal, and the one-shot Vulkan guard.
                        fun consumeNativeStream(
                            child: Process,
                            stream: InputStream,
                            vulkanFaultLabel: String,
                        ) {
                            runCatching {
                                stream.bufferedReader().useLines { lines ->
                                    lines.forEach { line ->
                                        appendLog("[rpc] $line")
                                        applyNativeChildTelemetry(line) { pid -> nativeProcessPid = pid }
                                        if (line.contains("Starting RPC server")) {
                                            if (workerServingSinceMs == 0L) {
                                                workerServingSinceMs = System.currentTimeMillis()
                                            }
                                            // Phase 3: the worker is serving again (fresh launch or a
                                            // successful watchdog restart). Restore the connection
                                            // state if a crash had degraded it. Self-guarding: a no-op
                                            // unless the coordinator is currently Degraded.
                                            masterCoordinator.markWorkerRestored()
                                            lastPairedMasterHostPort?.let { master ->
                                                notifyMasterViaUdpOrHttp(master, usbOnly)
                                            }
                                        }
                                        if (useGpu && VulkanComputeProber.isVulkan16BitStorageFailureLine(line)) {
                                            if (vulkanRuntimeFailureDetected.compareAndSet(false, true)) {
                                                appendLog("[vulkan-guard] $vulkanFaultLabel -> triggering immediate ARM NEON fallback")
                                                runCatching { child.destroyForcibly() }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        val outJob = launch {
                            consumeNativeStream(
                                proc,
                                proc.inputStream,
                                "Runtime Vulkan VK_KHR_16bit_storage/driver fault",
                            )
                        }
                        val errJob = launch {
                            consumeNativeStream(
                                proc,
                                proc.errorStream,
                                "Runtime Vulkan error detected",
                            )
                        }

                        val exitCode = proc.waitFor()
                        nativeProcessPid = 0
                        workerServingSinceMs = 0L
                        _telemetry.update { it.copy(workerVmRssMb = 0L, workerVmSwapMb = 0L) }
                        // Phase 3.5: latch on OOM SIGKILL (exit 137) and step safe RAM ceiling down 5%.
                        if (exitCode == 137 &&
                            _telemetry.value.workerState != WorkerRunState.STOPPED &&
                            _telemetry.value.workerState != WorkerRunState.SHEDDING_MEMORY &&
                            _telemetry.value.workerState != WorkerRunState.THROTTLED_THERMAL
                        ) {
                            RpcService.recordLmkBackoff(applicationContext, "native child SIGKILL exit=137")
                            appendLog("[oom-latch] Child exited with code 137 (SIGKILL) — 30s cooldown & stepped cap to ${_telemetry.value.safeRamPercentOverride}%")
                        }
                        val runtimeMs = System.currentTimeMillis() - spawnStartMs
                        outJob.cancel()
                        errJob.cancel()
                        nativeProcess = null
                        // The shard is no longer served, so stop advertising its GPU/VRAM.
                        clearNativeGpuDeviceTelemetry()

                        // Seamless, zero-delay fallback to the optimized ARM NEON CPU execution path
                        val fatalCrashSignal = useGpu && exitCode > 128 && exitCode != 143 && runtimeMs < 15_000L
                        val fastVulkanCrash = useGpu && exitCode != 0 && exitCode != 143 && runtimeMs < 4000L
                        if (useGpu && (vulkanRuntimeFailureDetected.get() || fatalCrashSignal || fastVulkanCrash) && isActive) {
                            val failReason = "runtime=${runtimeMs}ms exit=$exitCode"
                            val fallbackPlan = RpcInitializer.buildImmediateNeonFallbackPlan(
                                context = applicationContext,
                                cpu = cpuInfo,
                                thermal = thermalDecision,
                                legacyHardwareMode = currentSnap.legacyHardwareMode,
                                failureReason = failReason,
                                hostIp = hostIp,
                                port = chosenPort,
                                activeBinPath = activeBin.absolutePath,
                                cacheDirPath = cacheDir.absolutePath,
                                libDir = activeBin.parentFile?.absolutePath ?: nativeDir,
                                nativeDir = nativeDir,
                                thermalThrottleThreadCap = currentSnap.thermalThrottleThreads
                            )
                            pendingImmediateFallbackPlan = fallbackPlan
                            appendLog("[vulkan-guard] Vulkan driver unstable ($failReason) — seamlessly switching (0ms) to ${fallbackPlan.selectedBackend.label}.")
                            _telemetry.update {
                                it.copy(
                                    vulkanFallbackActive = true,
                                    vulkanProbePassed = false,
                                    hasVulkan16BitStorage = false,
                                    vulkanDeviceName = "Vulkan unstable/no fp16 ($failReason) -> ${fallbackPlan.selectedBackend.label}",
                                    activeBackend = fallbackPlan.selectedBackend,
                                    loadBalancerReason = "Vulkan fault ($failReason) -> ${fallbackPlan.selectedBackend.label}"
                                )
                            }
                            restartAttempt = 0
                            // Persist an "unstable" latch keyed by device signature so future
                            // launches skip Vulkan entirely instead of re-probing (and re-crashing).
                            runCatching {
                                VulkanDriverStabilityStore.markDriverUnstable(
                                    context = applicationContext,
                                    fingerprint = VulkanDriverStabilityStore.currentDeviceFingerprint(),
                                    reason = "runtime-fault ($failReason)"
                                )
                            }
                            continue
                        }

                        val postExitState = _telemetry.value.workerState
                        if (!isActive ||
                            postExitState == WorkerRunState.THROTTLED_THERMAL ||
                            postExitState == WorkerRunState.SHEDDING_MEMORY ||
                            postExitState == WorkerRunState.STOPPED ||
                            exitCode == 143
                        ) {
                            appendLog("Native RPC server halted cleanly (state=${postExitState.name}, code $exitCode); watchdog paused.")
                            while (isActive && (_telemetry.value.workerState == WorkerRunState.THROTTLED_THERMAL || _telemetry.value.workerState == WorkerRunState.SHEDDING_MEMORY)) {
                                delay(1000L)
                            }
                            if (!isActive || _telemetry.value.workerState == WorkerRunState.STOPPED) break
                            restartAttempt = 0
                            continue
                        }
                        restartAttempt += 1
                        // Phase 3: honest Degraded state + bounded restarts. markWorkerDegraded
                        // is self-guarding (only acts on a Connected+sharing session), so a
                        // crash while chat-only, unshared, or on the legacy path is a no-op and
                        // the existing watchdog restart behaviour is preserved.
                        masterCoordinator.markWorkerDegraded("worker process crashed (attempt $restartAttempt)")
                        if (restartAttempt >= MAX_WORKER_RECONNECT_ATTEMPTS) {
                            // Phase 3 (flag-gated): instead of parking at Degraded and
                            // requiring a manual CTA, hand the worker off to the transactional
                            // supervisor for ONE defer-aware reconnect (quiesce -> teardown ->
                            // bind/re-calibrate -> register -> heartbeat). The guard fires only
                            // while the supervisor is not already driving (Idle/Degraded), so a
                            // persistently crashing worker can never loop: after the handoff the
                            // supervisor is Running and any later budget exhaustion falls through
                            // to the legacy Degraded + manual path. The supervisor's transaction
                            // owns teardown/bind/register/heartbeat, so the legacy lock-release /
                            // heartbeat-cancel is skipped on the handoff branch to avoid racing
                            // the two cleanups. Flag off (rollback) => supervisorPhase stays null
                            // and the legacy path below runs exactly as before.
                            val master = lastPairedMasterHostPort
                            val supervisorPhase =
                                if (BuildConfig.SILICA_SUPERVISOR_RECONNECT && master != null) {
                                    workerSupervisor.state.value.phase
                                } else {
                                    null
                                }
                            if (master != null &&
                                (supervisorPhase == SupervisorPhase.Idle ||
                                    supervisorPhase == SupervisorPhase.Degraded)
                            ) {
                                appendLog(
                                    "[watchdog] Restart budget exhausted ($restartAttempt attempts) - " +
                                        "handing off to the supervisor for a defer-aware transactional reconnect"
                                )
                                serviceScope.launch {
                                    workerSupervisor.handleUnexpectedStop(
                                        master,
                                        "watchdog budget exhausted after $restartAttempt attempts"
                                    )
                                }
                                break
                            }
                            appendLog(
                                "[watchdog] Restart budget exhausted ($restartAttempt attempts) - " +
                                    "staying Degraded; a manual reconnect is required"
                            )
                            // Release battery locks and stop re-registering a dead worker so the
                            // Master marks this node disconnected after its TTL instead of keeping
                            // a stale "connected" view. requestManualReconnect() restarts both.
                            releaseWorkerLocks()
                            heartbeatJob?.cancel()
                            heartbeatJob = null
                            break
                        }
                        val backoffMs = min(8000L, 1200L * restartAttempt)
                        if (RpcService.isOomKillLatched()) {
                            appendLog("[watchdog] Respawn blocked by exit-137 OOM latch — waiting out cooldown")
                            while (isActive && RpcService.isOomKillLatched()) {
                                delay(2000L)
                            }
                            continue
                        }
                        appendLog("[watchdog] Native RPC server exited (code $exitCode) — restarting in ${backoffMs}ms...")
                        delay(backoffMs)
                    } catch (e: Exception) {
                        nativeProcess = null
                        if (!isActive) break
                        appendLog("[watchdog] Native exec error: ${e.message} — retrying in 2000ms")
                        delay(2000L)
                    } finally {
                        nativeProcessPid = 0
                        runCatching {
                            if (proc?.isAlive == true) proc.destroyForcibly()
                        }
                        runCatching { secondaryCpuProcess?.destroyForcibly() }
                        secondaryCpuProcess = null
                        secondaryCpuGgmlPort = 0
                        secondaryCpuSafeCapMb = 0L
                    }
                }
            } else {
                appendLog(
                    "Native librpc_server_exec.so not packaged in APK — running embedded GGUF/v1.0.0 handshake responder on " +
                        "$hostIp:$chosenPort (${probedSnap.servedBackendLabel})"
                )
                _telemetry.update {
                    it.copy(
                        bindAddress = "$hostIp:$chosenPort",
                        workerState = if (usbOnly) WorkerRunState.RUNNING_USB else WorkerRunState.RUNNING_WIFI
                    )
                }
                updateNotification()
                try {
                    val sock = ServerSocket()
                    sock.reuseAddress = true
                    sock.bind(InetSocketAddress(hostIp, chosenPort))
                    serverSocket = sock
                    while (isActive) {
                        val client = sock.accept()
                        handleIncomingMasterConnection(client, usbOnly, clusterSecret)
                    }
                } catch (_: Exception) {
                    // Socket closed on service stop
                }
            }
        }
    }

    private fun handleIncomingMasterConnection(
        client: Socket,
        @Suppress("UNUSED_PARAMETER") usbOnly: Boolean,
        clusterSecret: String
    ) {
        serviceScope.launch {
            val snap = _telemetry.value
            val vFlags = FLAG_PLATFORM_ANDROID or
                (if (advertiseVulkanGpu(snap)) FLAG_VULKAN_FP16 else 0)
            val vStatus = if (snap.shouldShedLayers) 2 else if (snap.thermalThrottleThreads > 0) 1 else 0
            RpcHandshakeProtocol.serveIncomingMasterSocket(
                socket = client,
                clusterSecret = clusterSecret,
                capMb = snap.safeCapMb.toInt(),
                bigCoreCount = snap.bigCoreCount,
                flags = vFlags,
                status = vStatus,
                onLog = { msg -> appendLog(msg) },
                onHandshakeVerified = {
                    _telemetry.update { it.copy(handshakesCompleted = it.handshakesCompleted + 1) }
                }
            )
        }
    }

    /**
     * Builds the deterministic 32-byte GGUF / RPC v9 / v1.0.0 capability frame:
     * Bytes 0..3   : "GGUF" magic
     * Bytes 4..7   : uint32 LE RPC protocol version = 9
     * Bytes 8..15  : "v1.0.0\0\0" stock llama.cpp tag
     * Bytes 16..19 : uint32 LE safe_cap_mb (strictly <= 50% physical RAM)
     * Bytes 20..23 : uint32 LE big_core_count
     * Bytes 24..27 : uint32 LE flags (bit 0 = Vulkan, bit 1 = DotProd, bit 2 = 16KB aligned, bit 6 = Android)
     * Bytes 28..31 : uint32 LE status (0 = READY, 1 = THROTTLED, 2 = SHED_LAYERS)
     */
    fun build32ByteGgufHandshake(safeCapMb: Int, bigCores: Int): ByteArray {
        val snap = _telemetry.value
        val buf = ByteBuffer.allocate(32).order(ByteOrder.LITTLE_ENDIAN)
        buf.put("GGUF".toByteArray(StandardCharsets.US_ASCII))
        buf.putInt(9) // RPC protocol v9
        val versionBytes = "v1.0.0\u0000\u0000".toByteArray(StandardCharsets.US_ASCII)
        buf.put(versionBytes, 0, 8)
        buf.putInt(safeCapMb)
        buf.putInt(bigCores)
        var flags = FLAG_PLATFORM_ANDROID
        if (advertiseVulkanGpu(snap)) {
            flags = flags or FLAG_VULKAN_FP16
        }
        if (snap.hasDotProd) flags = flags or FLAG_ARM_DOTPROD
        if (snap.pageAlignment16KbReady) flags = flags or FLAG_ELF_16KB_ALIGNED
        if (snap.legacyHardwareMode) flags = flags or FLAG_LEGACY_HARDWARE
        if (snap.legacyGraphicsMode) flags = flags or FLAG_LEGACY_GRAPHICS
        buf.putInt(flags)
        val status = when (snap.workerState) {
            WorkerRunState.THROTTLED_THERMAL -> 1
            WorkerRunState.SHEDDING_MEMORY -> 2
            else -> 0
        }
        buf.putInt(status)
        return buf.array()
    }

    /**
     * Polls internal thermal zones (/sys/class/thermal/thermal_zone*), battery temperature,
     * ADPF thermal headroom, battery level, and /proc/meminfo every 2 seconds.
     * Applies ThermalScalingPolicy dynamically:
     * - < 40°C: elevates thread priority (nice -8), boosts performance threads, full context window, 100% load.
     * - 40..48°C: balanced scaling stepping down threads & context window smoothly.
     * - > 48°C internal heat: progressively throttles threads/priority, shrinks context window to 1024, and sheds layers.
     * - >= 52°C internal heat (or >= 45°C battery / < 15% unplugged): full layer shed & pause until cooled.
     */
    private fun startSafetyTelemetryMonitor() {
        monitorJob?.cancel()
        monitorJob = serviceScope.launch {
            while (isActive) {
                val nowMs = System.currentTimeMillis()
                val mem = HardwareProbe.readProcMemInfo()
                val bat = HardwareProbe.readBatteryAndThermal(this@RpcService)
                val am = getSystemService(Context.ACTIVITY_SERVICE) as? ActivityManager
                val mi = ActivityManager.MemoryInfo()
                val liveLowMemory = runCatching {
                    am?.getMemoryInfo(mi)
                    if (am != null) {
                        HardwareProbe.evaluateLowMemory(
                            mi.lowMemory,
                            (mi.availMem / (1024L * 1024L)),
                            (mi.totalMem / (1024L * 1024L))
                        )
                    } else false
                }.getOrDefault(false)
                val current = _telemetry.value.copy(isLowMemory = liveLowMemory)
                val workerServing = nativeProcess?.isAlive == true &&
                    (current.workerState == WorkerRunState.RUNNING_USB ||
                        current.workerState == WorkerRunState.RUNNING_WIFI)
                if (!workerServing) {
                    workerServingSinceMs = 0L
                } else if (workerServingSinceMs == 0L) {
                    workerServingSinceMs = nowMs
                } else if (nowMs - workerServingSinceMs >= LMK_BACKOFF_STABLE_RESET_MS &&
                    (current.recentLmkKill || current.lmkBackoffStepCount > 0)
                ) {
                    RpcService.clearLmkBackoff(applicationContext)
                    appendLog(
                        "[lmk-backoff] Worker stable for ${LMK_BACKOFF_STABLE_RESET_MS / 60_000} min - " +
                            "clearing LMK backoff (safe RAM cap now ${_telemetry.value.safeRamPercentOverride}%)"
                    )
                }
                val effectiveHeatC = max(bat.internalHeatCelsius, bat.tempCelsius)

                val nextSlopeCPerMin = if (!lastSampledTempC.isNaN() && lastSampledTempEpochMs > 0L) {
                    DynamicLoadBalancer.updateThermalSlopeCPerMin(
                        previousTempC = lastSampledTempC,
                        currentTempC = effectiveHeatC,
                        elapsedMs = nowMs - lastSampledTempEpochMs,
                        previousSlopeCPerMin = current.tempSlopeCPerMin
                    )
                } else {
                    0.0f
                }
                lastSampledTempC = effectiveHeatC
                lastSampledTempEpochMs = nowMs

                val activePrevThreads = if (current.thermalThrottleThreads > 0) {
                    current.thermalThrottleThreads
                } else {
                    current.bigCoreCount
                }
                val millisSinceReload = if (lastRpcReloadEpochMs > 0L) {
                    nowMs - lastRpcReloadEpochMs
                } else {
                    Long.MAX_VALUE
                }

                val decision = DynamicLoadBalancer.evaluate(
                    LoadBalanceInput(
                        internalHeatC = bat.internalHeatCelsius,
                        batteryTempC = bat.tempCelsius,
                        tempSlopeCPerMin = nextSlopeCPerMin,
                        thermalHeadroom = bat.thermalHeadroom,
                        thermalStatusLabel = bat.thermalStatusLabel,
                        availableRamMb = mem.availableMb,
                        totalRamMb = mem.totalMb,
                        lastTrimLevel = current.lastTrimLevel,
                        isLowMemory = current.isLowMemory,
                        batteryPercent = bat.levelPercent,
                        isPluggedIn = bat.isPlugged,
                        totalCores = current.totalCoreCount,
                        bigCores = current.bigCoreCount,
                        legacyHardwareMode = current.legacyHardwareMode,
                        threadOverride = current.threadOverride,
                        safeRamPercentOverride = current.safeRamPercentOverride,
                        masterAdaptiveLoadFactor = current.masterAdaptiveLoadFactor,
                        masterRecommendedContextTokens = current.masterRecommendedContextTokens,
                        masterThreadCap = current.masterThreadCap,
                        previousTier = current.thermalScalingTier,
                        previousThreads = activePrevThreads,
                        previousContextTokens = current.targetContextTokens,
                        millisSinceLastReload = millisSinceReload
                    )
                )

                var nextState = current.workerState
                var nextThermalThrottleThreads = current.thermalThrottleThreads
                var nextActiveLayers = current.activeLayersAssigned
                var nextLayerStart = current.assignedLayerStart
                var nextLayerEnd = current.assignedLayerEnd
                var nextAssignedRamMb = current.assignedRamMb
                var nextLayersShedCount = current.layersShedCount
                var triggerThermalThreadReload = false
                var triggerImmediateMasterSync = false

                if (decision.threadNicePriority != current.threadNicePriority) {
                    runCatching { AndroidProcess.setThreadPriority(decision.threadNicePriority) }
                }

                val memoryTripwire = RpcService.shouldTripMemoryWatchdog(
                    availableMb = mem.availableMb,
                    isLowMemory = liveLowMemory,
                    workerVmSwapMb = current.workerVmSwapMb,
                    hasActiveProcess = nativeProcess?.isAlive == true
                )

                if ((current.workerState == WorkerRunState.RUNNING_USB ||
                    current.workerState == WorkerRunState.RUNNING_WIFI) &&
                    (memoryTripwire || !hasResidentWorkerShard())
                ) {
                    if (memoryTripwire || decision.tier == ThermalScalingTier.SHED_LAYERS_CRITICAL) {
                        @Suppress("DEPRECATION")
                        val ramTriggeredShed = memoryTripwire || mem.availableMb < DynamicLoadBalancer.RAM_CRITICAL_TIER_MB || current.lastTrimLevel >= ComponentCallbacks2.TRIM_MEMORY_RUNNING_CRITICAL
                        nextState = if (ramTriggeredShed) WorkerRunState.SHEDDING_MEMORY else WorkerRunState.THROTTLED_THERMAL
                        nextThermalThrottleThreads = 1
                        peakPausedTempCelsius = max(effectiveHeatC, ThermalScalingPolicy.INTERNAL_THROTTLE_THRESHOLD_C)
                        cooldownStartedEpochMs = nowMs
                        appendLog("[mem-watchdog] CRITICAL SHED LAYERS (avail=${mem.availableMb}MB, lowMem=$liveLowMemory, vmSwap=${current.workerVmSwapMb}MB): ${decision.reason}. Pausing compute.")
                        _telemetry.update {
                            it.copy(
                                workerState = nextState,
                                totalRamMb = mem.totalMb,
                                availableRamMb = mem.availableMb,
                                isLowMemory = liveLowMemory,
                                workerVmRssMb = 0L,
                                workerVmSwapMb = 0L,
                                safeCapMb = decision.safeRamCapMb,
                                thermalScalingTier = decision.tier,
                                targetContextTokens = decision.contextWindowTokens,
                                loadAllocationScale = 0.0f,
                                threadNicePriority = decision.threadNicePriority,
                                shouldShedLayers = true,
                                layersShedCount = current.activeLayersAssigned,
                                tempSlopeCPerMin = nextSlopeCPerMin,
                                thermalPressureScore = decision.thermalPressureScore,
                                ramPressureScore = decision.ramPressureScore,
                                loadBalancerReason = decision.reason,
                                activeLayersAssigned = 0,
                                assignedLayerStart = -1,
                                assignedLayerEnd = -1,
                                assignedRamMb = 0L
                            )
                        }
                        pauseNativeCompute()
                        WorkerLoadController.unload(reason = if (ramTriggeredShed) "memory_watchdog_shed" else "thermal_shed", nativeRpcReady = false)
                        triggerImmediateMasterSync = true
                    } else if (!hasResidentWorkerShard()) {
                        val desiredThrottle = if (decision.loadAllocationScale < 0.99f ||
                            decision.tier != ThermalScalingTier.BOOST_COOL ||
                            decision.targetThreads != current.bigCoreCount
                        ) {
                            decision.targetThreads
                        } else {
                            0
                        }
                        val shedPlan = ThermalScalingPolicy.computeAutomaticLayerShedding(
                            currentLayers = current.activeLayersAssigned,
                            layerStart = current.assignedLayerStart,
                            layerEnd = current.assignedLayerEnd,
                            assignedRamMb = current.assignedRamMb,
                            decision = decision.toThermalScalingDecision()
                        )
                        if (shedPlan.didShed) {
                            nextActiveLayers = shedPlan.activeLayersAssigned
                            nextLayerStart = shedPlan.assignedLayerStart
                            nextLayerEnd = shedPlan.assignedLayerEnd
                            nextAssignedRamMb = shedPlan.assignedRamMb
                            nextLayersShedCount = shedPlan.layersShedCount
                            triggerImmediateMasterSync = true
                            appendLog(
                                "[load-balancer] AUTO LAYER-SHED (${"%.1f".format(effectiveHeatC)}°C > 48°C): " +
                                    "shedding ${shedPlan.layersShedCount}L (${current.activeLayersAssigned}L -> ${shedPlan.activeLayersAssigned}L)"
                            )
                        } else if (!decision.shouldShedLayers) {
                            nextLayersShedCount = 0
                        }

                        val tierChanged = decision.tier != current.thermalScalingTier
                        val ctxChanged = decision.contextWindowTokens != current.targetContextTokens
                        val loadChanged = kotlin.math.abs(decision.loadAllocationScale - current.loadAllocationScale) >= 0.05f
                        val threadsChanged = desiredThrottle != current.thermalThrottleThreads
                        val shedFlagChanged = decision.shouldShedLayers != current.shouldShedLayers

                        if (threadsChanged || ctxChanged || tierChanged || shedFlagChanged) {
                            nextThermalThrottleThreads = desiredThrottle
                            val isStepDown = decision.tier == ThermalScalingTier.THROTTLE_HOT ||
                                decision.shouldShedLayers ||
                                (desiredThrottle in 1 until current.thermalThrottleThreads)
                            if (decision.shouldReloadRpcProcess && (isStepDown || nativeProcess?.isAlive != true)) {
                                triggerThermalThreadReload = true
                            }
                            appendLog("[load-balancer] ${decision.tier.label}: ${decision.reason} (availRam=${mem.availableMb}MB, status=${bat.thermalStatusLabel}, reload=$triggerThermalThreadReload)")
                        }
                        if (tierChanged || ctxChanged || threadsChanged || loadChanged || shedFlagChanged) {
                            triggerImmediateMasterSync = true
                        }
                    }
                } else if (current.workerState == WorkerRunState.THROTTLED_THERMAL ||
                    current.workerState == WorkerRunState.SHEDDING_MEMORY
                ) {
                    val cooledSufficiently = effectiveHeatC < DynamicLoadBalancer.THERMAL_CEILING_C ||
                        effectiveHeatC <= (peakPausedTempCelsius - 4.0f)
                    val elapsed20s = (nowMs - cooldownStartedEpochMs) >= 20_000L
                    val batterySafe = (bat.levelPercent >= 15 || bat.isPlugged) && bat.tempCelsius < 43.0f
                    val headroomSafe = bat.thermalHeadroom.isNaN() || bat.thermalHeadroom < 0.85f || effectiveHeatC < DynamicLoadBalancer.THERMAL_CEILING_C
                    val ramRecovered = mem.availableMb >= 1000L && !liveLowMemory && current.workerVmSwapMb < 64L && !RpcService.isOomKillLatched() && !decision.shouldShedLayers
                    var resumeAfterRecover = false

                    if (cooledSufficiently && elapsed20s && batterySafe && headroomSafe && ramRecovered) {
                        nextState = if (current.usbLoopbackOnly) {
                            WorkerRunState.RUNNING_USB
                        } else {
                            WorkerRunState.RUNNING_WIFI
                        }
                        nextThermalThrottleThreads = decision.targetThreads
                        appendLog("[load-balancer] Recovery complete (heat=${"%.1f".format(effectiveHeatC)}°C, avail=${mem.availableMb}MB, ctx=${decision.contextWindowTokens}). Resuming RPC worker.")
                        resumeAfterRecover = true
                        triggerImmediateMasterSync = true
                    }

                    val clearedTrim = if (ramRecovered && mem.availableMb >= max(1800L, (mem.totalMb * 30L) / 100L)) 0 else current.lastTrimLevel
                    _telemetry.update {
                        it.copy(
                            totalRamMb = mem.totalMb,
                            availableRamMb = mem.availableMb,
                            isLowMemory = liveLowMemory,
                            safeCapMb = decision.safeRamCapMb,
                            swapTotalMb = mem.swapTotalMb,
                            swapFreeMb = mem.swapFreeMb,
                            ramBoostTier = mem.ramBoostTier,
                            ramBoostBonusMb = if (it.ramBoostEnabled) mem.ramBoostBonusMb else 0L,
                            batteryPercent = bat.levelPercent,
                            isPluggedIn = bat.isPlugged,
                            temperatureCelsius = bat.tempCelsius,
                            internalHeatCelsius = bat.internalHeatCelsius,
                            thermalSensorSource = bat.sensorSource,
                            thermalHeadroom = bat.thermalHeadroom,
                            thermalStatusLabel = bat.thermalStatusLabel,
                            thermalScalingTier = decision.tier,
                            targetContextTokens = decision.contextWindowTokens,
                            loadAllocationScale = decision.loadAllocationScale,
                            threadNicePriority = decision.threadNicePriority,
                            shouldShedLayers = decision.shouldShedLayers,
                            layersShedCount = if (resumeAfterRecover) 0 else it.layersShedCount,
                            thermalThrottleThreads = nextThermalThrottleThreads,
                            tempSlopeCPerMin = nextSlopeCPerMin,
                            thermalPressureScore = decision.thermalPressureScore,
                            ramPressureScore = decision.ramPressureScore,
                            loadBalancerReason = decision.reason,
                            lastTrimLevel = clearedTrim,
                            workerState = nextState
                        )
                    }
                    if (resumeAfterRecover) {
                        if (hasResidentWorkerShard()) {
                            appendLog("[load-balancer] Deferring RPC resume: resident shard is active")
                        } else {
                            lastRpcReloadEpochMs = nowMs
                            launchNativeOrEmbeddedRpcServer(current.usbLoopbackOnly, current.clusterSecret)
                        }
                    }
                    if (triggerImmediateMasterSync) {
                        val masterAddr = lastPairedMasterHostPort
                        if (!masterAddr.isNullOrBlank()) {
                            notifyMasterViaUdpOrHttp(masterAddr, current.usbLoopbackOnly)
                        }
                    }
                    updateNotification()
                    delay(2000L)
                    continue
                }

                val clearedTrimRunning = if (current.lastTrimLevel in 1..14 && mem.availableMb >= max(1800L, (mem.totalMb * 30L) / 100L)) 0 else current.lastTrimLevel
                _telemetry.update {
                    it.copy(
                        totalRamMb = mem.totalMb,
                        availableRamMb = mem.availableMb,
                        isLowMemory = liveLowMemory,
                        safeCapMb = decision.safeRamCapMb,
                        swapTotalMb = mem.swapTotalMb,
                        swapFreeMb = mem.swapFreeMb,
                        ramBoostTier = mem.ramBoostTier,
                        ramBoostBonusMb = if (it.ramBoostEnabled) mem.ramBoostBonusMb else 0L,
                        batteryPercent = bat.levelPercent,
                        isPluggedIn = bat.isPlugged,
                        temperatureCelsius = bat.tempCelsius,
                        internalHeatCelsius = bat.internalHeatCelsius,
                        thermalSensorSource = bat.sensorSource,
                        thermalHeadroom = bat.thermalHeadroom,
                        thermalStatusLabel = bat.thermalStatusLabel,
                        thermalScalingTier = decision.tier,
                        targetContextTokens = decision.contextWindowTokens,
                        loadAllocationScale = decision.loadAllocationScale,
                        threadNicePriority = decision.threadNicePriority,
                        shouldShedLayers = decision.shouldShedLayers,
                        layersShedCount = nextLayersShedCount,
                        activeLayersAssigned = nextActiveLayers,
                        assignedLayerStart = nextLayerStart,
                        assignedLayerEnd = nextLayerEnd,
                        assignedRamMb = nextAssignedRamMb,
                        thermalThrottleThreads = nextThermalThrottleThreads,
                        tempSlopeCPerMin = nextSlopeCPerMin,
                        thermalPressureScore = decision.thermalPressureScore,
                        ramPressureScore = decision.ramPressureScore,
                        loadBalancerReason = decision.reason,
                        lastTrimLevel = clearedTrimRunning,
                        workerState = nextState
                    )
                }
                if (triggerThermalThreadReload) {
                    if (hasResidentWorkerShard()) {
                        appendLog("[load-balancer] Deferring RPC reload: resident shard is active")
                    } else {
                        lastRpcReloadEpochMs = nowMs
                        launchNativeOrEmbeddedRpcServer(current.usbLoopbackOnly, current.clusterSecret)
                    }
                }
                if (triggerImmediateMasterSync) {
                    val masterAddr = lastPairedMasterHostPort
                    if (!masterAddr.isNullOrBlank()) {
                        notifyMasterViaUdpOrHttp(masterAddr, current.usbLoopbackOnly)
                    }
                }
                updateNotification()
                delay(2000L)
            }
        }
    }

    /**
     * ComponentCallbacks2.onTrimMemory hook:
     * When Android signals TRIM_MEMORY_RUNNING_CRITICAL (15) or TRIM_MEMORY_COMPLETE (80),
     * immediately emit an emergency SHED_LAYERS frame to the Master and halt native execution
     * before Android's low-memory killer daemon (lmkd) terminates the process.
     */
    @Suppress("DEPRECATION")
    override fun onTrimMemory(level: Int) {
        super.onTrimMemory(level)
        if (level != ComponentCallbacks2.TRIM_MEMORY_UI_HIDDEN) {
            _telemetry.update { it.copy(lastTrimLevel = level) }
        }
        // Phase 2.6c: check ActivityManager lowMemory flag and update telemetry.
        runCatching {
            val am = getSystemService(Context.ACTIVITY_SERVICE) as? android.app.ActivityManager
            val mi = android.app.ActivityManager.MemoryInfo()
            am?.getMemoryInfo(mi)
            val low = HardwareProbe.evaluateLowMemory(
                mi.lowMemory,
                (mi.availMem / (1024L * 1024L)),
                (mi.totalMem / (1024L * 1024L))
            )
            _telemetry.update { it.copy(isLowMemory = low) }
        }
        @Suppress("DEPRECATION")
        if (level == ComponentCallbacks2.TRIM_MEMORY_RUNNING_CRITICAL ||
            level >= ComponentCallbacks2.TRIM_MEMORY_COMPLETE
        ) {
            appendLog("CRITICAL onTrimMemory(level=$level) -> Sending emergency SHED_LAYERS frame & stopping librpc_server_exec.so before lmkd kill!")
            sendEmergencyShedLayersFrame()
            pauseNativeCompute()
            com.example.ui.silica.NativeStandaloneBridge.releaseSafely()
            _telemetry.update {
                it.copy(
                    workerState = WorkerRunState.SHEDDING_MEMORY,
                    activeLayersAssigned = 0
                )
            }
            updateNotification()
        }
    }

    private fun sendEmergencyShedLayersFrame() {
        // Updates active state so any Master health poll receives status=2 (SHED_LAYERS)
        _telemetry.update {
            it.copy(
                workerState = WorkerRunState.SHEDDING_MEMORY,
                activeLayersAssigned = 0
            )
        }
    }

    private fun pauseNativeCompute() {
        runCatching { nativeProcess?.destroy() }
        nativeProcess = null
    }

    /**
     * Step 1: Broadcasts `CLUSTERD_DISCOVER` on UDP :50050 across LAN (`255.255.255.255`),
     *         Android Emulator host (`10.0.2.2`), and USB loopback (`127.0.0.1`) to find a
     *         Windows or Linux Master without triggering an early TCP probe race condition.
     * Step 2: Binds this Android worker's TCP :50055 listener with the discovered secret.
     * Step 3: Registers with the Master via both UDP `CLUSTERD_REGISTER:50055` and HTTP
     *         `POST /api/nodes/add` fallback so the Master's handshake succeeds immediately.
     */
    private fun autoDetectMasterNode(forceWifi: Boolean = false) {
        _telemetry.update { it.copy(isScanningMaster = true) }
        appendLog(
            if (forceWifi) "Auto-Detecting Master Node on Wi-Fi LAN (UDP :50050 + HTTP /24 beacon)..."
            else "Auto-Detecting Master Node on Wi-Fi LAN (UDP :50050 + HTTP /24 beacon) & USB ADB..."
        )

        serviceScope.launch {
            val prevMaster = lastPairedMasterHostPort?.takeIf { it.isNotBlank() && !it.startsWith("127.0.0.1") }
            val rememberedDeferred = prevMaster?.let { master ->
                async { probeSingleBeacon(master) }
            }
            val loopbackDeferred = if (!forceWifi) {
                async { probeLoopbackMaster() }
            } else {
                null
            }
            val udpDeferred = async { discoverMasterViaUdp() }

            val rememberedHit = rememberedDeferred?.await()
            val loopbackHit = loopbackDeferred?.await()
            val udpHit = udpDeferred.await()

            // A provisioned ADB tunnel is the most direct path; a remembered LAN
            // master is next; UDP discovery only fills the gaps.
            val preferred = loopbackHit ?: rememberedHit ?: udpHit
            var discoveredMaster = preferred?.hostPort
            var discoveredSecret = preferred?.secret?.takeIf { it.isNotBlank() }
                ?: _telemetry.value.clusterSecret
            var discoveredAuthRequired = preferred?.authRequired ?: true
            var useUsb = preferred?.hostPort?.startsWith("127.0.0.1") ?: !forceWifi

            if (preferred != null && loopbackHit != null) {
                appendLog("Preferring ADB loopback master at ${preferred.hostPort}")
            }

            if (discoveredMaster == null) {
                val beaconHit = probeSubnetHttpBeaconFallback()
                if (beaconHit != null) {
                    discoveredMaster = beaconHit.hostPort
                    if (beaconHit.secret.isNotBlank()) discoveredSecret = beaconHit.secret
                    discoveredAuthRequired = beaconHit.authRequired
                    useUsb = beaconHit.hostPort.startsWith("127.0.0.1")
                    appendLog("Found Master via HTTP /api/cluster/beacon fallback at ${beaconHit.hostPort}")
                }
            }

            if (discoveredMaster != null) {
                val master = discoveredMaster
                lastPairedMasterHostPort = master
                if (!discoveredAuthRequired && !hasExplicitSessionApiToken) {
                    pairedApiToken = null
                }
                persistClusterSecret(discoveredSecret)
                savePairingPrefs(master, pairedApiToken, useUsb)
                _telemetry.update {
                    it.copy(
                        isScanningMaster = false,
                        pairedMasterAddress = "$master (Auto-Detected)",
                        clusterSecret = discoveredSecret,
                        usbLoopbackOnly = useUsb,
                        bindAddress = "0.0.0.0:${effectiveRpcPort()}",
                        pairingQrPayload = "clusterd://pair?master=$master&rpc=${effectiveRpcPort()}"
                    )
                }
                appendLog("Auto-Detected Master at $master! Binding TCP :${effectiveRpcPort()} before registering.")
                startWorkerPipeline(usbOnly = useUsb, clusterSecret = discoveredSecret)
                delay(200L)
                notifyMasterViaUdpOrHttp(master, useUsb)
                startMasterHeartbeatLoop(master, useUsb)
            } else if (headlessProvisioning) {
                // Explicit ADB/headless provisioning may start before its Master is
                // reachable. Preserve the legacy loopback-ready behavior only there.
                lastPairedMasterHostPort = "127.0.0.1:3000"
                _telemetry.update {
                    it.copy(
                        isScanningMaster = false,
                        pairedMasterAddress = "USB ADB Tunnel (:50055 Ready)",
                        usbLoopbackOnly = true,
                        bindAddress = "0.0.0.0:${effectiveRpcPort()}"
                    )
                }
                appendLog("Headless provisioning ready on USB ADB Tunnel & Wi-Fi LAN (:50055).")
                persistClusterSecret(discoveredSecret)
                startWorkerPipeline(usbOnly = true, clusterSecret = discoveredSecret)
                delay(200L)
                notifyMasterViaUdpOrHttp("127.0.0.1:3000", true)
                startMasterHeartbeatLoop("127.0.0.1:3000", true)
            } else {
                _telemetry.update {
                    it.copy(
                        isScanningMaster = false,
                        pairedMasterAddress = "No Master Found",
                        usbLoopbackOnly = !forceWifi && _telemetry.value.usbLoopbackOnly,
                        bindAddress = "0.0.0.0:${effectiveRpcPort()}"
                    )
                }
                appendLog(
                    if (forceWifi) "No Master found on Wi-Fi LAN. Verify the phone and PC share a subnet, or scan the desktop QR."
                    else "No Master found. The worker stays stopped; retry or scan the desktop QR."
                )
            }
        }
    }

    private suspend fun discoverMasterViaUdp(): BeaconHit? =
        masterDiscovery.discoverViaUdp()?.toBeaconHit()

    private data class BeaconHit(
        val hostPort: String,
        val secret: String,
        val authRequired: Boolean
    )

    private fun MasterCandidate.toBeaconHit(): BeaconHit = BeaconHit(
        hostPort = hostPort,
        // Network discovery never trusts a cluster secret: clusterd does not
        // broadcast it, and callers fall back to the configured secret.
        secret = "",
        authRequired = authRequired,
    )

    private suspend fun probeLoopbackMaster(): BeaconHit? =
        masterDiscovery.probeLoopback()?.toBeaconHit()

    private suspend fun probeSingleBeacon(hostPort: String): BeaconHit? =
        masterDiscovery.probeHost(hostPort, MasterCandidateSource.REMEMBERED)?.toBeaconHit()

    private suspend fun probeSubnetHttpBeaconFallback(): BeaconHit? =
        masterDiscovery.sweepSubnet(discoveryPolicy, System.currentTimeMillis())?.toBeaconHit()

    private fun startCacheMaintenanceJob() {
        cacheMaintenanceJob?.cancel()
        cachedTensorStats = null
        cacheMaintenanceJob = serviceScope.launch(Dispatchers.IO) {
            while (isActive) {
                runCatching {
                    val result = TensorCacheManager.enforceEvictionPolicy(
                        context = applicationContext,
                        trigger = EvictionTrigger.PERIODIC_CHECK
                    )
                    if (result.evictedShardCount > 0) {
                        result.event?.summary?.let { summary ->
                            logEngineEvent("[CACHE-LRU] $summary")
                        }
                    }
                    cachedTensorStats = TensorCacheManager.getStats(
                        context = applicationContext,
                        enabled = true
                    )
                }.onFailure { error ->
                    appendLog("Cache maintenance failed -> ${error::class.simpleName}: ${error.message}")
                }
                delay(30_000L)
            }
        }
    }

    private fun startMasterHeartbeatLoop(masterHostPort: String, isUsb: Boolean) {
        heartbeatJob?.cancel()
        heartbeatJob = serviceScope.launch {
            while (isActive) {
                // Keep a wide margin under the master's 75s worker TTL (25s reconnecting threshold).
                delay(5000L)
                notifyMasterViaUdpOrHttp(masterHostPort, isUsb)
            }
        }
    }

    private fun unregisterFromMasterAsync() {
        val master = lastPairedMasterHostPort ?: "127.0.0.1:3000"
        val host = master.substringBefore(":")
        val httpPort = master.substringAfter(":", "3000").toIntOrNull() ?: 3000
        val workerId = buildDeviceWorkerId()
        val payload = org.json.JSONObject().apply {
            put("id", workerId)
        }.toString().toByteArray(StandardCharsets.UTF_8)

        Thread {
            val urls = listOf(
                "http://$host:$httpPort/api/cluster/nodes/unregister",
                "http://127.0.0.1:3000/api/cluster/nodes/unregister"
            ).distinct()
            for (u in urls) {
                val ok = runCatching {
                    val conn = (java.net.URL(u).openConnection() as java.net.HttpURLConnection).apply {
                        requestMethod = "POST"
                        connectTimeout = 800
                        readTimeout = 800
                        doOutput = true
                        setRequestProperty("Content-Type", "application/json")
                        pairedApiToken?.takeIf { it.isNotBlank() }?.let { tok ->
                            setRequestProperty("Authorization", "Bearer $tok")
                        }
                    }
                    try {
                        conn.outputStream.use { it.write(payload) }
                        conn.responseCode in 200..299
                    } finally {
                        conn.disconnect()
                    }
                }.getOrDefault(false)
                if (ok) break
            }
        }.start()
    }

    internal fun notifyMasterViaUdpOrHttp(masterHostPort: String, isUsb: Boolean = false) {
        if (!registerInFlight.compareAndSet(false, true)) return
        serviceScope.launch {
          try {
            val host = masterHostPort.substringBefore(":")
            val httpPort = masterHostPort.substringAfter(":", "3000").toIntOrNull() ?: 3000

            val activePort = _telemetry.value.bindAddress.substringAfter(":", "50055").toIntOrNull() ?: 50055

            // 1. Send UDP registration beacon to Master :50050 with exact chosen port
            runCatching {
                java.net.DatagramSocket().use { udp ->
                    val msg = "CLUSTERD_REGISTER:$activePort".toByteArray(StandardCharsets.UTF_8)
                    val pkt = java.net.DatagramPacket(
                        msg,
                        msg.size,
                        java.net.InetAddress.getByName(host),
                        50050
                    )
                    udp.send(pkt)
                }
            }

            // 2. HTTP POST registration/heartbeat with real hardware telemetry, exact rpcPort, and flash tensor cache stats
            runCatching {
                val (lanAdvertiseIp, detectedLinkType) = if (host == "127.0.0.1") {
                    "127.0.0.1" to "USB-C Tunnel"
                } else {
                    resolveTieredInterfaceAddress(usbOnly = isUsb, targetHost = host)
                }
                val curTel = _telemetry.value
                val isNativeRpcRunning = nativeProcess != null && runCatching {
                    nativeProcess?.isAlive == true
                }.getOrDefault(false)
                val ggmlPort = effectiveRpcPort() + 1000
                val ggmlReady = !forceEmbeddedRpc && BuildConfig.SILICA_GGML_RPC &&
                    File(TensorCacheManager.getCacheDir(applicationContext), "ggml_rpc_ready_$ggmlPort").exists()
                ggmlRpcOpcodeReady = isNativeRpcRunning && ggmlReady
                ggmlRpcPort = if (ggmlRpcOpcodeReady) ggmlPort else 0
                // Cache eviction has its own service-owned 30s maintenance loop. The
                // 5s heartbeat only consumes the latest snapshot to stay network-bound.
                val cacheStats = cachedTensorStats ?: TensorCacheManager.getStats(
                    context = applicationContext,
                    enabled = true
                ).also { cachedTensorStats = it }

                // Probe-verified Vulkan is not enough: advertise the GPU, its backend label
                // and its VRAM pool only once the native process reports a live GPU device.
                val vkReady = advertiseVulkanGpu(curTel) &&
                    curTel.thermalScalingTier != ThermalScalingTier.THROTTLE_HOT &&
                    curTel.thermalScalingTier != ThermalScalingTier.SHED_LAYERS_CRITICAL
                if (measuredMemBwGbps <= 0.0) {
                    measuredMemBwGbps = HardwareProbe.measureMemoryBandwidthGbps()
                }
                if (!diskReadProbeAttempted) {
                    diskReadProbeAttempted = true
                    val estimate = HardwareProbe.measureStorageReadEstimate(
                        TensorCacheManager.getCacheDir(applicationContext)
                    )
                    measuredDiskReadSeqMbps = estimate?.sequentialMbps
                    measuredDiskReadRndMbps = estimate?.randomMbps
                }
                val computeScale = curTel.calibration.performanceScore
                    .coerceIn(10, 100)
                    .toDouble() / 100.0
                val storageStats = StatFs(applicationContext.filesDir.path)
                val nativeRpcOpcodeReady = isNativeRpcRunning &&
                    BuildConfig.SILICA_GGML_RPC &&
                    ggmlRpcOpcodeReady &&
                    !forceEmbeddedRpc
                val secCpuReady = !isUsb && lanAdvertiseIp != "127.0.0.1" &&
                    secondaryCpuProcess?.isAlive == true &&
                    secondaryCpuGgmlPort in 1..65535 &&
                    File(TensorCacheManager.getCacheDir(applicationContext), "ggml_rpc_ready_$secondaryCpuGgmlPort").exists()
                val ctrlPort = controlServerSocket
                    ?.takeIf { !it.isClosed }
                    ?.localPort
                    ?.takeIf { it > 0 }
                    ?: 0
                val diskMb = cacheStats.cachedBytes / (1024.0 * 1024.0)
                val curLs = WorkerLoadController.recordDiskManifest(
                    modelId = lastResidency?.modelHash ?: "",
                    layerStart = lastResidency?.layerStart ?: -1,
                    layerEnd = lastResidency?.layerEnd ?: -1,
                    diskCacheMb = diskMb,
                    nativeRpcReady = nativeRpcOpcodeReady
                )
                syncWorkerVerificationTelemetry(curLs)
                val verificationStatus = curLs.verificationStatus ?: if (curLs.phase == "ready" && curLs.residentLayersVerified) {
                    "verified"
                } else if (curLs.phase == "failed") {
                    "failed"
                } else {
                    "unverified"
                }
                val jsonPayload = org.json.JSONObject(
                    AndroidRegisterPayloadInputs(
                        workerId = buildDeviceWorkerId(),
                        label = "${curTel.deviceModel.trim()} · ${shortIdentityTag()}",
                        ip = lanAdvertiseIp,
                        rpcPort = activePort,
                        linkType = detectedLinkType,
                        totalRamMb = curTel.totalRamMb,
                        availableRamMb = curTel.availableRamMb,
                        safeCapMb = curTel.safeCapMb,
                        safeRamPercentOverride = DynamicLoadBalancer.effectiveSafeRamPercent(curTel.safeRamPercentOverride),
                        bigCores = curTel.bigCoreCount,
                        targetThreads = if (curTel.thermalThrottleThreads > 0) curTel.thermalThrottleThreads else curTel.bigCoreCount,
                        tempC = max(curTel.temperatureCelsius, curTel.internalHeatCelsius).toDouble(),
                        batteryTempC = curTel.temperatureCelsius.toDouble(),
                        internalTempC = curTel.internalHeatCelsius.toDouble(),
                        tempSlopeCPerMin = curTel.tempSlopeCPerMin.toDouble(),
                        thermalHeadroom = if (curTel.thermalHeadroom.isNaN()) 0.25 else curTel.thermalHeadroom.toDouble(),
                        thermalStatusLabel = curTel.thermalStatusLabel,
                        thermalPressureScore = curTel.thermalPressureScore.toDouble(),
                        ramPressureScore = curTel.ramPressureScore.toDouble(),
                        thermalSensorSource = curTel.thermalSensorSource,
                        thermalTier = curTel.thermalScalingTier.policyCode,
                        loadAllocationScale = curTel.loadAllocationScale.toDouble(),
                        recommendedContextTokens = curTel.targetContextTokens,
                        threadNicePriority = curTel.threadNicePriority,
                        shedLayers = curTel.shouldShedLayers || curTel.thermalScalingTier == ThermalScalingTier.THROTTLE_HOT || curTel.thermalScalingTier == ThermalScalingTier.SHED_LAYERS_CRITICAL,
                        layersShedCount = curTel.layersShedCount,
                        computeTflops = computeScale * if (vkReady) 8.0 else 3.0,
                        memBwGbps = measuredMemBwGbps,
                        calibrationScore = curTel.calibration.performanceScore,
                        storageTotalMb = storageStats.totalBytes / (1024L * 1024L),
                        storageFreeMb = storageStats.availableBytes / (1024L * 1024L),
                        diskReadSeqMbps = measuredDiskReadSeqMbps,
                        diskReadRndMbps = measuredDiskReadRndMbps,
                        cpuUsagePct = HardwareProbe.readCpuUsagePct(),
                        gpuUsagePct = 0.0,
                        backendType = if (vkReady) "Vulkan0 (${curTel.activeBackend.label})" else curTel.servedBackendLabel,
                        vramTotalMb = if (vkReady) curTel.totalRamMb.toDouble() else 0.0,
                        vramFreeMb = if (vkReady) curTel.availableRamMb.toDouble() else 0.0,
                        nativeRpcReady = nativeRpcOpcodeReady,
                        ggmlRpcOpcodeReady = nativeRpcOpcodeReady,
                        ggmlRpcPort = if (nativeRpcOpcodeReady) ggmlRpcPort else null,
                        swapTotalMb = curTel.swapTotalMb.toDouble(),
                        swapFreeMb = curTel.swapFreeMb.toDouble(),
                        ramBoostBonusMb = if (curTel.ramBoostEnabled) curTel.ramBoostBonusMb.toDouble() else 0.0,
                        ramBoostEnabled = curTel.ramBoostEnabled,
                        ramBoostTier = curTel.ramBoostTier,
                        secondaryCpuRpcPort = if (secCpuReady) secondaryCpuGgmlPort else null,
                        secondaryCpuSafeCapMb = if (secCpuReady) secondaryCpuSafeCapMb.toDouble() else null,
                        vulkanSupported = vkReady,
                        vulkan16BitStorage = vkReady,
                        vulkanApiVersion = if (vkReady) curTel.vulkanApiVersion else "None",
                        activeBackend = if (vkReady) curTel.activeBackend.label else ComputeBackend.ARM_V8_0_NEON.label,
                        cachedBytes = cacheStats.cachedBytes,
                        cachedShards = cacheStats.layerCount,
                        cacheHits = cacheStats.hitCount.toLong(),
                        cacheStatus = cacheStats.statusLabel,
                        assignmentEpochAck = lastAppliedAssignmentEpoch,
                        cacheCapability = if (nativeRpcOpcodeReady) "resident_rpc" else "manifest_only",
                        controlPort = if (ctrlPort in 1..65535) ctrlPort else null,
                        workerLoadPhase = curLs.phase,
                        verificationStatus = verificationStatus,
                        loadState = WorkerLoadController.toJson(curLs),
                        cachedLayerStart = lastResidency?.layerStart,
                        cachedLayerEnd = lastResidency?.layerEnd,
                        cachedLayersAllPresent = lastResidency?.allCached,
                        workerVmSwapMb = curTel.workerVmSwapMb.toDouble(),
                        recentLmkKill = curTel.recentLmkKill
                    ).toMap()
                )

                val registerUrl = if (isUsb || host == "127.0.0.1") {
                    "http://127.0.0.1:$httpPort/api/cluster/nodes/register"
                } else {
                    "http://$host:$httpPort/api/cluster/nodes/register"
                }
                val targetUrls = listOf(registerUrl)

                for (u in targetUrls) {
                    val loopbackTarget = u.startsWith("http://127.0.0.1")
                    val payloadIp = if (loopbackTarget) "127.0.0.1" else lanAdvertiseIp
                    jsonPayload.put("ip", payloadIp)
                    jsonPayload.put("addr", "$payloadIp:$activePort")
                    jsonPayload.put("linkType", if (loopbackTarget) "USB-C Tunnel" else detectedLinkType)
                    val ok = runCatching {
                        val postRes = MasterRegistrationLoop.postJsonRegister(
                            registerUrl = u,
                            payloadJson = jsonPayload.toString(),
                            bearerToken = pairedApiToken
                        )
                        if (postRes.isSuccess) {
                            val respBody = postRes.body
                            if (respBody.isNotBlank()) {
                                runCatching {
                                    val json = org.json.JSONObject(respBody)
                                    val assignmentEpoch = json.optLong(AndroidRegisterReplyContract.ASSIGNMENT_EPOCH, -1L)
                                    val assignedLayers = json.optInt(AndroidRegisterReplyContract.ASSIGNED_LAYERS, -1)
                                    val layerStart = json.optInt(AndroidRegisterReplyContract.LAYER_START, -1)
                                    val layerEnd = json.optInt(AndroidRegisterReplyContract.LAYER_END, -1)
                                    val allocatedMb = json.optLong(AndroidRegisterReplyContract.ALLOCATED_MB, 0L)
                                    val epochChanged = assignmentEpoch < 0L || assignmentEpoch != lastAppliedAssignmentEpoch
                                    if (assignedLayers >= 0 && epochChanged) {
                                        syncAssignedLayersFromMaster(
                                            layers = assignedLayers,
                                            layerStart = layerStart,
                                            layerEnd = layerEnd,
                                            allocatedMb = allocatedMb
                                        )
                                        lastAppliedAssignmentEpoch = assignmentEpoch
                                        val cacheKey = "${curTel.deviceModel.trim()}:$assignedLayers:$layerStart:$layerEnd"
                                        val capability = if (isNativeRpcRunning) "resident_rpc" else "manifest_only"
                                        lastResidency = TensorCacheManager.resolveResidency(
                                            applicationContext,
                                            cacheKey,
                                            layerStart,
                                            layerEnd,
                                            assignmentEpoch,
                                            capability
                                        )
                                        TensorCacheManager.writeResidencyManifest(applicationContext, lastResidency!!)
                                    }
                                    val recCfg = json.optJSONObject(AndroidRegisterReplyContract.RECOMMENDED_CONFIG)
                                        // Master advice is re-applied only when the assignment epoch
                                        // advances; otherwise a noisy advice delta can restart the RPC
                                        // process mid-session and break the worker's registered port.
                                        if (recCfg != null && epochChanged) {
                                            val recThreads = recCfg.optInt(AndroidRegisterReplyContract.RECOMMENDED_THREADS, 0)
                                            val recRamPct = recCfg.optInt(AndroidRegisterReplyContract.RECOMMENDED_SAFE_RAM_PCT, 0)
                                            val recCtx = recCfg.optInt(AndroidRegisterReplyContract.RECOMMENDED_CONTEXT_TOKENS, 0)
                                            val concurrencyCapped = recCfg.optBoolean(AndroidRegisterReplyContract.CONCURRENCY_CAPPED, false)
                                            val concurrencyCap = recCfg.optInt(AndroidRegisterReplyContract.CONCURRENCY_CAP, 0)
                                            val adaptiveLoadFactor = recCfg.optDouble(AndroidRegisterReplyContract.ADAPTIVE_LOAD_FACTOR, 1.0).toFloat().coerceIn(0.0f, 1.0f)
                                            val thermalPolicy = recCfg.optString(AndroidRegisterReplyContract.THERMAL_POLICY, "performance")
                                            val curState = _telemetry.value
                                            val safePct = if (recRamPct in DynamicLoadBalancer.SAFE_RAM_PERCENT_MIN..DynamicLoadBalancer.SAFE_RAM_PERCENT_MAX) recRamPct else DynamicLoadBalancer.effectiveSafeRamPercent(curState.safeRamPercentOverride)
                                            val masterCapThreads = when {
                                                concurrencyCapped && concurrencyCap in 1..max(1, curState.totalCoreCount) -> concurrencyCap
                                                thermalPolicy == "cooldown" -> 2
                                                recThreads in 1..max(1, curState.totalCoreCount) -> recThreads
                                                else -> 0
                                            }
                                            val masterCtx = if (recCtx in 512..8192) recCtx else 0
                                            val activePrevThreads = if (curState.thermalThrottleThreads > 0) curState.thermalThrottleThreads else curState.bigCoreCount
                                            val millisSinceReload = if (lastRpcReloadEpochMs > 0L) System.currentTimeMillis() - lastRpcReloadEpochMs else Long.MAX_VALUE

                                            val reconciled = DynamicLoadBalancer.evaluate(
                                                LoadBalanceInput(
                                                    internalHeatC = curState.internalHeatCelsius,
                                                    batteryTempC = curState.temperatureCelsius,
                                                    tempSlopeCPerMin = curState.tempSlopeCPerMin,
                                                    thermalHeadroom = curState.thermalHeadroom,
                                                    thermalStatusLabel = curState.thermalStatusLabel,
                                                    availableRamMb = curState.availableRamMb,
                                                    totalRamMb = curState.totalRamMb,
                                                    lastTrimLevel = curState.lastTrimLevel,
                                                    batteryPercent = curState.batteryPercent,
                                                    isPluggedIn = curState.isPluggedIn,
                                                    totalCores = curState.totalCoreCount,
                                                    bigCores = curState.bigCoreCount,
                                                    legacyHardwareMode = curState.legacyHardwareMode,
                                                    threadOverride = curState.threadOverride,
                                                    safeRamPercentOverride = safePct,
                                                    masterAdaptiveLoadFactor = adaptiveLoadFactor,
                                                    masterRecommendedContextTokens = masterCtx,
                                                    masterThreadCap = masterCapThreads,
                                                    previousTier = curState.thermalScalingTier,
                                                    previousThreads = activePrevThreads,
                                                    previousContextTokens = curState.targetContextTokens,
                                                    millisSinceLastReload = millisSinceReload
                                                )
                                            )

                                            val changedMasterBounds = kotlin.math.abs(adaptiveLoadFactor - curState.masterAdaptiveLoadFactor) >= 0.05f ||
                                                masterCapThreads != curState.masterThreadCap ||
                                                masterCtx != curState.masterRecommendedContextTokens ||
                                                safePct != curState.safeRamPercentOverride

                                            if (changedMasterBounds || reconciled.shouldReloadRpcProcess) {
                                                if (reconciled.threadNicePriority != curState.threadNicePriority) {
                                                    runCatching { AndroidProcess.setThreadPriority(reconciled.threadNicePriority) }
                                                }
                                                _telemetry.update { st ->
                                                    val shedPlan = ThermalScalingPolicy.computeAutomaticLayerShedding(
                                                        currentLayers = st.activeLayersAssigned,
                                                        layerStart = st.assignedLayerStart,
                                                        layerEnd = st.assignedLayerEnd,
                                                        assignedRamMb = st.assignedRamMb,
                                                        decision = reconciled.toThermalScalingDecision()
                                                    )
                                                    st.copy(
                                                        safeRamPercentOverride = safePct,
                                                        masterAdaptiveLoadFactor = adaptiveLoadFactor,
                                                        masterRecommendedContextTokens = masterCtx,
                                                        masterThreadCap = masterCapThreads,
                                                        thermalScalingTier = reconciled.tier,
                                                        thermalThrottleThreads = reconciled.targetThreads,
                                                        targetContextTokens = reconciled.contextWindowTokens,
                                                        safeCapMb = reconciled.safeRamCapMb,
                                                        loadAllocationScale = reconciled.loadAllocationScale,
                                                        threadNicePriority = reconciled.threadNicePriority,
                                                        shouldShedLayers = reconciled.shouldShedLayers,
                                                        layersShedCount = if (shedPlan.didShed) shedPlan.layersShedCount else st.layersShedCount,
                                                        activeLayersAssigned = if (shedPlan.didShed) shedPlan.activeLayersAssigned else st.activeLayersAssigned,
                                                        assignedLayerStart = if (shedPlan.didShed) shedPlan.assignedLayerStart else st.assignedLayerStart,
                                                        assignedLayerEnd = if (shedPlan.didShed) shedPlan.assignedLayerEnd else st.assignedLayerEnd,
                                                        assignedRamMb = if (shedPlan.didShed) shedPlan.assignedRamMb else st.assignedRamMb,
                                                        thermalPressureScore = reconciled.thermalPressureScore,
                                                        ramPressureScore = reconciled.ramPressureScore,
                                                        loadBalancerReason = reconciled.reason
                                                    )
                                                }
                                                val threadsActuallyChanged = reconciled.targetThreads != activePrevThreads
                                                val isStepDown = reconciled.tier == ThermalScalingTier.THROTTLE_HOT ||
                                                    reconciled.shouldShedLayers ||
                                                    reconciled.targetThreads < activePrevThreads
                                                if (reconciled.shouldReloadRpcProcess &&
                                                    threadsActuallyChanged &&
                                                    (isStepDown || nativeProcess?.isAlive != true) &&
                                                    (curState.workerState == WorkerRunState.RUNNING_USB || curState.workerState == WorkerRunState.RUNNING_WIFI)
                                                ) {
                                                    if (hasResidentWorkerShard()) {
                                                        appendLog("[load-balancer] Deferring master-sync RPC reload: resident shard is active")
                                                    } else {
                                                        appendLog("[load-balancer] Master sync (ALF=${"%.2f".format(adaptiveLoadFactor)}, cap=${masterCapThreads}, ctx=${reconciled.contextWindowTokens}, threads=${reconciled.targetThreads}) -> reloading RPC worker.")
                                                        lastRpcReloadEpochMs = System.currentTimeMillis()
                                                        launchNativeOrEmbeddedRpcServer(curState.usbLoopbackOnly, curState.clusterSecret)
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            true
                        } else {
                            if (postRes.statusCode == 401) {
                                appendLog("Master returned 401 Unauthorized — enter CLUSTER_API_TOKEN via QR or Pair dialog.")
                                _telemetry.update {
                                    it.copy(pairedMasterAddress = "$host:$httpPort (Token Required)")
                                }
                            }
                            false
                        }
                    }
                        .onFailure { appendLog("Master sync error -> ${it::class.simpleName}: ${it.message}") }
                        .getOrDefault(false)
                    if (ok) break
                }
            }.onFailure { appendLog("notify payload error -> ${it::class.simpleName}: ${it.message}") }
          } finally {
            registerInFlight.set(false)
          }
        }
    }

    override suspend fun startWorker(
        session: MasterSession,
        clusterSecret: String,
    ): WorkerStartResult {
        val usbOnly = session.linkKind == MasterLinkKind.USB_LOOPBACK ||
            MasterSessionStore.isLoopbackHostPort(session.masterHostPort)
        if (!usbOnly && !MasterSessionStore.isUsableClusterSecret(clusterSecret)) {
            appendLog("Refusing to share worker over LAN without a secure cluster secret")
            return WorkerStartResult.Failed("Secure cluster secret required for LAN sharing")
        }
        return try {
            withContext(Dispatchers.Main.immediate) {
                val token = session.apiToken?.trim()?.takeIf { it.isNotEmpty() }
                pairedApiToken = token
                hasExplicitSessionApiToken = token != null
                lastPairedMasterHostPort = session.masterHostPort
                savePairingPrefs(session.masterHostPort, token, usbOnly)
                _telemetry.update {
                    it.copy(
                        pairedMasterAddress = session.masterHostPort,
                        clusterSecret = clusterSecret,
                        usbLoopbackOnly = usbOnly,
                        bindAddress = "${if (usbOnly) "127.0.0.1" else "0.0.0.0"}:${effectiveRpcPort()}"
                    )
                }
                startForegroundSafely()
            }
            if (BuildConfig.SILICA_SUPERVISOR_RECONNECT) {
                // Option B: the supervisor owns the share lifecycle, but the start is
                // NON-BLOCKING. startShared (quiesce -> teardown -> bind -> register ->
                // heartbeat, waiting for readiness) runs on serviceScope so the
                // coordinator mutex is never held across the ~90s bind wait. startWorker
                // returns Started immediately and sharing is set optimistically (legacy
                // timing); a failed start is reconciled async via markShareStartFailed,
                // which drops back to Connected(sharing=false). Crash recovery / manual
                // reconnect of an already-running worker still route through the
                // supervisor + watchdog unchanged.
                val master = session.masterHostPort
                serviceScope.launch {
                    val started = workerSupervisor.startShared(master)
                    if (!started) {
                        val reason = workerSupervisor.state.value.detail
                            ?: "supervisor could not bring the worker runtime to Running"
                        appendLog("Worker runtime start failed for $master: $reason")
                        masterCoordinator.markShareStartFailed(master)
                    }
                }
            } else {
                withContext(Dispatchers.Main.immediate) {
                    startWorkerPipeline(usbOnly = usbOnly, clusterSecret = clusterSecret)
                    startMasterHeartbeatLoop(session.masterHostPort, usbOnly)
                }
            }
            appendLog(
                "Worker runtime started for ${session.masterHostPort} " +
                    "(${if (usbOnly) "USB loopback" else "LAN / USB tether"})"
            )
            WorkerStartResult.Started
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            appendLog("Worker runtime start failed: ${e.message}")
            WorkerStartResult.Failed(e.message ?: "Worker start failed")
        }
    }

    override suspend fun stopWorker(reason: String) {
        if (BuildConfig.SILICA_SUPERVISOR_RECONNECT) {
            // Route the stop through the supervisor so it also quiesces the heartbeat and
            // settles the SupervisorState (Idle); teardown still runs stopWorkerAndFreeRam.
            workerSupervisor.stopShared(reason)
        } else {
            withContext(Dispatchers.Main.immediate) {
                stopWorkerAndFreeRam(reason)
            }
        }
    }

    /**
     * Phase 5 "Reconnect" CTA: restart the worker runtime after the watchdog's
     * restart budget is exhausted (its loop has broken out and the coordinator is
     * [MasterConnectionState.Degraded]). The fresh loop starts with a zeroed restart
     * budget; the coordinator is restored to Connected+sharing when the restarted
     * process reports ready ("Starting RPC server").
     *
     * When [BuildConfig.SILICA_SUPERVISOR_RECONNECT] is on this is driven by
     * [WorkerRuntimeSupervisor.manualReconnect] — a transactional
      * quiesce -> teardown -> bind -> register -> heartbeat reconnect with bounded
      * backoff and defer handling while an LMK/thermal event is active. When off
      * (rollback) the legacy direct-restart path is preserved unchanged.
      */
    fun requestManualReconnect() {
        val tel = _telemetry.value
        if (BuildConfig.SILICA_SUPERVISOR_RECONNECT) {
            appendLog("Manual worker reconnect requested (supervisor) - restarting RPC runtime")
            val master = lastPairedMasterHostPort.orEmpty()
            serviceScope.launch {
                workerSupervisor.manualReconnect(master)
            }
            return
        }
        appendLog("Manual worker reconnect requested - restarting RPC runtime")
        startWorkerPipeline(usbOnly = tel.usbLoopbackOnly, clusterSecret = tel.clusterSecret)
        // The exhaustion path cancels the heartbeat; restart it so the recovered
        // worker keeps registering under the Master's TTL. The coordinator is
        // restored to Connected+sharing when the process logs "Starting RPC server".
        lastPairedMasterHostPort?.let { startMasterHeartbeatLoop(it, tel.usbLoopbackOnly) }
    }

    // ---- WorkerRuntimeOps: transactional reconnect seam driven by [WorkerRuntimeSupervisor] ----
    // Each method delegates to the existing runtime primitives and is only invoked
    // while BuildConfig.SILICA_SUPERVISOR_RECONNECT is on. The automatic crash-recovery
    // watchdog (Vulkan fallback, OOM latch, thermal pause) is never bypassed.

    override suspend fun quiesce() {
        // Stop periodic master registration so a reconnect transaction never races an
        // in-flight heartbeat; the transaction's one-shot register() re-advertises after bind.
        heartbeatJob?.cancel()
        heartbeatJob = null
    }

    override suspend fun teardown(reason: String) {
        // Supervisor teardown runs during startShared() / manualReconnect() / crash recovery
        // as well as stopShared(); keep activeWorkerSession intact here (stopWorker() callers
        // manage coordinator state directly) and wait briefly for child exit so isAlive() is truthful.
        stopWorkerAndFreeRam(reason = reason, notifyCoordinator = false, waitForExitMs = 1500L)
    }

    override suspend fun bind(): BindOutcome {
        val tel = _telemetry.value
        // startWorkerPipeline synchronously sets workerState=PROBING before spawning the
        // native server; the spawn loop then drives it to RUNNING_USB/RUNNING_WIFI on port bind.
        startWorkerPipeline(usbOnly = tel.usbLoopbackOnly, clusterSecret = tel.clusterSecret)
        val settled = withTimeoutOrNull(WORKER_BIND_TIMEOUT_MS) {
            _telemetry.first { state ->
                state.workerState == WorkerRunState.RUNNING_USB ||
                    state.workerState == WorkerRunState.RUNNING_WIFI ||
                    state.workerState == WorkerRunState.STOPPED
            }
        }
        return when {
            settled == null ->
                BindOutcome.Failed("bind timed out after ${WORKER_BIND_TIMEOUT_MS}ms waiting for worker ready")
            settled.workerState == WorkerRunState.STOPPED ->
                BindOutcome.Failed("worker pipeline stopped before ready")
            else -> BindOutcome.Bound
        }
    }

    override suspend fun register() {
        val master = lastPairedMasterHostPort ?: return
        notifyMasterViaUdpOrHttp(master, _telemetry.value.usbLoopbackOnly)
    }

    override suspend fun resumeHeartbeat() {
        val master = lastPairedMasterHostPort ?: return
        startMasterHeartbeatLoop(master, _telemetry.value.usbLoopbackOnly)
    }

    override suspend fun deferReason(): String? = computeDeferReason(_telemetry.value)

    override fun isAlive(): Boolean =
        nativeProcess?.isAlive == true || secondaryCpuProcess?.isAlive == true

    fun stopWorkerAndFreeRam(
        reason: String = "Manual Stop",
        notifyCoordinator: Boolean = true,
        waitForExitMs: Long = 500L
    ) {
        pipelineInitJob?.cancel()
        pipelineInitJob = null
        heartbeatJob?.cancel()
        heartbeatJob = null
        cacheMaintenanceJob?.cancel()
        cacheMaintenanceJob = null
        monitorJob?.cancel()
        rpcServerJob?.cancel()
        controlServerJob?.cancel()
        controlServerJob = null
        runCatching { serverSocket?.close() }
        serverSocket = null
        runCatching { controlServerSocket?.close() }
        controlServerSocket = null
        val procToStop = nativeProcess
        if (procToStop != null) {
            runCatching { procToStop.destroyForcibly() }
            val exited = if (waitForExitMs > 0L) {
                runCatching { procToStop.waitFor(waitForExitMs, TimeUnit.MILLISECONDS) }.getOrDefault(false)
            } else {
                !procToStop.isAlive
            }
            if (exited || !procToStop.isAlive) {
                nativeProcess = null
            }
        }
        workerServingSinceMs = 0L
        val secondaryToStop = secondaryCpuProcess
        if (secondaryToStop != null) {
            runCatching { secondaryToStop.destroyForcibly() }
            val exited = if (waitForExitMs > 0L) {
                runCatching { secondaryToStop.waitFor(waitForExitMs, TimeUnit.MILLISECONDS) }.getOrDefault(false)
            } else {
                !secondaryToStop.isAlive
            }
            if (exited || !secondaryToStop.isAlive) {
                secondaryCpuProcess = null
            }
        }
        secondaryCpuGgmlPort = 0
        secondaryCpuSafeCapMb = 0L
        WorkerLoadController.unload(reason = reason, nativeRpcReady = false)
        releaseWorkerLocks()
        unregisterFromMasterAsync()
        System.gc()

        val freshMem = HardwareProbe.readProcMemInfo()
        _telemetry.update {
            it.copy(
                workerState = WorkerRunState.STOPPED,
                activeLayersAssigned = 0,
                assignedLayerStart = -1,
                assignedLayerEnd = -1,
                assignedRamMb = 0L,
                workerLoadPhase = "idle",
                workerVerificationStatus = "unverified",
                workerVerifiedLatencyMs = null,
                availableRamMb = freshMem.availableMb,
                safeCapMb = freshMem.safeCapMb,
                swapTotalMb = freshMem.swapTotalMb,
                swapFreeMb = freshMem.swapFreeMb,
                ramBoostTier = freshMem.ramBoostTier,
                ramBoostBonusMb = if (it.ramBoostEnabled) freshMem.ramBoostBonusMb else 0L,
                secondaryCpuRpcPort = 0,
                secondaryCpuSafeCapMb = 0L,
                workerVmRssMb = 0L,
                workerVmSwapMb = 0L
            )
        }
        appendLog("Worker stopped & RAM freed ($reason). Available RAM: ${freshMem.availableMb} MB")
        if (notifyCoordinator) {
            masterCoordinator.noteWorkerRuntimeStopped()
        }
    }

    private fun createNotificationChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val channel = NotificationChannel(
                CHANNEL_ID,
                "Clusterd Non-Root RPC Worker",
                NotificationManager.IMPORTANCE_LOW
            ).apply {
                description = "Persistent guard notification for clusterd RPC worker with 1-Tap RAM release"
            }
            val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
            nm.createNotificationChannel(channel)
        }
    }

    private fun buildForegroundNotification(statusText: String): Notification {
        val openAppIntent = Intent(this, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val contentPendingIntent = PendingIntent.getActivity(
            this,
            0,
            openAppIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )

        val stopIntent = Intent(this, RpcService::class.java).apply {
            action = ACTION_STOP_FREE_RAM
        }
        val stopPendingIntent = PendingIntent.getService(
            this,
            1,
            stopIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )

        val snap = _telemetry.value
        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.mipmap.ic_launcher)
            .setContentTitle("Silica Cluster • ${snap.workerState.badge}")
            .setContentText(statusText)
            .setStyle(
                NotificationCompat.BigTextStyle().bigText(
                    "$statusText\nBind: ${snap.bindAddress} • Temp: ${"%.1f".format(snap.temperatureCelsius)}°C • Battery: ${snap.batteryPercent}%"
                )
            )
            .setOngoing(true)
            .setContentIntent(contentPendingIntent)
            .addAction(
                android.R.drawable.ic_menu_close_clear_cancel,
                "Stop & Free RAM",
                stopPendingIntent
            )
            .build()
    }

    private fun updateNotification() {
        val snap = _telemetry.value
        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        val phaseLabel = when (snap.workerLoadPhase) {
            "verifying" -> "Verifying compute"
            "ready" -> "Verified (${snap.activeLayersAssigned}L)"
            "failed" -> "Verify failed"
            "preparing", "loading" -> "Preparing shard"
            else -> null
        }
        val suffix = phaseLabel?.let { " • $it" } ?: ""
        val text = "SafeCap: ${snap.safeCapMb}MB (<=50%) • ${snap.bigCoreCount} Big Cores • ${"%.1f".format(snap.temperatureCelsius)}°C$suffix"
        nm.notify(NOTIFICATION_ID, buildForegroundNotification(text))
    }

    override fun onTaskRemoved(rootIntent: Intent?) {
        if (headlessProvisioning) {
            appendLog("Task removed; keeping headless-provisioned worker alive")
            super.onTaskRemoved(rootIntent)
            return
        }
        stopWorkerAndFreeRam("App swiped from recents")
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
        super.onTaskRemoved(rootIntent)
    }

    /**
     * Safety net for Android 15+ foreground-service timeout callbacks. The worker uses
     * `connectedDevice`, which is not subject to the `dataSync` 6-hour quota, but if the
     * platform ever delivers a timeout we must stop promptly to avoid an ANR.
     */
    override fun onTimeout(startId: Int, fgsType: Int) {
        appendLog("Foreground service timeout (type=$fgsType); stopping worker gracefully")
        stopWorkerAndFreeRam("Foreground service timeout")
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf(startId)
        super.onTimeout(startId, fgsType)
    }

    override fun onDestroy() {
        unregisterTransportCallback()
        if (activeService === this) {
            activeService = null
        }
        stopWorkerAndFreeRam("Service destroyed")
        masterCoordinator.detachWorker(this)
        serviceScope.cancel()
        super.onDestroy()
    }
}

/**
 * Multi-generation Android 9 (API 28) through Android 16 (API 36) non-root hardware probe.
 */
object HardwareProbe {

    data class MemInfoResult(
        val totalMb: Long,
        val availableMb: Long,
        val safeCapMb: Long,
        val swapTotalMb: Long = 0L,
        val swapFreeMb: Long = 0L,
        val ramBoostTier: String = "None",
        val ramBoostBonusMb: Long = 0L
    )

    data class CpuProbeResult(
        val bigCoreCount: Int,
        val totalCoreCount: Int,
        val hasDotProd: Boolean,
        val hasI8mm: Boolean,
        val featuresSummary: String,
        val bigCoreIndices: List<Int> = emptyList()
    )

    data class VulkanProbeResult(
        val supported: Boolean,
        val reason: String,
        val hasVulkanCompute: Boolean = supported,
        val has16BitStorage: Boolean = supported,
        val vulkanApiVersion: String = if (supported) "1.3" else "None",
        val deviceName: String = if (supported) "Vulkan Compute GPU" else "ARMv8.0-A NEON CPU",
        val probeDurationMs: Long = 0L,
        val driverStable: Boolean = supported,
        val vulkanHardwareLevel: Int = if (supported) 1 else 0,
        val vulkanDeqpLevel: Int = 0,
        val eglRenderer: String = "",
        val maxPushConstantsSize: Int = if (supported) MIN_VULKAN_PUSH_CONSTANTS_SIZE else 0,
        val fallbackToArmv80Neon: Boolean = false,
        val pipelineCacheUuid: String? = null
    )

    data class VulkanPhysicalDevicePropsParsed(
        val maxPushConstantsSize: Int? = null,
        val hasVkKhr16BitStorage: Boolean? = null,
        val rpcBackendGpuEnabled: Boolean? = null,
        val driverReliable: Boolean? = null,
        val hasVulkanCompute: Boolean? = null,
        val vulkanApiVersionCode: Int? = null,
        val pipelineCacheUuid: String? = null
    )

    data class NativeAndroidGpuApis(
        val vulkanVersionCode: Int,
        val vulkanHardwareLevel: Int,
        val vulkanDeqpLevel: Int,
        val hasVulkanComputeFeature: Boolean,
        val reqGlEsVersion: Int,
        val eglRenderer: String,
        val eglVendor: String,
        val eglGlVersion: String,
        val hasFp16GlExtension: Boolean?
    )

    data class BatteryThermalResult(
        val levelPercent: Int,
        val isPlugged: Boolean,
        val tempCelsius: Float,
        val thermalHeadroom: Float,
        val thermalStatusLabel: String,
        val internalHeatCelsius: Float = tempCelsius,
        val sensorSource: String = "battery"
    )

    /**
     * Strictly reads MemTotal and MemAvailable from /proc/meminfo (ignoring SwapFree / zram).
     * Caps on physical RAM only: min(MemTotal - reserve, MemAvailable - reserve), where the
     * reserve floor comes from DynamicLoadBalancer.tierAwareOsReserveMb (400/900/1000 MB).
     */
    fun readProcMemInfo(): MemInfoResult {
        var memTotalKb = 4_194_304L // 4 GB fallback
        var memAvailKb = 2_097_152L // 2 GB fallback
        var swapTotalKb = 0L
        var swapFreeKb = 0L
        try {
            File("/proc/meminfo").forEachLine { line ->
                when {
                    line.startsWith("MemTotal:") -> {
                        memTotalKb = line.substringAfter("MemTotal:")
                            .trim()
                            .substringBefore(" ")
                            .toLongOrNull() ?: memTotalKb
                    }
                    line.startsWith("MemAvailable:") -> {
                        memAvailKb = line.substringAfter("MemAvailable:")
                            .trim()
                            .substringBefore(" ")
                            .toLongOrNull() ?: memAvailKb
                    }
                    line.startsWith("SwapTotal:") -> {
                        swapTotalKb = line.substringAfter("SwapTotal:")
                            .trim()
                            .substringBefore(" ")
                            .toLongOrNull() ?: swapTotalKb
                    }
                    line.startsWith("SwapFree:") -> {
                        swapFreeKb = line.substringAfter("SwapFree:")
                            .trim()
                            .substringBefore(" ")
                            .toLongOrNull() ?: swapFreeKb
                    }
                }
            }
        } catch (_: Exception) {
        }

        val totalMb = (memTotalKb / 1024L).coerceAtLeast(1024L)
        val availMb = (memAvailKb / 1024L).coerceAtLeast(256L)
        // Reserve the tier-aware OS floor (400 MB ramping to 900 MB across the 6-8 GB class,
        // Unified physical-RAM ceiling matching silica-core's `memory_policy::android_safe_ram_cap_mb`:
        // <= 45% MemTotal, <= 80% MemAvailable - reserve, <= MemAvailable - 512 MB (0 when avail <= 768 MB).
        val safeCapMb = DynamicLoadBalancer.androidSpawnSafeCapMb(
            totalRamMb = totalMb,
            availableRamMb = availMb,
            requestedMb = Long.MAX_VALUE,
            safeRamPercent = DynamicLoadBalancer.SAFE_RAM_PERCENT_DEFAULT
        )

        val swapTotalMb = (swapTotalKb / 1024L).coerceAtLeast(0L)
        val swapFreeMb = (swapFreeKb / 1024L).coerceAtLeast(0L)
        val ramBoostTier = when {
            swapTotalMb >= 7500L -> "+8GB"
            swapTotalMb >= 3500L -> "+4GB"
            swapTotalMb >= 1500L -> "+2GB"
            swapTotalMb >= 512L -> "+1GB"
            else -> "None"
        }
        val tierCapMb = when {
            swapTotalMb >= 7500L -> 6144L
            swapTotalMb >= 3500L -> 3584L
            swapTotalMb >= 1500L -> 2048L
            swapTotalMb >= 512L -> 512L
            else -> 0L
        }
        // Only grant Extended RAM / RAM-Boost when physical MemAvailable >= 768 MB and SwapFree >= 512 MB
        // so Android LMK stays safely cushioned.
        val ramBoostBonusMb = if (availMb >= 768L && swapFreeMb >= 512L && tierCapMb > 0L) {
            min(
                tierCapMb,
                min((swapFreeMb * 45L) / 100L, (totalMb * 55L) / 100L)
            ).coerceAtLeast(0L)
        } else {
            0L
        }

        return MemInfoResult(
            totalMb = totalMb,
            availableMb = availMb,
            safeCapMb = safeCapMb,
            swapTotalMb = swapTotalMb,
            swapFreeMb = swapFreeMb,
            ramBoostTier = ramBoostTier,
            ramBoostBonusMb = ramBoostBonusMb
        )
    }

    data class LegacyHardwareProfile(
        val legacyHardwareMode: Boolean,
        val legacyGraphicsMode: Boolean,
        val isLowRamDevice: Boolean,
        val glEsVersionHex: Int,
        val graphicsTierLabel: String,
        val reason: String
    )

    /**
     * Detects old hardware (<= 3 GB RAM, Android 9-10, low-RAM Go devices, <= 2 cores)
     * and legacy graphics drivers (OpenGL ES < 3.1, Mali-400/T-series/G51/G52/G71/G72,
     * Adreno 3xx/4xx/5xx/61x, PowerVR, Vivante, Tegra, software GL) so UI and worker
     * subsystems automatically degrade gracefully with zero crashes or visual artifacts.
     */
    fun detectLegacyHardwareProfile(
        context: Context,
        memInfo: MemInfoResult = readProcMemInfo(),
        vkInfo: VulkanProbeResult = probeVulkan50ms(context)
    ): LegacyHardwareProfile {
        val am = context.getSystemService(Context.ACTIVITY_SERVICE) as? android.app.ActivityManager
        val isLowRam = runCatching { am?.isLowRamDevice == true }.getOrDefault(false)
        val glEsVersion = runCatching {
            am?.deviceConfigurationInfo?.reqGlEsVersion ?: 0x30000
        }.getOrDefault(0x30000)

        val totalCores = Runtime.getRuntime().availableProcessors().coerceAtLeast(1)
        val is32BitOnly = Build.SUPPORTED_64_BIT_ABIS.isEmpty()
        val isLegacyHw = isLowRam ||
            memInfo.totalMb <= 3072L ||
            Build.VERSION.SDK_INT <= Build.VERSION_CODES.Q ||
            totalCores <= 2 ||
            is32BitOnly

        val isOldGlEs = glEsVersion < 0x30001 // Older than OpenGL ES 3.1
        val isLegacyGfx = isOldGlEs || !vkInfo.supported || isLegacyHw

        val tierLabel = when {
            isLegacyGfx && isLegacyHw -> "Legacy-Safe (Low-RAM + Safe 2D)"
            isLegacyGfx -> "Legacy-Safe 2D Graphics (CPU Fallback)"
            else -> "Standard Hardware Accelerated"
        }

        val reasons = buildList {
            if (isLowRam) add("Android Low-RAM device")
            if (memInfo.totalMb <= 3072L) add("${memInfo.totalMb}MB RAM")
            if (is32BitOnly) add("32-bit ABI")
            if (Build.VERSION.SDK_INT <= Build.VERSION_CODES.Q) add("Android API ${Build.VERSION.SDK_INT}")
            if (isOldGlEs) add("GLES 0x${glEsVersion.toString(16)}")
            if (!vkInfo.supported) add("CPU NEON fallback")
        }

        return LegacyHardwareProfile(
            legacyHardwareMode = isLegacyHw,
            legacyGraphicsMode = isLegacyGfx,
            isLowRamDevice = isLowRam,
            glEsVersionHex = glEsVersion,
            graphicsTierLabel = tierLabel,
            reason = if (reasons.isEmpty()) "Modern hardware & graphics" else reasons.joinToString(" • ")
        )
    }

    /**
     * Deep-links cleanly to Android / OEM Memory & Device Care settings where supported.
     * SELinux blocks programmatic zRAM/swap changes from unprivileged apps.
     */
    fun openOemMemorySettings(context: Context) {
        val candidates = listOf(
            Intent().apply {
                setClassName("com.samsung.android.lool", "com.samsung.android.sm.ui.ram.RamActivity")
            },
            Intent().apply {
                setPackage("com.samsung.android.lool")
                action = android.content.Intent.ACTION_MAIN
            },
            Intent().apply {
                setClassName("com.miui.securitycenter", "com.miui.permcenter.autostart.AutoStartManagementActivity")
            },
            Intent(android.provider.Settings.ACTION_INTERNAL_STORAGE_SETTINGS),
            Intent(android.provider.Settings.ACTION_SETTINGS)
        )
        for (intent in candidates) {
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            val resolved = runCatching {
                context.packageManager.resolveActivity(intent, 0) != null
            }.getOrDefault(false)
            if (resolved && runCatching { context.startActivity(intent) }.isSuccess) {
                return
            }
        }
        runCatching {
            context.startActivity(
                Intent(android.provider.Settings.ACTION_SETTINGS).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            )
        }
    }

    /**
     * Parses /proc/cpuinfo for ARMv8.0 vs ARMv8.2+ features (asimddp / dotprod, i8mm)
     * and inspects /sys/devices/system/cpu/cpuN/cpufreq/cpuinfo_max_freq for Big-Core pinning.
     */
    fun probeCpuAndCores(): CpuProbeResult {
        var featuresLine = ""
        try {
            File("/proc/cpuinfo").forEachLine { line ->
                if (line.startsWith("Features", ignoreCase = true)) {
                    featuresLine = line.substringAfter(":").trim().lowercase()
                }
            }
        } catch (_: Exception) {
        }

        val hasDotProd = featuresLine.contains("asimddp") || featuresLine.contains("dotprod")
        val hasI8mm = featuresLine.contains("i8mm")

        val totalCores = Runtime.getRuntime().availableProcessors().coerceAtLeast(1)
        val maxFreqs = mutableListOf<Long>()
        for (coreIdx in 0 until totalCores) {
            val freqFile = File("/sys/devices/system/cpu/cpu$coreIdx/cpufreq/cpuinfo_max_freq")
            val freq = runCatching {
                if (freqFile.canRead()) freqFile.readText().trim().toLongOrNull() else null
            }.getOrNull()
            if (freq != null && freq > 0L) {
                maxFreqs.add(freq)
            }
        }

        // big.LITTLE-aware affinity: classify which physical cores are "big" so the
        // worker can be pinned to them (falls back to all cores on uniform/unknown).
        val bigIndices = if (maxFreqs.size >= 2) {
            CpuScheduler.classifyBigCoreIndices(maxFreqs)
        } else {
            (0 until totalCores).toList()
        }
        val bigCores = if (maxFreqs.size >= 2) {
            bigIndices.size.coerceIn(1, totalCores)
        } else {
            max(1, totalCores / 2)
        }

        val summary = buildList {
            add("ARMv8-A NEON")
            if (hasDotProd) add("ASIMDDP (DotProd)")
            if (hasI8mm) add("I8MM")
        }.joinToString(" + ")

        return CpuProbeResult(
            bigCoreCount = bigCores,
            totalCoreCount = totalCores,
            hasDotProd = hasDotProd,
            hasI8mm = hasI8mm,
            featuresSummary = summary,
            bigCoreIndices = bigIndices
        )
    }

    const val VULKAN_VERSION_1_1 = VulkanComputeProber.VULKAN_VERSION_1_1
    const val VULKAN_VERSION_1_2 = VulkanComputeProber.VULKAN_VERSION_1_2
    const val MIN_VULKAN_PUSH_CONSTANTS_SIZE = VulkanComputeProber.MIN_VULKAN_PUSH_CONSTANTS_SIZE
    const val MIN_STABLE_DEQP_LEVEL = VulkanComputeProber.MIN_STABLE_DEQP_LEVEL

    fun parsePhysicalDevicePropertiesOutput(output: String?): VulkanPhysicalDevicePropsParsed =
        VulkanComputeProber.parsePhysicalDevicePropertiesOutput(output)

    fun isVulkanDriverUnreliableLine(line: String): Boolean =
        VulkanComputeProber.isVulkanDriverUnreliableLine(line)

    fun isVulkan16BitStorageFailureLine(line: String): Boolean =
        VulkanComputeProber.isVulkan16BitStorageFailureLine(line)

    fun formatVulkanVersion(versionCode: Int): String =
        VulkanComputeProber.formatVulkanVersion(versionCode)

    fun probeNativeAndroidGpuApis(context: Context?): NativeAndroidGpuApis =
        VulkanComputeProber.probeNativeAndroidGpuApis(context)

    fun evaluateVulkanComputeSupport(
        sdkInt: Int,
        hardwareSignature: String,
        vulkanLibExists: Boolean,
        vulkanVersionCode: Int,
        hasVulkanComputeFeature: Boolean,
        hasHardwareIcd: Boolean,
        nativeProbeOutput: String? = null,
        nativeProbeExitCode: Int? = null,
        elapsedMs: Long = 0L,
        vulkanHardwareLevel: Int = 1,
        vulkanDeqpLevel: Int = 0,
        eglRenderer: String = "",
        eglVendor: String = "",
        hasFp16GlExtension: Boolean? = null,
        reqGlEsVersion: Int = 0x30001,
        driverMarkedUnstable: Boolean = false,
        maxPushConstantsSize: Int? = null,
        hasVkKhr16BitStorageExt: Boolean? = null,
        requireExplicit16BitVerification: Boolean = true
    ): VulkanProbeResult = VulkanComputeProber.evaluateVulkanComputeSupport(
        sdkInt = sdkInt,
        hardwareSignature = hardwareSignature,
        vulkanLibExists = vulkanLibExists,
        vulkanVersionCode = vulkanVersionCode,
        hasVulkanComputeFeature = hasVulkanComputeFeature,
        hasHardwareIcd = hasHardwareIcd,
        nativeProbeOutput = nativeProbeOutput,
        nativeProbeExitCode = nativeProbeExitCode,
        elapsedMs = elapsedMs,
        vulkanHardwareLevel = vulkanHardwareLevel,
        vulkanDeqpLevel = vulkanDeqpLevel,
        eglRenderer = eglRenderer,
        eglVendor = eglVendor,
        hasFp16GlExtension = hasFp16GlExtension,
        reqGlEsVersion = reqGlEsVersion,
        driverMarkedUnstable = driverMarkedUnstable,
        maxPushConstantsSize = maxPushConstantsSize,
        hasVkKhr16BitStorageExt = hasVkKhr16BitStorageExt,
        requireExplicit16BitVerification = requireExplicit16BitVerification
    )

    fun selectOptimalComputeBackend(
        vk: VulkanProbeResult,
        cpu: CpuProbeResult,
        legacyHardwareMode: Boolean,
        vulkanFallbackActive: Boolean = false
    ): ComputeBackend = VulkanComputeProber.selectOptimalComputeBackend(
        vk = vk,
        cpu = cpu,
        legacyHardwareMode = legacyHardwareMode,
        vulkanFallbackActive = vulkanFallbackActive
    )

    fun probeVulkan50ms(
        context: Context? = null,
        nativeBinary: File? = null,
        libDir: String? = null
    ): VulkanProbeResult = VulkanComputeProber.probe(
        context = context,
        nativeBinary = nativeBinary,
        libDir = libDir
    )

    /**
     * Multi-generation thermal & battery sensor reader:
     * - Reads BatteryManager.EXTRA_TEMPERATURE AND internal SoC/CPU/skin zones under /sys/class/thermal/thermal_zoneN
     * - API >= 30: PowerManager.getThermalHeadroom(5)
     * - API >= 29: PowerManager.getCurrentThermalStatus()
     */
    fun readBatteryAndThermal(context: Context): BatteryThermalResult {
        val intent: Intent? = runCatching {
            context.registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
        }.getOrNull()

        val level = intent?.getIntExtra(BatteryManager.EXTRA_LEVEL, 100) ?: 100
        val scale = intent?.getIntExtra(BatteryManager.EXTRA_SCALE, 100)?.coerceAtLeast(1) ?: 100
        val percent = ((level * 100f) / scale.toFloat()).toInt().coerceIn(0, 100)
        val plugged = (intent?.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0) ?: 0) != 0
        val batteryTenthsC = intent?.getIntExtra(BatteryManager.EXTRA_TEMPERATURE, 310) ?: 310
        var batteryTempC = batteryTenthsC / 10.0f

        val (sysfsInternalC, sysfsZoneName) = readInternalThermalSensors()
        if (batteryTempC <= 5.0f) {
            batteryTempC = sysfsInternalC ?: 31.0f
        }
        val internalHeatC = max(batteryTempC, sysfsInternalC ?: batteryTempC)
        val sensorSource = if (sysfsInternalC != null && !sysfsZoneName.isNullOrBlank()) {
            "battery + $sysfsZoneName"
        } else {
            "battery"
        }

        val pm = context.getSystemService(Context.POWER_SERVICE) as? PowerManager
        var headroom = Float.NaN
        var statusLabel = "API28_BATTERY_SENSOR"

        if (pm != null) {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                headroom = runCatching { pm.getThermalHeadroom(5) }.getOrDefault(Float.NaN)
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                val status = runCatching { pm.currentThermalStatus }.getOrDefault(0)
                statusLabel = when (status) {
                    PowerManager.THERMAL_STATUS_NONE -> "NONE"
                    PowerManager.THERMAL_STATUS_LIGHT -> "LIGHT"
                    PowerManager.THERMAL_STATUS_MODERATE -> "MODERATE"
                    PowerManager.THERMAL_STATUS_SEVERE -> "SEVERE"
                    PowerManager.THERMAL_STATUS_CRITICAL -> "CRITICAL"
                    PowerManager.THERMAL_STATUS_EMERGENCY -> "EMERGENCY"
                    PowerManager.THERMAL_STATUS_SHUTDOWN -> "SHUTDOWN"
                    else -> "STATUS_$status"
                }
            }
        }

        if (headroom.isNaN()) {
            // Derive synthetic normalized headroom from internal heat relative to 48°C throttle threshold
            headroom = ((internalHeatC - 25.0f) / (ThermalScalingPolicy.INTERNAL_THROTTLE_THRESHOLD_C - 25.0f)).coerceIn(0.05f, 1.20f)
        }

        return BatteryThermalResult(
            levelPercent = percent,
            isPlugged = plugged,
            tempCelsius = batteryTempC,
            thermalHeadroom = headroom,
            thermalStatusLabel = statusLabel,
            internalHeatCelsius = internalHeatC,
            sensorSource = sensorSource
        )
    }

    internal data class StorageReadEstimate(
        val sequentialMbps: Double,
        val randomMbps: Double
    )

    /** Best-effort warm-cache read estimate on the tensor-cache filesystem, never a cold-I/O guarantee. */
    internal fun measureStorageReadEstimate(cacheDir: File): StorageReadEstimate? {
        val probeBytes = 16 * 1024 * 1024
        val chunk = ByteArray(1024 * 1024) { 0x5a }
        val probe = File(cacheDir, ".silica-storage-read-${System.nanoTime()}.tmp")
        try {
            if (!cacheDir.isDirectory && !cacheDir.mkdirs()) return null
            if (cacheDir.usableSpace < probeBytes.toLong() + 64L * 1024L * 1024L) return null
            java.io.FileOutputStream(probe).use { out ->
                repeat(probeBytes / chunk.size) { out.write(chunk) }
                out.flush()
                out.fd.sync()
            }

            var bytesRead = 0L
            var checksum = 0L
            val seqStarted = System.nanoTime()
            probe.inputStream().buffered().use { input ->
                val buffer = ByteArray(chunk.size)
                while (true) {
                    val count = input.read(buffer)
                    if (count < 0) break
                    bytesRead += count
                    checksum += buffer[0].toLong()
                }
            }
            val seqSeconds = (System.nanoTime() - seqStarted) / 1_000_000_000.0
            if (bytesRead != probeBytes.toLong() || seqSeconds <= 0.0) return null

            val randomChunk = ByteArray(16 * 1024)
            val randomReads = 1024
            var randomState = 0x4d595df4d0f33173L
            val rndStarted = System.nanoTime()
            java.io.RandomAccessFile(probe, "r").use { input ->
                repeat(randomReads) {
                    randomState = randomState xor (randomState shl 13)
                    randomState = randomState xor (randomState ushr 7)
                    randomState = randomState xor (randomState shl 17)
                    val offset = (randomState and Long.MAX_VALUE) % (probeBytes - randomChunk.size)
                    input.seek(offset)
                    input.readFully(randomChunk)
                    checksum += randomChunk[0].toLong()
                }
            }
            val rndSeconds = (System.nanoTime() - rndStarted) / 1_000_000_000.0
            if (rndSeconds <= 0.0 || checksum == Long.MIN_VALUE) return null
            val sequentialMbps = bytesRead / (1024.0 * 1024.0) / seqSeconds
            val randomMbps = randomReads.toDouble() * randomChunk.size / (1024.0 * 1024.0) / rndSeconds
            if (!sequentialMbps.isFinite() || !randomMbps.isFinite()) return null
            return StorageReadEstimate(
                sequentialMbps.coerceIn(0.01, 1_000_000.0),
                randomMbps.coerceIn(0.01, 1_000_000.0)
            )
        } catch (_: Exception) {
            return null
        } finally {
            probe.delete()
        }
    }

    internal fun measureMemoryBandwidthGbps(): Double {
        val size = 32 * 1024 * 1024
        val source = ByteArray(size) { (it and 0xFF).toByte() }
        val destination = ByteArray(size)
        val repetitions = 4
        val started = System.nanoTime()
        repeat(repetitions) {
            System.arraycopy(source, 0, destination, 0, size)
        }
        val seconds = (System.nanoTime() - started) / 1_000_000_000.0
        if (seconds <= 0.0) return 0.0
        return (size.toDouble() * 2.0 * repetitions / 1_000_000_000.0) / seconds
    }

    internal fun readCpuUsagePct(): Double = runCatching {
        fun sample(): Pair<Long, Long>? {
            val line = runCatching {
                File("/proc/stat").readLines().firstOrNull { it.startsWith("cpu ") }
            }.getOrNull() ?: return null
            val fields = line.removePrefix("cpu ").split(Regex("\\s+")).mapNotNull { it.toLongOrNull() }
            if (fields.size < 5) return null
            return fields.sum() to (fields[3] + fields[4])
        }
        val first = sample() ?: return@runCatching 0.0
        Thread.sleep(100L)
        val second = sample() ?: return@runCatching 0.0
        val total = second.first - first.first
        val idle = second.second - first.second
        if (total <= 0L) return@runCatching 0.0
        ((1.0 - idle.toDouble() / total.toDouble()) * 100.0).coerceIn(0.0, 100.0)
    }.getOrDefault(0.0)

    internal fun parseThermalZoneCelsius(raw: Long): Float? {
        val celsius = when {
            raw > 1000L -> raw / 1000.0f
            else -> raw / 10.0f
        }
        return if (celsius in 5.0f..85.0f) celsius else null
    }

    /**
     * Determine whether an exit code represents an OOM kill (SIGKILL = 137).
     * Pure function for unit testing.
     */
    /**
     * Whether the device reports low memory via ActivityManager.MemoryInfo.
     * Pure evaluation: given the lowMemory flag, returns the boolean.
     */
    internal fun evaluateLowMemory(lowMemory: Boolean, availableMb: Long, totalMb: Long): Boolean {
        return lowMemory || (totalMb > 0L && availableMb < (totalMb * 5L / 100L))
    }

    internal fun selectThermalReading(entries: List<Pair<Float, String>>): Pair<Float?, String?> {
        val skinKeywords = listOf("skin", "quiet_therm", "xo_therm", "ap_ntc", "board", "chassis", "case")
        val siliconKeywords = listOf("cpu", "soc", "tsens", "gpu", "mtktscpu", "exynos")
        val ignoredKeywords = listOf("usb_conn", "lmh_dcvs", "lvl", "modem_mmw", "zeroc")

        val skin = mutableListOf<Pair<Float, String>>()
        val silicon = mutableListOf<Pair<Float, String>>()
        val other = mutableListOf<Pair<Float, String>>()

        for ((celsius, rawName) in entries) {
            val norm = rawName.lowercase().replace('-', '_')
            if (ignoredKeywords.any { norm.contains(it) }) continue
            when {
                skinKeywords.any { norm.contains(it) } -> skin.add(celsius to rawName)
                siliconKeywords.any { norm.contains(it) } -> silicon.add(celsius to rawName)
                else -> other.add(celsius to rawName)
            }
        }

        fun median(list: List<Pair<Float, String>>): Pair<Float?, String?> {
            if (list.isEmpty()) return null to null
            val sorted = list.sortedBy { it.first }
            val middle = sorted.size / 2
            val value = if (sorted.size % 2 == 0) {
                (sorted[middle - 1].first + sorted[middle].first) / 2.0f
            } else {
                sorted[middle].first
            }
            return value to sorted[middle].second
        }

        val skinMedian = median(skin)
        if (skinMedian.first != null) return skinMedian

        // Silicon die junction sensors run ~12-15C above skin/chassis at idle/burst;
        // translate to skin-equivalent so normal SoC warmth never triggers skin-band emergency sheds.
        val siliconMedian = median(silicon)
        if (siliconMedian.first != null) {
            val skinEquivalent = (siliconMedian.first!! - 12.0f).coerceAtLeast(25.0f)
            return skinEquivalent to "${siliconMedian.second} (skin-eq)"
        }
        return median(other)
    }

    fun readInternalThermalSensors(): Pair<Float?, String?> {
        return try {
            val zones = File("/sys/class/thermal")
                .listFiles { file -> file.name.startsWith("thermal_zone") }
                ?: return null to null
            val samples = mutableListOf<Pair<Float, String>>()

            for (zone in zones) {
                val raw = runCatching { File(zone, "temp").readText().trim().toLongOrNull() }.getOrNull() ?: continue
                val celsius = parseThermalZoneCelsius(raw) ?: continue
                val zoneType = runCatching {
                    val typeFile = File(zone, "type")
                    if (typeFile.canRead()) typeFile.readText().trim() else zone.name
                }.getOrDefault(zone.name)
                samples.add(celsius to zoneType)
            }
            selectThermalReading(samples)
        } catch (_: Exception) {
            null to null
        }
    }

    fun computeHmacSha256(secret: String, payload: ByteArray): String {
        return try {
            val mac = Mac.getInstance("HmacSHA256")
            mac.init(SecretKeySpec(secret.toByteArray(StandardCharsets.UTF_8), "HmacSHA256"))
            mac.doFinal(payload).joinToString("") { "%02x".format(it) }
        } catch (_: Exception) {
            ""
        }
    }
}
