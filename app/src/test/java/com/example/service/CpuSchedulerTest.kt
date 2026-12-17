package com.example.service

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class CpuSchedulerTest {
    @Test
    fun `uniform topology treats all cores as big`() {
        val freqs = listOf(2000000L, 2000000L, 2000000L, 2000000L)
        assertEquals(listOf(0, 1, 2, 3), CpuScheduler.classifyBigCoreIndices(freqs))
        assertTrue(CpuScheduler.isUniform(freqs))
    }

    @Test
    fun `big LITTLE topology selects only big cores`() {
        val freqs = listOf(2800000L, 2800000L, 1800000L, 1800000L)
        assertEquals(listOf(0, 1), CpuScheduler.classifyBigCoreIndices(freqs))
        org.junit.Assert.assertFalse(CpuScheduler.isUniform(freqs))
    }

    @Test
    fun `empty freqs yields empty indices`() {
        assertEquals(emptyList<Int>(), CpuScheduler.classifyBigCoreIndices(emptyList()))
    }

    @Test
    fun `single distinct freq is uniform`() {
        val freqs = listOf(1500000L, 1500000L)
        assertEquals(listOf(0, 1), CpuScheduler.classifyBigCoreIndices(freqs))
        assertTrue(CpuScheduler.isUniform(freqs))
    }

    @Test
    fun `ompPlaces formats indices`() {
        assertEquals("{0},{2},{3}", CpuScheduler.ompPlaces(listOf(3, 0, 2)))
        assertEquals("cores", CpuScheduler.ompPlaces(emptyList()))
    }

    @Test
    fun `gompAffinity formats indices`() {
        assertEquals("0 2 3", CpuScheduler.gompAffinity(listOf(3, 0, 2)))
        assertEquals("", CpuScheduler.gompAffinity(emptyList()))
    }

    @Test
    fun `tight big LITTLE ratio excludes little cores cleanly`() {
        val sd675Freqs = listOf(
            1708800L, 1708800L, 1708800L, 1708800L,
            1708800L, 1708800L, 2016000L, 2016000L
        )
        val bigIndices = CpuScheduler.classifyBigCoreIndices(sd675Freqs)
        assertEquals(listOf(6, 7), bigIndices)

        val sd675Cpu = HardwareProbe.CpuProbeResult(
            bigCoreCount = bigIndices.size,
            totalCoreCount = 8,
            hasDotProd = true,
            hasI8mm = false,
            featuresSummary = "ARMv8-A NEON + ASIMDDP (DotProd)",
            bigCoreIndices = bigIndices
        )
        val thermal = ThermalScalingPolicy.evaluate(
            internalHeatC = 32.0f,
            batteryTempC = 31.0f,
            totalCores = 8,
            bigCores = bigIndices.size,
            totalRamMb = 4096L
        )
        assertEquals(
            2,
            RpcInitializer.resolveOptimalNeonThreadCount(sd675Cpu, thermal, legacyHardwareMode = false)
        )
    }

    @Test
    fun `fallback keeps at least one core`() {
        val freqs = listOf(1000L, 2000L) // first below threshold of peak 2000 (80%=1600)
        assertEquals(listOf(1), CpuScheduler.classifyBigCoreIndices(freqs))
    }
}