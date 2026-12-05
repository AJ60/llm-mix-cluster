package com.example.service

import java.io.File

enum class CacheAlertLevel {
    NORMAL,
    WARNING,
    CRITICAL,
    LOW_DEVICE_STORAGE
}

enum class EvictionTrigger(val label: String) {
    SHARD_WRITE("Shard Write"),
    CAP_CHANGED("Cap Lowered"),
    PERIODIC_CHECK("Periodic Check"),
    LOW_FLASH("Low Flash"),
    EXPIRED_AGE("Cache Age"),
    MANUAL_POLICY("Policy Run"),
    CLEAR_UNPINNED("Clear Unpinned")
}

enum class CacheAgeBucket(
    val label: String,
    val description: String,
    val minAgeHours: Int,
    val maxAgeHours: Int?
) {
    UNDER_24H("< 24h", "Accessed within 24 hours", 0, 24),
    DAYS_1_TO_3("1–3d", "Accessed 1 to 3 days ago", 24, 72),
    DAYS_3_TO_7("3–7d", "Accessed 3 to 7 days ago", 72, 168),
    OVER_7D("> 7d", "Unused for over 7 days", 168, null);

    fun containsAgeMs(ageMs: Long): Boolean {
        val clampedMs = ageMs.coerceAtLeast(0L)
        val minMs = minAgeHours.toLong() * 3_600_000L
        val maxMs = maxAgeHours?.let { it.toLong() * 3_600_000L }
        return clampedMs >= minMs && (maxMs == null || clampedMs < maxMs)
    }

    companion object {
        fun forAgeMs(ageMs: Long): CacheAgeBucket =
            entries.firstOrNull { it.containsAgeMs(ageMs) } ?: OVER_7D
    }
}

data class CacheAgeBucketUsage(
    val bucket: CacheAgeBucket,
    val bytes: Long,
    val sizeMb: Float,
    val sharePct: Float,
    val shardCount: Int,
    val modelKeys: List<String>,
    val modelNames: List<String>,
    val evictableShardCount: Int,
    val evictableBytes: Long,
    val protectedShardCount: Int
) {
    val evictableMb: Float
        get() = evictableBytes / (1024f * 1024f)
}

data class CachedModelUsage(
    val modelKey: String,
    val displayName: String,
    val bytes: Long,
    val sizeMb: Float,
    val shardCount: Int,
    val layerIndices: List<Int>,
    val layerSpanLabel: String,
    val sharePct: Float,
    val lastModifiedMs: Long,
    val hasCorruptShards: Boolean = false,
    val lastAccessedMs: Long = lastModifiedMs,
    val isActiveModel: Boolean = false,
    val isPinned: Boolean = false,
    val modelTypeLabel: String = "GGUF Model"
)

data class CacheIntegrityReport(
    val checkedAtMs: Long,
    val totalChecked: Int,
    val healthyShards: Int,
    val corruptFiles: List<String>,
    val orphanedManifests: List<String>,
    val summary: String
) {
    val hasIssues: Boolean
        get() = corruptFiles.isNotEmpty() || orphanedManifests.isNotEmpty()
}

data class CacheEvictionEvent(
    val timestampMs: Long,
    val trigger: EvictionTrigger,
    val evictedShardCount: Int,
    val freedBytes: Long,
    val affectedModels: List<String>,
    val skippedProtectedModels: Int,
    val resultingBytes: Long,
    val summary: String
) {
    val freedMb: Float
        get() = freedBytes / (1024f * 1024f)
}

