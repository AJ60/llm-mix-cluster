package com.example.service

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class VulkanProbeMatrixTest {

    private val successNative = "rpc_backend_device_name=Adreno (TM) 740\n" +
        "rpc_backend_api_version=1.3\nrpc_backend_max_push_constants=256\n" +
        "rpc_backend_vk_16bit_storage=1\nrpc_backend_gpu_enabled=1\n" +
        "rpc_backend_driver_reliable=1\nrpc_backend_vk_compute=1"

    private fun base(overrides: Map<String, Any?> = emptyMap()): HardwareProbe.VulkanProbeResult {
        val sdkInt = overrides["sdkInt"] as? Int ?: 34
        val hw = overrides["hardwareSignature"] as? String ?: "qcom kalama sm8550"
        val lib = overrides["vulkanLibExists"] as? Boolean ?: true
        val ver = overrides["vulkanVersionCode"] as? Int ?: 0x00403000
        val feat = overrides["hasVulkanComputeFeature"] as? Boolean ?: true
        val icd = overrides["hasHardwareIcd"] as? Boolean ?: true
        val nativeOut = if (overrides.containsKey("nativeProbeOutput")) overrides["nativeProbeOutput"] as? String else successNative
        val exit = overrides["nativeProbeExitCode"] as? Int? ?: 0
        val level = overrides["vulkanHardwareLevel"] as? Int ?: 1
        val deqp = overrides["vulkanDeqpLevel"] as? Int ?: 0x07E70301
        val egl = overrides["eglRenderer"] as? String ?: "Adreno (TM) 740"
        val reqGles = overrides["reqGlEsVersion"] as? Int ?: 0x30001
        val unstable = overrides["driverMarkedUnstable"] as? Boolean ?: false
        val maxPush = overrides["maxPushConstantsSize"] as? Int
        val has16 = overrides["hasVkKhr16BitStorageExt"] as? Boolean?
        val eglVendor = overrides["eglVendor"] as? String ?: "Qualcomm"
        val hasFp16 = overrides["hasFp16GlExtension"] as? Boolean? ?: true
        val reqExplicit = overrides["requireExplicit16BitVerification"] as? Boolean ?: true
        return HardwareProbe.evaluateVulkanComputeSupport(
            sdkInt = sdkInt,
            hardwareSignature = hw,
            vulkanLibExists = lib,
            vulkanVersionCode = ver,
            hasVulkanComputeFeature = feat,
            hasHardwareIcd = icd,
            nativeProbeOutput = nativeOut,
            nativeProbeExitCode = exit,
            elapsedMs = 5L,
            vulkanHardwareLevel = level,
            vulkanDeqpLevel = deqp,
            eglRenderer = egl,
            eglVendor = eglVendor,
            hasFp16GlExtension = hasFp16,
            reqGlEsVersion = reqGles,
            driverMarkedUnstable = unstable,
            maxPushConstantsSize = maxPush,
            hasVkKhr16BitStorageExt = has16,
            requireExplicit16BitVerification = reqExplicit
        )
    }

    @Test fun driverMarkedUnstable_rejects() {
        assertFalse(base(mapOf("driverMarkedUnstable" to true)).supported)
    }

    @Test fun softwareRenderer_rejects() {
        assertFalse(base(mapOf("hardwareSignature" to "swiftshader virtual device")).supported)
        assertFalse(base(mapOf("eglRenderer" to "SwiftShader")).supported)
    }

    @Test fun missingLib_rejects() {
        assertFalse(base(mapOf("vulkanLibExists" to false)).supported)
    }

    @Test fun sdkBelowQ_rejects() {
        assertFalse(base(mapOf("sdkInt" to 28)).supported)
    }

    @Test fun legacyGles_rejects() {
        assertFalse(base(mapOf("reqGlEsVersion" to 0x20000)).supported)
    }

    @Test fun noIcd_rejects() {
        assertFalse(base(mapOf("hasHardwareIcd" to false)).supported)
    }

    @Test fun noComputeFeature_rejects() {
        assertFalse(base(mapOf("hasVulkanComputeFeature" to false)).supported)
    }

    @Test fun nativeUnreliable_rejects() {
        val out = successNative.replace("rpc_backend_driver_reliable=1", "rpc_backend_driver_reliable=0")
        assertFalse(base(mapOf("nativeProbeOutput" to out)).supported)
    }

    @Test fun native16BitFailure_rejects() {
        val out = successNative.replace("rpc_backend_vk_16bit_storage=1", "rpc_backend_vk_16bit_storage=0")
        assertFalse(base(mapOf("nativeProbeOutput" to out)).supported)
    }

    @Test fun nativeSoftwareRenderer_rejects() {
        val out = successNative + "\n" + "ggml_vulkan: 0 = SwiftShader Device"
        assertFalse(base(mapOf("nativeProbeOutput" to out)).supported)
    }

    @Test fun nativeNoVulkanDevices_rejects() {
        val out = successNative + "\n" + "available devices:\nCPU only"
        assertFalse(base(mapOf("nativeProbeOutput" to out)).supported)
    }

    @Test fun nativeApiBelow12_rejects() {
        val out = successNative.replace("rpc_backend_api_version=1.3", "rpc_backend_api_version=1.1")
        assertFalse(base(mapOf("nativeProbeOutput" to out)).supported)
    }

    @Test fun unconfirmedApi_rejects() {
        val out = successNative.replace("rpc_backend_api_version=1.3", "")
        assertFalse(base(mapOf("nativeProbeOutput" to out, "vulkanVersionCode" to 0)).supported)
    }

    @Test fun noComputeQueue_rejects() {
        val out = successNative.replace("rpc_backend_vk_compute=1", "rpc_backend_vk_compute=0")
        val r = base(mapOf("nativeProbeOutput" to out))
        assertFalse(r.supported)
        assertFalse(r.hasVulkanCompute)
    }

    @Test fun no16BitStorage_rejects() {
        val out = successNative.replace("rpc_backend_vk_16bit_storage=1", "rpc_backend_vk_16bit_storage=0")
        val r = base(mapOf("nativeProbeOutput" to out))
        assertFalse(r.supported)
        assertFalse(r.has16BitStorage)
    }

    @Test fun lowPushConstants_rejects() {
        val out = successNative.replace("rpc_backend_max_push_constants=256", "rpc_backend_max_push_constants=128")
        assertFalse(base(mapOf("nativeProbeOutput" to out)).supported)
    }

    @Test fun gpuDisabled_rejects() {
        val out = successNative.replace("rpc_backend_gpu_enabled=1", "rpc_backend_gpu_enabled=0")
        assertFalse(base(mapOf("nativeProbeOutput" to out)).supported)
    }

    @Test fun nativeExitSignal_rejects() {
        assertFalse(base(mapOf("nativeProbeExitCode" to 139)).supported)
    }

    @Test fun nativeTimeout_rejects() {
        assertFalse(base(mapOf("nativeProbeExitCode" to 124)).supported)
    }

    @Test fun deqpBelowBaseline_rejects() {
        assertFalse(base(mapOf("vulkanDeqpLevel" to 0x00000001)).supported)
    }

    @Test fun noNativeProbeAndLowVersion_rejects() {
        assertFalse(base(mapOf("nativeProbeOutput" to null, "vulkanVersionCode" to 0x00401000)).supported)
    }

    @Test fun happyPath_supported() {
        val r = base()
        assertTrue(r.supported)
        assertTrue(r.has16BitStorage)
        assertTrue(r.driverStable)
        assertEquals("1.3", r.vulkanApiVersion)
    }
}