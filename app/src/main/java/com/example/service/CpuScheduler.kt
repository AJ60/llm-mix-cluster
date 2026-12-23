package com.example.service

object CpuScheduler {
    data class Core(val index: Int, val maxFreqKHz: Long)

    /**
     * Classify which core indices are "big" cores given their max frequencies.
     * A core is big when its max freq >= 85.5% of the peak. When frequencies are
     * missing or uniform (single distinct value), all cores are treated as big
     * (safe uniform fallback).
     */
    fun classifyBigCoreIndices(freqs: List<Long>): List<Int> {
        if (freqs.isEmpty()) return emptyList()
        val peak = freqs.maxOrNull() ?: 0L
        if (peak <= 0L) return emptyList()
        val distinct = freqs.filter { it > 0L }.distinct()
        if (distinct.size <= 1) {
            // Uniform topology: treat every core as schedulable.
            return freqs.indices.toList()
        }
        val threshold = (peak * 0.855).toLong()
        val big = freqs.mapIndexedNotNull { idx, f -> if (f >= threshold) idx else null }
        // Always keep at least one core schedulable.
        return if (big.isEmpty()) listOf(freqs.indices.maxOrNull() ?: 0) else big
    }

    /**
     * Build an OpenMP places string for the given big-core indices, e.g.
     * "{2},{3},{6},{7}". Returns "cores" when no indices are provided (uniform
     * fallback handled by the caller).
     */
    fun ompPlaces(indices: List<Int>): String {
        if (indices.isEmpty()) return "cores"
        return indices.sorted().joinToString(",") { "{$it}" }
    }

    /**
     * Build a GOMP_CPU_AFFINITY value (space-separated core indices).
     */
    fun gompAffinity(indices: List<Int>): String {
        if (indices.isEmpty()) return ""
        return indices.sorted().joinToString(" ")
    }

    /**
     * Returns true when the topology is uniform (no big/LITTLE distinction).
     */
    fun isUniform(freqs: List<Long>): Boolean {
        val distinct = freqs.filter { it > 0L }.distinct()
        return distinct.size <= 1
    }
}