package com.example.service.rpc

import android.content.Context
import com.example.BuildConfig
import com.example.service.DeviceTelemetryState
import com.example.service.HardwareProbe
import com.example.service.VulkanComputeProber
import java.io.File

/**
 * Parses `ggml_rpc_device_type=` printed once `rpc_server.cpp` chooses its active device.
 */
object GgmlRpcDeviceTelemetry {
    private const val TYPE_PREFIX = "ggml_rpc_device_type="

    /** `true` = GPU device, `false` = CPU/none, `null` = not a device-type line. */
    fun parseType(line: String): Boolean? {
        val trimmed = line.trim()
        if (!trimmed.startsWith(TYPE_PREFIX)) return null
        return when (trimmed.removePrefix(TYPE_PREFIX).trim().uppercase()) {
            "GPU", "GPU_OPENCL" -> true
            "CPU", "NONE" -> false
            else -> null
        }
    }
}

/**
 * Native `librpc_server_exec.so` stdout/stderr telemetry parser and Vulkan honesty-gate helpers.
 */
object NativeRpcProcessManager {
    sealed class TelemetryEvent {
        data class ChildPid(val pid: Int) : TelemetryEvent()
        data class ProcMemMb(val vmRssMb: Long, val vmSwapMb: Long) : TelemetryEvent()
        data class CpuVariant(val soName: String) : TelemetryEvent()
        data class GpuDeviceActive(val active: Boolean) : TelemetryEvent()
    }

    fun parseNativeChildPid(line: String): Int? {
        val trimmed = line.trim()
        if (!trimmed.startsWith("silica_child_pid=")) return null
        return trimmed.substringAfter("silica_child_pid=").trim().toIntOrNull()?.takeIf { it > 0 }
    }

    fun parseNativeProcMemMb(line: String): Pair<Long, Long>? {
        val trimmed = line.trim()
        if (!trimmed.startsWith("silica_proc_mem")) return null
        var vmRssMb: Long? = null
        var vmSwapMb: Long? = null
        for (token in trimmed.split(Regex("\\s+"))) {
            when {
                token.startsWith("vmrss_mb=") -> vmRssMb = token.substringAfter("vmrss_mb=").toLongOrNull()
                token.startsWith("vmswap_mb=") -> vmSwapMb = token.substringAfter("vmswap_mb=").toLongOrNull()
            }
        }
        val rss = vmRssMb ?: return null
        val swap = vmSwapMb ?: 0L
        return rss.coerceAtLeast(0L) to swap.coerceAtLeast(0L)
    }

    fun parseTelemetryLine(line: String): TelemetryEvent? {
        parseNativeChildPid(line)?.let { return TelemetryEvent.ChildPid(it) }
        parseNativeProcMemMb(line)?.let { (rss, swap) -> return TelemetryEvent.ProcMemMb(rss, swap) }
        val trimmed = line.trim()
        if (trimmed.startsWith("ggml_cpu_variant=")) {
            val variant = trimmed.removePrefix("ggml_cpu_variant=").trim()
            if (variant.isNotEmpty()) return TelemetryEvent.CpuVariant(variant)
        }
        GgmlRpcDeviceTelemetry.parseType(line)?.let { return TelemetryEvent.GpuDeviceActive(it) }
        return null
    }

    fun advertiseVulkanGpu(snap: DeviceTelemetryState): Boolean =
        advertiseVulkanGpu(
            probePassed = snap.vulkanProbePassed,
            has16BitStorage = snap.hasVulkan16BitStorage,
            nativeGpuDeviceActive = snap.nativeGpuDeviceActive,
            legacyHardwareMode = snap.legacyHardwareMode,
            vulkanFallbackActive = snap.vulkanFallbackActive
        )

    fun advertiseVulkanGpu(
        probePassed: Boolean,
        has16BitStorage: Boolean,
        nativeGpuDeviceActive: Boolean,
        legacyHardwareMode: Boolean,
        vulkanFallbackActive: Boolean
    ): Boolean = BuildConfig.SILICA_VULKAN_RPC &&
        nativeGpuDeviceActive &&
        probePassed &&
        has16BitStorage &&
        !legacyHardwareMode &&
        !vulkanFallbackActive

    fun isVulkanRuntimeFaultLine(line: String): Boolean =
        VulkanComputeProber.isVulkan16BitStorageFailureLine(line)

    fun shouldTriggerNeonFallback(
        useGpu: Boolean,
        runtimeFailureDetected: Boolean,
        fatalCrashSignal: Boolean,
        fastVulkanCrash: Boolean
    ): Boolean = useGpu && (runtimeFailureDetected || fatalCrashSignal || fastVulkanCrash)

    fun vulkanProbeLogLine(
        snap: DeviceTelemetryState,
        vk: HardwareProbe.VulkanProbeResult
    ): String = if (snap.vulkanProbePassed && snap.hasVulkan16BitStorage) {
        "[rpc-init] Vulkan probe: passed — API ${vk.vulkanApiVersion} compute + VK_KHR_16bit_storage present " +
            "(${vk.deviceName}, push=${vk.maxPushConstantsSize}B); the served device is reported when the ggml RPC backend starts."
    } else {
        "[rpc-init] Vulkan probe: not usable — API ${vk.vulkanApiVersion} / VK_KHR_16bit_storage unavailable or driver unstable " +
            "(${vk.reason}); requesting the ARMv8.0-A NEON CPU path."
    }

    fun resolveUnifiedRpcBinary(
        context: Context,
        forceEmbeddedRpc: Boolean,
        cachedNativeBinaryPath: String
    ): Pair<File?, String> {
        val nativeDir = context.applicationContext.applicationInfo.nativeLibraryDir ?: ""
        if (forceEmbeddedRpc) return null to nativeDir
        val unifiedName = "librpc_server_exec.so"
        val cachedBin = cachedNativeBinaryPath.takeIf { it.isNotBlank() }?.let { File(it) }
        val candidateFiles = buildList {
            add(File(nativeDir, unifiedName))
            add(File(context.applicationContext.filesDir, unifiedName))
            if (cachedBin != null && cachedBin.name == unifiedName) {
                add(cachedBin)
            }
        }
        val activeBin = candidateFiles.firstOrNull { it.exists() && (it.canExecute() || it.name.endsWith(".so")) }
        return activeBin to nativeDir
    }
}
