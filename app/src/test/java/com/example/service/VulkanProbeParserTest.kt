package com.example.service

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class VulkanProbeParserTest {

    @Test
    fun `parse happy path reads strict rpc_backend lines`() {
        val out = """
            rpc_backend_device_name=Adreno (TM) 740
            rpc_backend_api_version=1.3
            rpc_backend_max_push_constants=256
            rpc_backend_vk_16bit_storage=1
            rpc_backend_gpu_enabled=1
            rpc_backend_driver_reliable=1
            rpc_backend_vk_compute=1
            rpc_backend_pipeline_cache_uuid=00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff
        """.trimIndent()
        val p = HardwareProbe.parsePhysicalDevicePropertiesOutput(out)
        assertEquals(256, p.maxPushConstantsSize)
        assertEquals(true, p.hasVkKhr16BitStorage)
        assertEquals(true, p.rpcBackendGpuEnabled)
        assertEquals(true, p.driverReliable)
        assertEquals(true, p.hasVulkanCompute)
        assertEquals(0x00403000, p.vulkanApiVersionCode)
        assertEquals("00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff", p.pipelineCacheUuid)
    }

    @Test
    fun `parse returns nulls for missing lines`() {
        val p = HardwareProbe.parsePhysicalDevicePropertiesOutput("rpc_backend_device_name=Foo")
        assertNull(p.maxPushConstantsSize)
        assertNull(p.hasVkKhr16BitStorage)
        assertNull(p.rpcBackendGpuEnabled)
        assertNull(p.driverReliable)
        assertNull(p.hasVulkanCompute)
        assertNull(p.vulkanApiVersionCode)
    }

    @Test
    fun `parse ignores freeform and malformed lines`() {
        val out = "ggml_vulkan: 0 = Mali-G76 | api=1.2\nnot_a_contract=5\nrpc_backend_api_version=not.a.number\nrpc_backend_max_push_constants=abc"
        val p = HardwareProbe.parsePhysicalDevicePropertiesOutput(out)
        assertNull(p.vulkanApiVersionCode)
        assertNull(p.maxPushConstantsSize)
    }

    @Test
    fun `parse handles blank and null`() {
        assertEquals(HardwareProbe.VulkanPhysicalDevicePropsParsed(), HardwareProbe.parsePhysicalDevicePropertiesOutput(null))
        assertEquals(HardwareProbe.VulkanPhysicalDevicePropsParsed(), HardwareProbe.parsePhysicalDevicePropertiesOutput(""))
        assertEquals(HardwareProbe.VulkanPhysicalDevicePropsParsed(), HardwareProbe.parsePhysicalDevicePropertiesOutput("   "))
    }
}