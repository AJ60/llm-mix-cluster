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
        val maxFreqs = MutableList(totalCores) { 0L }
        var readableCores = 0
        for (coreIdx in 0 until totalCores) {
            val freqFile = File("/sys/devices/system/cpu/cpu$coreIdx/cpufreq/cpuinfo_max_freq")
            val freq = runCatching {
                if (freqFile.canRead()) freqFile.readText().trim().toLongOrNull() else null
            }.getOrNull()
            if (freq != null && freq > 0L) {
                maxFreqs[coreIdx] = freq
                readableCores++
            }
        }

        // big.LITTLE-aware affinity: classify which physical cores are "big" so the
        // worker can be pinned to them (falls back to all cores on uniform/unknown).
        val bigIndices = if (readableCores >= 2) {
            CpuScheduler.classifyBigCoreIndices(maxFreqs)
        } else {
            (0 until totalCores).toList()
        }
        val bigCores = if (readableCores >= 2) {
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
        return try {
            val size = 4 * 1024 * 1024
            val source = ByteArray(size) { (it and 0xFF).toByte() }
            val destination = ByteArray(size)
            val repetitions = 32
            val started = System.nanoTime()
            repeat(repetitions) {
                System.arraycopy(source, 0, destination, 0, size)
            }
            val seconds = (System.nanoTime() - started) / 1_000_000_000.0
            if (seconds <= 0.0) 0.0
            else (size.toDouble() * 2.0 * repetitions / 1_000_000_000.0) / seconds
        } catch (_: OutOfMemoryError) {
            0.0
        }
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
