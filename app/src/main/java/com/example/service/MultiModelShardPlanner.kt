package com.example.service

/**
 * Plans how a set of models should be sharded across the GPU and CPU backends of a
 * single worker device ("multi-model GPU+CPU sharding").
 *
 * A model is never split below a whole layer; instead each model is assigned to the
 * backend (GPU or CPU) that has enough free capacity for its full size. When neither
 * backend can hold a model it is reported as unplaced so the caller can shed layers or
 * skip it. GPU is preferred when available and has free VRAM, otherwise CPU RAM is used.
 *
 * This is a pure, side-effect-free planner so it can be unit-tested without Android.
 */
object MultiModelShardPlanner {

    // Aliases for callers/tests that use alternate names.
    typealias GpuCpuShardPlanner = MultiModelShardPlanner
    typealias ModelShardCoordinator = MultiModelShardPlanner

    enum class Backend { GPU, CPU }

    data class Model(
        val id: String,
        val name: String = id,
        val sizeMb: Int,
        val layers: Int = 0
    )

    data class Device(
        val gpuAvailable: Boolean,
        val gpuVramMb: Int,
        val cpuRamMb: Int
    )

    data class Assignment(
        val modelId: String,
        val backend: Backend,
        val layers: Int,
        val shardMb: Int,
        val reason: String
    )

    data class Plan(
        val assignments: List<Assignment>,
        val unplaced: List<String>,
        val gpuUsedMb: Int,
        val cpuUsedMb: Int
    )

    /**
     * Produce a sharding plan. Models are processed largest-first (best-fit bin
     * packing) to avoid fragmenting capacity with small models.
     */
    fun plan(device: Device, models: List<Model>): Plan {
        val gpuCap = if (device.gpuAvailable) device.gpuVramMb.coerceAtLeast(0) else 0
        val cpuCap = device.cpuRamMb.coerceAtLeast(0)

        var gpuUsed = 0
        var cpuUsed = 0
        val assignments = mutableListOf<Assignment>()
        val unplaced = mutableListOf<String>()

        val ordered = models.sortedByDescending { it.sizeMb }

        for (m in ordered) {
            val size = m.sizeMb.coerceAtLeast(0)
            val layers = m.layers.coerceAtLeast(0)
            // Prefer GPU when it has room.
            if (device.gpuAvailable && gpuUsed + size <= gpuCap && size > 0) {
                assignments += Assignment(m.id, Backend.GPU, layers, size,
                    "GPU has ${gpuCap - gpuUsed - size} MB free after placement")
                gpuUsed += size
            } else if (cpuUsed + size <= cpuCap && size > 0) {
                assignments += Assignment(m.id, Backend.CPU, layers, size,
                    "CPU has ${cpuCap - cpuUsed - size} MB free after placement")
                cpuUsed += size
            } else if (size == 0) {
                // Zero-size model: place on CPU without consuming capacity.
                assignments += Assignment(m.id, Backend.CPU, layers, 0, "zero-size model")
            } else {
                unplaced += m.id
            }
        }

        return Plan(assignments, unplaced, gpuUsed, cpuUsed)
    }

    /** Convenience: total layers assigned to a backend. */
    fun layersFor(plan: Plan, backend: Backend): Int =
        plan.assignments.filter { it.backend == backend }.sumOf { it.layers }

    /** Convenience: whether every model was placed. */
    fun isComplete(plan: Plan): Boolean = plan.unplaced.isEmpty()
}