data class EvictionPolicyConfig(
    val enabled: Boolean = true,
    val storageCapMb: Int = 2048,
    val targetHeadroomRatio: Float = 0.85f,
    val lowFlashEvictEnabled: Boolean = true,
    val lowFlashThresholdBytes: Long = 500L * 1024L * 1024L,
    val maxAgeEvictEnabled: Boolean = false,
    val maxCacheAgeHours: Int = 168,
    val maxCacheAgeMsOverride: Long? = null,
    val activeModelKey: String? = null,
    val pinnedModelKeys: Set<String> = emptySet(),
    val storageCapBytesOverride: Long? = null
) {
    fun effectiveCapBytes(): Long =
        storageCapBytesOverride?.coerceAtLeast(1L)
            ?: (storageCapMb.coerceIn(256, 8192).toLong() * 1024L * 1024L)

    fun effectiveTargetBytes(): Long =
        (effectiveCapBytes() * targetHeadroomRatio.coerceIn(0.5f, 0.99f)).toLong()

    fun effectiveMaxAgeMs(): Long =
        maxCacheAgeMsOverride?.coerceAtLeast(1L)
            ?: (maxCacheAgeHours.coerceIn(1, 2160).toLong() * 3_600_000L)
}

data class EvictionResult(
    val triggered: Boolean,
    val evictedShardCount: Int = 0,
    val freedBytes: Long = 0L,
    val evictedFiles: List<String> = emptyList(),
    val affectedModels: List<String> = emptyList(),
    val skippedProtectedCount: Int = 0,
    val remainingOverCap: Boolean = false,
    val event: CacheEvictionEvent? = null
) {
    val freedMb: Float
        get() = freedBytes / (1024f * 1024f)
}

data class TensorCacheStats(
    val cachedBytes: Long = 0L,
    val cachedMb: Float = 0f,
    val layerCount: Int = 0,
    val hitCount: Int = 0,
    val bandwidthSavedMb: Float = 0f,
    val isEnabled: Boolean = true,
    val statusLabel: String = "Ready (auto-caches layer shards on first run)",
    val storageCapMb: Int = 2048,
    val capUtilizationPct: Float = 0f,
    val deviceTotalBytes: Long = 0L,
    val deviceAvailableBytes: Long = 0L,
    val missCount: Int = 0,
    val hitRatePct: Int = 0,
    val modelCount: Int = 0,
    val models: List<CachedModelUsage> = emptyList(),
    val ageBuckets: List<CacheAgeBucketUsage> = emptyList(),
    val alertLevel: CacheAlertLevel = CacheAlertLevel.NORMAL,
    val lastVerifiedAtMs: Long? = null,
    val integrityReport: CacheIntegrityReport? = null,
    val autoEvictEnabled: Boolean = true,
    val targetHeadroomPct: Int = 85,
    val lowFlashThresholdMb: Int = 500,
    val recentEvictions: List<CacheEvictionEvent> = emptyList(),
    val allRemainingProtected: Boolean = false
) {
    val deviceAvailableGb: Float
        get() = deviceAvailableBytes / (1024f * 1024f * 1024f)

    val deviceTotalGb: Float
        get() = deviceTotalBytes / (1024f * 1024f * 1024f)

    val unpinnedModels: List<CachedModelUsage>
        get() = models.filter { !it.isActiveModel && !it.isPinned }

    val unpinnedBytes: Long
        get() = unpinnedModels.sumOf { it.bytes }

    val unpinnedMb: Float
        get() = unpinnedBytes / (1024f * 1024f)

    val unpinnedShardCount: Int
        get() = unpinnedModels.sumOf { it.shardCount }

    val protectedModelCount: Int
        get() = models.count { it.isActiveModel || it.isPinned }
}

data class ShardSpanCacheResult(
    val totalLayers: Int,
    val cachedLayers: List<Int>,
    val missingLayers: List<Int>,
    val allCached: Boolean,
    val hitRatePct: Int,
    val cachedBytes: Long
)

data class LayerResidency(
    val modelHash: String,
    val layerStart: Int,
    val layerEnd: Int,
    val assignmentEpoch: Long,
    val allCached: Boolean,
    val missingLayers: List<Int>,
    val cachedBytes: Long,
    val capability: String,
    val diskCacheMb: Double = cachedBytes / (1024.0 * 1024.0),
    val residentShardMb: Double = 0.0,
    val residentLayersVerified: Boolean = capability == "resident_rpc" && allCached
)

