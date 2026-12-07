package com.example.service

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class MultiModelShardPlannerTest {

    private val device = MultiModelShardPlanner.Device(
        gpuAvailable = true, gpuVramMb = 4096, cpuRamMb = 8192
    )

    @Test
    fun `places largest model on GPU first and fills CPU with remainder`() {
        val models = listOf(
            MultiModelShardPlanner.Model("big", sizeMb = 3000, layers = 20),
            MultiModelShardPlanner.Model("small", sizeMb = 1000, layers = 8)
        )
        val plan = MultiModelShardPlanner.plan(device, models)
        assertEquals(2, plan.assignments.count { it.backend == MultiModelShardPlanner.Backend.GPU })
        assertTrue(plan.unplaced.isEmpty())
        assertEquals(4000, plan.gpuUsedMb)
        assertEquals(0, plan.cpuUsedMb)
    }

    @Test
    fun `overflow goes to CPU when GPU full`() {
        val models = listOf(
            MultiModelShardPlanner.Model("a", sizeMb = 5000, layers = 30)
        )
        val plan = MultiModelShardPlanner.plan(device, models)
        assertEquals(MultiModelShardPlanner.Backend.CPU, plan.assignments.first().backend)
        assertEquals(5000, plan.cpuUsedMb)
        assertEquals(0, plan.gpuUsedMb)
    }

    @Test
    fun `reports unplaced when neither backend has room`() {
        val dev = MultiModelShardPlanner.Device(gpuAvailable = true, gpuVramMb = 100, cpuRamMb = 100)
        val models = listOf(MultiModelShardPlanner.Model("huge", sizeMb = 500, layers = 10))
        val plan = MultiModelShardPlanner.plan(dev, models)
        assertEquals(listOf("huge"), plan.unplaced)
        assertTrue(plan.assignments.isEmpty())
    }

    @Test
    fun `no GPU uses CPU for all`() {
        val dev = MultiModelShardPlanner.Device(gpuAvailable = false, gpuVramMb = 0, cpuRamMb = 8192)
        val models = listOf(
            MultiModelShardPlanner.Model("m1", sizeMb = 2000, layers = 12),
            MultiModelShardPlanner.Model("m2", sizeMb = 1000, layers = 6)
        )
        val plan = MultiModelShardPlanner.plan(dev, models)
        assertTrue(plan.assignments.all { it.backend == MultiModelShardPlanner.Backend.CPU })
        assertTrue(plan.unplaced.isEmpty())
    }

    @Test
    fun `layersFor sums per backend`() {
        val models = listOf(
            MultiModelShardPlanner.Model("g", sizeMb = 1000, layers = 10),
            MultiModelShardPlanner.Model("c", sizeMb = 1000, layers = 5)
        )
        val dev = MultiModelShardPlanner.Device(gpuAvailable = true, gpuVramMb = 1000, cpuRamMb = 1000)
        val plan = MultiModelShardPlanner.plan(dev, models)
        assertEquals(10, MultiModelShardPlanner.layersFor(plan, MultiModelShardPlanner.Backend.GPU))
    }

    @Test
    fun `isComplete false when unplaced`() {
        val dev = MultiModelShardPlanner.Device(gpuAvailable = true, gpuVramMb = 100, cpuRamMb = 100)
        val plan = MultiModelShardPlanner.plan(dev, listOf(MultiModelShardPlanner.Model("x", sizeMb = 500, layers = 1)))
        assertEquals(false, MultiModelShardPlanner.isComplete(plan))
    }
}
