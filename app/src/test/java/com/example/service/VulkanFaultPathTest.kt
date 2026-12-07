package com.example.service

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import com.example.service.ComputeBackend
import com.example.service.HardwareProbe.CpuProbeResult
import com.example.service.RpcInitializer
import com.example.service.ThermalScalingPolicy
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [29, 34])
class VulkanFaultPathTest {

    @Test
    fun `simulated Vulkan device loss triggers NEON fallback and persists unstable latch`() {
        val context = ApplicationProvider.getApplicationContext<Context>()

        // 1. A device-lost log line must be classified as a runtime Vulkan fault.
        val deviceLostLine = "ggml_vulkan: 0 = Adreno (TM) 740 | VK_ERROR_DEVICE_LOST"
        assertTrue(RpcService.isVulkanRuntimeFaultLine(deviceLostLine))

        // 2. The guard must fire when a GPU worker is running.
        assertTrue(
            RpcService.shouldTriggerNeonFallback(
                useGpu = true,
                runtimeFailureDetected = true,
                fatalCrashSignal = false,
                fastVulkanCrash = false
            )
        )

        // 3. The fallback plan must be a NEON plan with GPU disabled.
        val modernCpu = CpuProbeResult(
            bigCoreCount = 4,
            totalCoreCount = 8,
            hasDotProd = true,
            hasI8mm = true,
            featuresSummary = "ARMv8-A NEON + ASIMDDP (DotProd) + I8MM"
        )
        val coolThermal = ThermalScalingPolicy.evaluate(
            internalHeatC = 34.0f,
            batteryTempC = 32.0f,
            totalCores = 8,
            bigCores = 4,
            totalRamMb = 8192L
        )
        VulkanComputeProber.invalidateCache()
        val fallbackPlan = RpcInitializer.buildImmediateNeonFallbackPlan(
            context = context,
            cpu = modernCpu,
            thermal = coolThermal,
            legacyHardwareMode = false,
            failureReason = "VK_ERROR_DEVICE_LOST",
            hostIp = "0.0.0.0",
            port = 50055,
            activeBinPath = "/data/app/lib/arm64/librpc_server_exec.so",
            cacheDirPath = "/data/user/0/com.example/cache/tensor_cache",
            libDir = "/data/app/lib/arm64",
            nativeDir = "/data/app/lib/arm64"
        )
        assertTrue(fallbackPlan.forceNeonCpu)
        assertEquals(ComputeBackend.ARM_V8_0_NEON, fallbackPlan.selectedBackend)
        assertEquals("1", fallbackPlan.processEnv["SILICA_GPU_BACKEND_DISABLED"])
        assertEquals("", fallbackPlan.processEnv["GGML_VK_VISIBLE_DEVICES"])

        // 4. The unstable latch must be persisted keyed by device fingerprint.
        VulkanDriverStabilityStore.clearDriverUnstable(context)
        VulkanDriverStabilityStore.markDriverUnstable(
            context = context,
            fingerprint = VulkanDriverStabilityStore.currentDeviceFingerprint(),
            reason = "runtime-fault (VK_ERROR_DEVICE_LOST)"
        )
        assertTrue(VulkanDriverStabilityStore.isDriverMarkedUnstable(context))
    }
}