/**
 * Lightweight on-disk persistence for per-shard LRU access timestamps and recent eviction audit logs.
 */
internal object TensorCacheLedger {
    const val LRU_INDEX_FILE = "shard_lru_index.meta"
    const val EVICTION_HISTORY_FILE = "eviction_history.meta"
    private const val MAX_HISTORY_EVENTS = 15

    fun isInternalOrSentinelFile(fileName: String): Boolean {
        return fileName == LRU_INDEX_FILE ||
            fileName == EVICTION_HISTORY_FILE ||
            fileName.startsWith("ggml_rpc_ready_")
    }

    fun loadLruMap(cacheDir: File): MutableMap<String, Long> {
        val file = File(cacheDir, LRU_INDEX_FILE)
        val map = mutableMapOf<String, Long>()
        if (!file.exists()) return map
        runCatching {
            file.forEachLine { line ->
                val idx = line.lastIndexOf('=')
                if (idx > 0 && idx < line.lastIndex) {
                    val name = line.substring(0, idx)
                    val ts = line.substring(idx + 1).toLongOrNull()
                    if (ts != null) {
                        map[name] = ts
                    }
                }
            }
        }
        return map
    }

    fun saveLruMap(cacheDir: File, map: Map<String, Long>) {
        if (!cacheDir.exists()) cacheDir.mkdirs()
        val file = File(cacheDir, LRU_INDEX_FILE)
        runCatching {
            val content = map.entries.joinToString("\n") { (k, v) -> "$k=$v" }
            file.writeText(content)
        }
    }

    fun loadEvictionHistory(cacheDir: File): MutableList<CacheEvictionEvent> {
        val file = File(cacheDir, EVICTION_HISTORY_FILE)
        val events = mutableListOf<CacheEvictionEvent>()
        if (!file.exists()) return events
        runCatching {
            file.forEachLine { line ->
                val parts = line.split('|')
                if (parts.size >= 8) {
                    val ts = parts[0].toLongOrNull() ?: return@forEachLine
                    val trigger = runCatching { EvictionTrigger.valueOf(parts[1]) }
                        .getOrDefault(EvictionTrigger.PERIODIC_CHECK)
                    val shards = parts[2].toIntOrNull() ?: 0
                    val freed = parts[3].toLongOrNull() ?: 0L
                    val models = parts[4].split(',').map { it.trim() }.filter { it.isNotEmpty() }
                    val skipped = parts[5].toIntOrNull() ?: 0
                    val resulting = parts[6].toLongOrNull() ?: 0L
                    val summary = parts.subList(7, parts.size).joinToString("|")
                    events.add(
                        CacheEvictionEvent(
                            timestampMs = ts,
                            trigger = trigger,
                            evictedShardCount = shards,
                            freedBytes = freed,
                            affectedModels = models,
                            skippedProtectedModels = skipped,
                            resultingBytes = resulting,
                            summary = summary
                        )
                    )
                }
            }
        }
        return events.sortedByDescending { it.timestampMs }.take(MAX_HISTORY_EVENTS).toMutableList()
    }

    fun saveEvictionHistory(cacheDir: File, events: List<CacheEvictionEvent>) {
        if (!cacheDir.exists()) cacheDir.mkdirs()
        val file = File(cacheDir, EVICTION_HISTORY_FILE)
        val bounded = events.sortedByDescending { it.timestampMs }.take(MAX_HISTORY_EVENTS)
        runCatching {
            val serialized = bounded.joinToString("\n") { e ->
                val safeModels = e.affectedModels.joinToString(",") { it.replace('|', ' ').replace(',', ' ') }
                val safeSummary = e.summary.replace('\n', ' ')
                "${e.timestampMs}|${e.trigger.name}|${e.evictedShardCount}|${e.freedBytes}|$safeModels|${e.skippedProtectedModels}|${e.resultingBytes}|$safeSummary"
            }
            file.writeText(serialized)
        }
    }
}
