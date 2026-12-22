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
