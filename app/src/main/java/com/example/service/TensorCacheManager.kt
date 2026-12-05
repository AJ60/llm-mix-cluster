package com.example.service

import android.content.Context
import android.os.StatFs
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream

/**
 * Persistent local flash/RAM cache for streamed GGUF model layer weights and KV buffers,
 * governed by an automated per-shard LRU eviction policy with headroom hysteresis and
 * active/pinned model protection.
 */
object TensorCacheManager {

    private const val CACHE_DIR_NAME = "silica_tensor_cache"
    private const val LOW_STORAGE_THRESHOLD_BYTES = 512L * 1024L * 1024L
    private const val MAX_IN_MEMORY_EVENTS = 15
    private val STANDALONE_CACHE_DIR = File("/data/local/tmp/silica_tensor_cache")

    private val LAYER_BIN_REGEX = Regex("^(.+)_layer_(\\d+)\\.bin$")
    private val SHORT_LAYER_BIN_REGEX = Regex("^(.+)_L(\\d+)\\.bin$")
    private val LAYER_GGUF_REGEX = Regex("^(.+)\\.layer_(\\d+)\\.gguf$")
    private val SHARD_INDEX_META_REGEX = Regex("^(.+)_shard_index\\.meta$")
    private val RESIDENCY_META_REGEX = Regex("^(.+)_residency\\.meta$")

    private val KNOWN_PRESET_NAMES = mapOf(
        "small-1_5b" to "Qwen2.5-1.5B-Instruct",
        "small-1.5b" to "Qwen2.5-1.5B-Instruct",
        "qwen2_5-3b-q4" to "Qwen2.5-3B-Instruct",
        "qwen2.5-3b-q4" to "Qwen2.5-3B-Instruct",
        "llama-3_2-3b-q4" to "Llama-3.2-3B-Instruct",
        "llama-3.2-3b-q4" to "Llama-3.2-3B-Instruct",
        "phi-3_5-mini-q4" to "Phi-3.5-Mini-Instruct",
        "phi-3.5-mini-q4" to "Phi-3.5-Mini-Instruct",
        "qwen2_5-7b-q4" to "Qwen2.5-7B-Instruct",
        "qwen2.5-7b-q4" to "Qwen2.5-7B-Instruct",
        "llama-3_1-8b-q4" to "Llama-3.1-8B-Instruct",
        "llama-3.1-8b-q4" to "Llama-3.1-8B-Instruct"
    )

    private val policyLock = Any()

    @Volatile
    private var totalHits = 0

    @Volatile
    private var totalMisses = 0

    @Volatile
    private var totalBandwidthSavedBytes = 0L

    @Volatile
    private var lastIntegrityReport: CacheIntegrityReport? = null

    @Volatile
    private var runtimePolicyConfig: EvictionPolicyConfig = EvictionPolicyConfig()

    private var lruLedgerLoaded = false
    private val lruAccessMap = mutableMapOf<String, Long>()
    private var historyLoaded = false
    private val evictionHistory = mutableListOf<CacheEvictionEvent>()

    fun updateRuntimePolicyConfig(config: EvictionPolicyConfig) {
        runtimePolicyConfig = config
    }

    fun getRuntimePolicyConfig(): EvictionPolicyConfig = runtimePolicyConfig

    fun getCacheDir(context: Context): File {
        val dir = File(context.cacheDir, CACHE_DIR_NAME)
        if (!dir.exists()) {
            dir.mkdirs()
        }
        return dir
    }

    fun sanitizeModelKey(modelId: String): String =
        modelId.replace(Regex("[^a-zA-Z0-9_-]"), "_")

    fun getCachedLayerFile(context: Context, modelId: String, layerIndex: Int): File {
        val safeModel = sanitizeModelKey(modelId)
        return File(getCacheDir(context), "${safeModel}_layer_${layerIndex}.bin")
    }

    /**
     * Resolves existing cached layer file across app internal cache and standalone /data/local/tmp cache.
     */
    fun findCachedLayerFile(context: Context, modelId: String, layerIndex: Int): File? {
        val safeModel = sanitizeModelKey(modelId)
        val candidates = listOf(
            File(getCacheDir(context), "${safeModel}_layer_${layerIndex}.bin"),
            File(getCacheDir(context), "${safeModel}_L${layerIndex}.bin"),
            File(getCacheDir(context), "${safeModel}.layer_${layerIndex}.gguf"),
            File(STANDALONE_CACHE_DIR, "${safeModel}_layer_${layerIndex}.bin"),
            File(STANDALONE_CACHE_DIR, "${safeModel}_L${layerIndex}.bin"),
            File(STANDALONE_CACHE_DIR, "${safeModel}.layer_${layerIndex}.gguf"),
            File(STANDALONE_CACHE_DIR, "layer_${layerIndex}.bin")
        )
        return candidates.firstOrNull { it.exists() && it.isFile && it.length() > 0L }
    }

    fun hasLayerCached(context: Context, modelId: String, layerIndex: Int): Boolean {
        val file = findCachedLayerFile(context, modelId, layerIndex)
        val exists = file != null && file.exists() && file.length() > 0L
        if (exists && file != null) {
            totalHits++
            totalBandwidthSavedBytes += file.length()
            recordShardAccess(context, file.name)
        } else {
            totalMisses++
        }
        return exists
    }

    /**
     * Verifies layer range [layerStart..layerEnd] on local flash storage before streaming.
     */
    fun checkLayerRangeCached(
        context: Context,
        modelId: String,
        layerStart: Int,
        layerEnd: Int
    ): ShardSpanCacheResult {
        if (layerEnd < layerStart || layerStart < 0) {
            return ShardSpanCacheResult(0, emptyList(), emptyList(), true, 100, 0L)
        }
        val total = layerEnd - layerStart + 1
        val cached = mutableListOf<Int>()
        val missing = mutableListOf<Int>()
        var bytes = 0L

        for (idx in layerStart..layerEnd) {
            val f = findCachedLayerFile(context, modelId, idx)
            if (f != null) {
                cached.add(idx)
                bytes += f.length()
                recordShardAccess(context, f.name)
            } else {
                missing.add(idx)
            }
        }

        val allCached = missing.isEmpty()
        val hitRate = if (total > 0) (cached.size * 100) / total else 100
        return ShardSpanCacheResult(total, cached, missing, allCached, hitRate, bytes)
    }

    fun putLayerData(
        context: Context,
        modelId: String,
        layerIndex: Int,
        data: ByteArray,
        policyConfig: EvictionPolicyConfig? = null
    ): File {
        val file = getCachedLayerFile(context, modelId, layerIndex)
        FileOutputStream(file).use { fos ->
            fos.write(data)
            fos.flush()
        }
        recordShardAccess(context, file.name)

        val effectivePolicy = policyConfig ?: runtimePolicyConfig
        if (effectivePolicy.enabled) {
            enforceEvictionPolicy(
                context = context,
                trigger = EvictionTrigger.SHARD_WRITE,
                config = effectivePolicy
            )
        }
        return file
    }

    fun readLayerData(context: Context, modelId: String, layerIndex: Int): ByteArray? {
        val file = getCachedLayerFile(context, modelId, layerIndex)
        if (!file.exists() || file.length() == 0L) {
            totalMisses++
            return null
        }
        totalHits++
        totalBandwidthSavedBytes += file.length()
        recordShardAccess(context, file.name)
        return FileInputStream(file).use { fis -> fis.readBytes() }
    }

    fun recordShardAccess(context: Context, fileName: String, timestampMs: Long = System.currentTimeMillis()) {
        if (TensorCacheLedger.isInternalOrSentinelFile(fileName)) return
        synchronized(policyLock) {
            val dir = getCacheDir(context)
            ensureLedgerLoadedLocked(dir)
            lruAccessMap[fileName] = timestampMs
            TensorCacheLedger.saveLruMap(dir, lruAccessMap)
        }
    }

    /**
     * Persists a compact shard manifest header when a model shard is bound locally so
     * reconnects can verify layer alignment before streaming full weight blocks.
     */
    fun writeShardIndexEntry(
        context: Context,
        modelId: String,
        layerStart: Int,
        layerEnd: Int,
        safeCapMb: Long
    ) {
        if (layerEnd < layerStart) return
        val safeModel = sanitizeModelKey(modelId)
        val manifest = File(getCacheDir(context), "${safeModel}_shard_index.meta")
        val content = "model=$modelId\nlayers=$layerStart..$layerEnd\nsafeCapMb=$safeCapMb\nupdated=${System.currentTimeMillis()}\n"
        runCatching { manifest.writeText(content) }
    }

    fun resolveResidency(
        context: Context,
        modelHash: String,
        layerStart: Int,
        layerEnd: Int,
        assignmentEpoch: Long,
        capability: String
    ): LayerResidency {
        val result = checkLayerRangeCached(context, modelHash, layerStart, layerEnd)
        val diskMb = result.cachedBytes / (1024.0 * 1024.0)
        val isNativeResident = capability == "resident_rpc"
        return LayerResidency(
            modelHash = modelHash,
            layerStart = layerStart,
            layerEnd = layerEnd,
            assignmentEpoch = assignmentEpoch,
            allCached = result.allCached,
            missingLayers = result.missingLayers,
            cachedBytes = result.cachedBytes,
            capability = capability,
            diskCacheMb = diskMb,
            residentShardMb = 0.0,
            residentLayersVerified = isNativeResident && result.allCached
        )
    }

    fun writeResidencyManifest(
        context: Context,
        residency: LayerResidency
    ) {
        val safeModel = sanitizeModelKey(residency.modelHash)
        val manifest = File(getCacheDir(context), "${safeModel}_residency.meta")
        runCatching {
            manifest.writeText(
                "modelHash=${residency.modelHash}\n" +
                    "layers=${residency.layerStart}..${residency.layerEnd}\n" +
                    "epoch=${residency.assignmentEpoch}\n" +
                    "capability=${residency.capability}\n" +
                    "allCached=${residency.allCached}\n" +
                    "updated=${System.currentTimeMillis()}\n"
            )
        }
    }

    /**
     * Enforces the automated LRU eviction policy.
     * Triggers when:
     * 1. Cached bytes exceed the configured cap, OR
     * 2. lowFlashEvictEnabled is on and available flash drops below lowFlashThresholdBytes, OR
     * 3. maxAgeEvictEnabled is on and unprotected shards are older than effectiveMaxAgeMs().
     * Active model, pinned models, and RPC sentinels always remain protected.
     */
    fun enforceEvictionPolicy(
        context: Context,
        trigger: EvictionTrigger = EvictionTrigger.PERIODIC_CHECK,
        config: EvictionPolicyConfig = runtimePolicyConfig,
        overrideAvailableBytesForTest: Long? = null,
        nowMsForTest: Long = System.currentTimeMillis()
    ): EvictionResult = synchronized(policyLock) {
        if (!config.enabled) {
            return EvictionResult(triggered = false)
        }
        val dir = getCacheDir(context)
        if (!dir.exists()) return EvictionResult(triggered = false)

        ensureLedgerLoadedLocked(dir)
        ensureHistoryLoadedLocked(dir)

        val cacheFiles = listManagedCacheFiles(dir)
        if (cacheFiles.isEmpty()) return EvictionResult(triggered = false)

        val currentTotalBytes = cacheFiles.sumOf { it.length() }
        val capBytes = config.effectiveCapBytes()
        val (queriedAvail, _) = queryDeviceStorage(dir)
        val availableBytes = overrideAvailableBytesForTest ?: queriedAvail

        val overCap = currentTotalBytes > capBytes
        val lowFlash = config.lowFlashEvictEnabled &&
            availableBytes in 1L until config.lowFlashThresholdBytes

        val activeSanitized = config.activeModelKey?.takeIf { it.isNotBlank() }?.let { sanitizeModelKey(it) }
        val pinnedSanitized = config.pinnedModelKeys.map { sanitizeModelKey(it) }.toSet()
        val manifestNames = extractManifestModelNames(cacheFiles.filter { it.name.endsWith(".meta") })

        val shardFiles = cacheFiles.filter { !it.name.endsWith(".meta") }
        val protectedModels = mutableSetOf<String>()
        val candidates = mutableListOf<Pair<File, Long>>()

        for (file in shardFiles) {
            val id = parseCacheFileIdentity(file.name)
            val isProtected = (activeSanitized != null && id.modelKey == activeSanitized) ||
                (id.modelKey in pinnedSanitized)
            if (isProtected) {
                protectedModels.add(id.modelKey)
            } else {
                val lastAccess = lruAccessMap[file.name] ?: file.lastModified()
                candidates.add(file to lastAccess)
            }
        }

        // True LRU order: oldest access timestamp first, tie-broken deterministically by filename
        candidates.sortWith(compareBy<Pair<File, Long>>({ it.second }, { it.first.name }))

        val maxAgeMs = config.effectiveMaxAgeMs()
        val expiredCandidates = if (config.maxAgeEvictEnabled) {
            candidates.filter { (_, lastAccess) ->
                lastAccess > 0L && (nowMsForTest - lastAccess) > maxAgeMs
            }
        } else {
            emptyList()
        }
        val hasExpired = expiredCandidates.isNotEmpty()

        if (!overCap && !lowFlash && !hasExpired) {
            return EvictionResult(triggered = false)
        }

        val effectiveTrigger = when {
            !overCap && !lowFlash && hasExpired && trigger != EvictionTrigger.MANUAL_POLICY ->
                EvictionTrigger.EXPIRED_AGE
            !overCap && lowFlash && trigger != EvictionTrigger.MANUAL_POLICY ->
                EvictionTrigger.LOW_FLASH
            else -> trigger
        }

        val capTargetBytes = config.effectiveTargetBytes()
        val targetBytes = when {
            lowFlash -> {
                val neededForFlash = (config.lowFlashThresholdBytes - availableBytes).coerceAtLeast(0L)
                minOf(capTargetBytes, (currentTotalBytes - neededForFlash).coerceAtLeast(0L))
            }
            overCap -> capTargetBytes
            else -> currentTotalBytes // Age-only eviction does not force extra LRU trimming
        }

        var runningBytes = currentTotalBytes
        var freedBytes = 0L
        val evictedFiles = mutableListOf<String>()
        val evictedSet = mutableSetOf<String>()
        val affectedModelKeys = linkedSetOf<String>()
        val affectedDisplayNames = linkedSetOf<String>()

        fun evictCandidate(file: File) {
            val size = file.length()
            val id = parseCacheFileIdentity(file.name)
            if (runCatching { file.delete() }.getOrDefault(false)) {
                runningBytes = (runningBytes - size).coerceAtLeast(0L)
                freedBytes += size
                evictedFiles.add(file.name)
                evictedSet.add(file.name)
                lruAccessMap.remove(file.name)
                affectedModelKeys.add(id.modelKey)
                affectedDisplayNames.add(resolveDisplayName(id.modelKey, manifestNames))
            }
        }

        // Phase 1: Evict unprotected shards that exceed max cache age limit
        var expiredEvictedCount = 0
        for ((file, _) in expiredCandidates) {
            evictCandidate(file)
            if (file.name in evictedSet) expiredEvictedCount++
        }

        // Phase 2: If over cap or low flash, evict remaining oldest LRU shards down to target headroom
        if (overCap || lowFlash) {
            for ((file, _) in candidates) {
                if (file.name in evictedSet) continue
                if (runningBytes <= targetBytes) break
                evictCandidate(file)
            }
        }

        // Remove orphaned manifests for any affected model that now has zero remaining shards
        if (affectedModelKeys.isNotEmpty()) {
            val remainingModelKeys = listManagedCacheFiles(dir)
                .filter { !it.name.endsWith(".meta") }
                .map { parseCacheFileIdentity(it.name).modelKey }
                .toSet()

            for (meta in listManagedCacheFiles(dir).filter { it.name.endsWith(".meta") }) {
                val id = parseCacheFileIdentity(meta.name)
                if (id.modelKey in affectedModelKeys && id.modelKey !in remainingModelKeys) {
                    val metaLen = meta.length()
                    if (runCatching { meta.delete() }.getOrDefault(false)) {
                        runningBytes = (runningBytes - metaLen).coerceAtLeast(0L)
                        freedBytes += metaLen
                    }
                }
            }
        }

        // Prune dead LRU ledger keys & persist
        if (evictedFiles.isNotEmpty()) {
            TensorCacheLedger.saveLruMap(dir, lruAccessMap)
        }

        val stillOverCap = runningBytes > capBytes
        val freedMb = freedBytes / (1024f * 1024f)
        val summary = when {
            evictedFiles.isNotEmpty() -> {
                val reasonLabel = when {
                    !overCap && !lowFlash && expiredEvictedCount > 0 -> "expired"
                    lowFlash && !overCap -> "low-flash"
                    else -> "LRU"
                }
                val suffix = if (protectedModels.isNotEmpty() && stillOverCap) {
                    " (${protectedModels.size} protected model skipped)"
                } else ""
                "Auto-evicted ${evictedFiles.size} $reasonLabel shard(s) • ${"%.1f".format(freedMb)} MB freed$suffix"
            }
            protectedModels.isNotEmpty() -> {
                "Policy skipped: ${protectedModels.size} active/pinned model(s) protected"
            }
            else -> "No evictable shards found"
        }

        val event = if (evictedFiles.isNotEmpty() || (protectedModels.isNotEmpty() && trigger != EvictionTrigger.PERIODIC_CHECK)) {
            CacheEvictionEvent(
                timestampMs = nowMsForTest,
                trigger = effectiveTrigger,
                evictedShardCount = evictedFiles.size,
                freedBytes = freedBytes,
                affectedModels = affectedDisplayNames.toList(),
                skippedProtectedModels = protectedModels.size,
                resultingBytes = runningBytes,
                summary = summary
            ).also { e ->
                evictionHistory.add(0, e)
                while (evictionHistory.size > MAX_IN_MEMORY_EVENTS) {
                    evictionHistory.removeAt(evictionHistory.lastIndex)
                }
                TensorCacheLedger.saveEvictionHistory(dir, evictionHistory)
            }
        } else null

        EvictionResult(
            triggered = true,
            evictedShardCount = evictedFiles.size,
            freedBytes = freedBytes,
            evictedFiles = evictedFiles,
            affectedModels = affectedDisplayNames.toList(),
            skippedProtectedCount = protectedModels.size,
            remainingOverCap = stillOverCap,
            event = event
        )
    }

    /**
     * Bulk-evicts all cached shards and manifests that are neither pinned nor belonging to the
     * currently active model, preserving runtime RPC sentinel files and logging a single
     * CLEAR_UNPINNED audit event.
     */
    fun evictUnpinnedModels(
        context: Context,
        config: EvictionPolicyConfig = runtimePolicyConfig
    ): EvictionResult = synchronized(policyLock) {
        val dir = getCacheDir(context)
        if (!dir.exists()) return EvictionResult(triggered = false)

        ensureLedgerLoadedLocked(dir)
        ensureHistoryLoadedLocked(dir)

        val cacheFiles = listManagedCacheFiles(dir)
        if (cacheFiles.isEmpty()) return EvictionResult(triggered = false)

        val activeSanitized = config.activeModelKey?.takeIf { it.isNotBlank() }?.let { sanitizeModelKey(it) }
        val pinnedSanitized = config.pinnedModelKeys.map { sanitizeModelKey(it) }.toSet()
        val manifestNames = extractManifestModelNames(cacheFiles.filter { it.name.endsWith(".meta") })

        val protectedModels = mutableSetOf<String>()
        val affectedDisplayNames = linkedSetOf<String>()
        val evictedShardFiles = mutableListOf<String>()
        var freedBytes = 0L
        var removedAnyFile = false

        for (file in cacheFiles) {
            val id = parseCacheFileIdentity(file.name)
            val isProtected = (activeSanitized != null && id.modelKey == activeSanitized) ||
                (id.modelKey in pinnedSanitized)
            if (isProtected) {
                protectedModels.add(id.modelKey)
                continue
            }
            val size = file.length()
            if (runCatching { file.delete() }.getOrDefault(false)) {
                removedAnyFile = true
                freedBytes += size
                lruAccessMap.remove(file.name)
                if (!id.isManifest) {
                    evictedShardFiles.add(file.name)
                }
                affectedDisplayNames.add(resolveDisplayName(id.modelKey, manifestNames))
            }
        }

        if (removedAnyFile) {
            TensorCacheLedger.saveLruMap(dir, lruAccessMap)
            if (lastIntegrityReport != null) {
                verifyIntegrity(context)
            }
        }

        val remainingBytes = listManagedCacheFiles(dir).sumOf { it.length() }
        val stillOverCap = remainingBytes > config.effectiveCapBytes()
        val freedMb = freedBytes / (1024f * 1024f)

        val event = if (removedAnyFile) {
            val modelCount = affectedDisplayNames.size
            val summary = buildString {
                append("Cleared $modelCount unpinned model(s) (${evictedShardFiles.size} shards) • ${"%.1f".format(freedMb)} MB freed")
                if (protectedModels.isNotEmpty()) {
                    append(" (${protectedModels.size} protected kept)")
                }
            }
            CacheEvictionEvent(
                timestampMs = System.currentTimeMillis(),
                trigger = EvictionTrigger.CLEAR_UNPINNED,
                evictedShardCount = evictedShardFiles.size,
                freedBytes = freedBytes,
                affectedModels = affectedDisplayNames.toList(),
                skippedProtectedModels = protectedModels.size,
                resultingBytes = remainingBytes,
                summary = summary
            ).also { e ->
                evictionHistory.add(0, e)
                while (evictionHistory.size > MAX_IN_MEMORY_EVENTS) {
                    evictionHistory.removeAt(evictionHistory.lastIndex)
                }
                TensorCacheLedger.saveEvictionHistory(dir, evictionHistory)
            }
        } else null

        EvictionResult(
            triggered = removedAnyFile,
            evictedShardCount = evictedShardFiles.size,
            freedBytes = freedBytes,
            evictedFiles = evictedShardFiles,
            affectedModels = affectedDisplayNames.toList(),
            skippedProtectedCount = protectedModels.size,
            remainingOverCap = stillOverCap,
            event = event
        )
    }

    /**
     * Evicts unprotected shards whose last-access age falls inside [bucket], keeping active
     * and pinned model shards shielded and recording an Eviction Activity log entry.
     */
    fun evictShardsInAgeBucket(
        context: Context,
        bucket: CacheAgeBucket,
        config: EvictionPolicyConfig = runtimePolicyConfig,
        nowMsForTest: Long = System.currentTimeMillis()
    ): EvictionResult = synchronized(policyLock) {
        val dir = getCacheDir(context)
        if (!dir.exists()) return EvictionResult(triggered = false)
        ensureLedgerLoadedLocked(dir)
        ensureHistoryLoadedLocked(dir)

        val cacheFiles = listManagedCacheFiles(dir)
        if (cacheFiles.isEmpty()) return EvictionResult(triggered = false)

        val manifestNames = extractManifestModelNames(cacheFiles.filter { it.name.endsWith(".meta") })
        val activeSanitized = config.activeModelKey?.takeIf { it.isNotBlank() }?.let { sanitizeModelKey(it) }
        val pinnedSanitized = config.pinnedModelKeys.map { sanitizeModelKey(it) }.toSet()

        val protectedModels = linkedSetOf<String>()
        val affectedModelKeys = linkedSetOf<String>()
        val affectedDisplayNames = linkedSetOf<String>()
        val evictedShardFiles = mutableListOf<String>()
        var freedBytes = 0L

        for (file in cacheFiles) {
            val id = parseCacheFileIdentity(file.name)
            if (id.isManifest || file.name.endsWith(".tmp")) continue
            val lastAccess = lruAccessMap[file.name] ?: file.lastModified()
            val ageMs = (nowMsForTest - lastAccess).coerceAtLeast(0L)
            if (!bucket.containsAgeMs(ageMs)) continue

            val isProtected = (activeSanitized != null && id.modelKey == activeSanitized) ||
                (id.modelKey in pinnedSanitized)
            if (isProtected) {
                protectedModels.add(id.modelKey)
                continue
            }

            val size = file.length()
            if (runCatching { file.delete() }.getOrDefault(false)) {
                freedBytes += size
                lruAccessMap.remove(file.name)
                evictedShardFiles.add(file.name)
                affectedModelKeys.add(id.modelKey)
                affectedDisplayNames.add(resolveDisplayName(id.modelKey, manifestNames))
            }
        }

        // Remove orphaned manifests for models that now have zero remaining shards
        if (affectedModelKeys.isNotEmpty()) {
            val remainingFiles = listManagedCacheFiles(dir)
            val remainingShardModels = remainingFiles
                .filter { !it.name.endsWith(".meta") }
                .map { parseCacheFileIdentity(it.name).modelKey }
                .toSet()
            for (meta in remainingFiles.filter { it.name.endsWith(".meta") }) {
                val id = parseCacheFileIdentity(meta.name)
                if (id.modelKey in affectedModelKeys && id.modelKey !in remainingShardModels) {
                    val len = meta.length()
                    if (runCatching { meta.delete() }.getOrDefault(false)) {
                        freedBytes += len
                        lruAccessMap.remove(meta.name)
                    }
                }
            }
            TensorCacheLedger.saveLruMap(dir, lruAccessMap)
            if (lastIntegrityReport != null) {
                verifyIntegrity(context)
            }
        }

        val remainingBytes = listManagedCacheFiles(dir).sumOf { it.length() }
        val stillOverCap = remainingBytes > config.effectiveCapBytes()
        val freedMb = freedBytes / (1024f * 1024f)

        val event = if (evictedShardFiles.isNotEmpty()) {
            val summary = buildString {
                append("Evicted ${evictedShardFiles.size} shard(s) in ${bucket.label} bucket • ${"%.1f".format(freedMb)} MB freed")
                if (protectedModels.isNotEmpty()) {
                    append(" (${protectedModels.size} protected kept)")
                }
            }
            CacheEvictionEvent(
                timestampMs = nowMsForTest,
                trigger = EvictionTrigger.EXPIRED_AGE,
                evictedShardCount = evictedShardFiles.size,
                freedBytes = freedBytes,
                affectedModels = affectedDisplayNames.toList(),
                skippedProtectedModels = protectedModels.size,
                resultingBytes = remainingBytes,
                summary = summary
            ).also { e ->
                evictionHistory.add(0, e)
                while (evictionHistory.size > MAX_IN_MEMORY_EVENTS) {
                    evictionHistory.removeAt(evictionHistory.lastIndex)
                }
                TensorCacheLedger.saveEvictionHistory(dir, evictionHistory)
            }
        } else null

        EvictionResult(
            triggered = evictedShardFiles.isNotEmpty(),
            evictedShardCount = evictedShardFiles.size,
            freedBytes = freedBytes,
            evictedFiles = evictedShardFiles,
            affectedModels = affectedDisplayNames.toList(),
            skippedProtectedCount = protectedModels.size,
            remainingOverCap = stillOverCap,
            event = event
        )
    }

    fun clearCache(context: Context) {
        synchronized(policyLock) {
            runCatching {
                val dir = getCacheDir(context)
                if (dir.exists()) {
                    listManagedCacheFiles(dir).forEach { it.delete() }
                    File(dir, TensorCacheLedger.LRU_INDEX_FILE).delete()
                    File(dir, TensorCacheLedger.EVICTION_HISTORY_FILE).delete()
                }
                totalHits = 0
                totalMisses = 0
                totalBandwidthSavedBytes = 0L
                lastIntegrityReport = null
                lruAccessMap.clear()
                lruLedgerLoaded = false
                evictionHistory.clear()
                historyLoaded = false
            }
        }
    }

    fun evictModel(context: Context, modelKey: String): Long = synchronized(policyLock) {
        val dir = getCacheDir(context)
        if (!dir.exists()) return 0L
        ensureLedgerLoadedLocked(dir)

        var freedBytes = 0L
        val targetFiles = listManagedCacheFiles(dir).filter { file ->
            parseCacheFileIdentity(file.name).modelKey == modelKey
        }

        for (file in targetFiles) {
            val len = file.length()
            if (runCatching { file.delete() }.getOrDefault(false)) {
                freedBytes += len
                lruAccessMap.remove(file.name)
            }
        }
        TensorCacheLedger.saveLruMap(dir, lruAccessMap)
        if (lastIntegrityReport != null) {
            verifyIntegrity(context)
        }
        freedBytes
    }

    fun trimOldestModel(context: Context): Pair<String, Long>? {
        val cfg = runtimePolicyConfig
        val stats = getStats(
            context = context,
            enabled = true,
            storageCapMb = cfg.storageCapMb,
            activeModelKey = cfg.activeModelKey,
            pinnedModelKeys = cfg.pinnedModelKeys,
            autoEvictEnabled = cfg.enabled
        )
        val oldest = stats.models
            .filterNot { it.isActiveModel || it.isPinned }
            .minByOrNull { it.lastAccessedMs }
            ?: stats.models.minByOrNull { it.lastAccessedMs }
            ?: return null
        val freed = evictModel(context, oldest.modelKey)
        return oldest.displayName to freed
    }

    fun verifyIntegrity(context: Context): CacheIntegrityReport = synchronized(policyLock) {
        val dir = getCacheDir(context)
        val now = System.currentTimeMillis()
        val allFiles = listManagedCacheFiles(dir)

        val corrupt = mutableListOf<String>()
        val orphaned = mutableListOf<String>()
        val healthyModels = mutableSetOf<String>()
        var healthyShards = 0

        val shardFiles = allFiles.filter { !it.name.endsWith(".meta") }
        val metaFiles = allFiles.filter { it.name.endsWith(".meta") }

        for (file in shardFiles) {
            val identity = parseCacheFileIdentity(file.name)
            if (file.name.endsWith(".tmp")) {
                corrupt.add(file.name)
                continue
            }
            val validRead = file.length() > 0L && file.canRead() && runCatching {
                FileInputStream(file).use { it.read() != -1 }
            }.getOrDefault(false)

            if (validRead) {
                healthyShards++
                healthyModels.add(identity.modelKey)
            } else {
                corrupt.add(file.name)
            }
        }

        for (meta in metaFiles) {
            val identity = parseCacheFileIdentity(meta.name)
            val text = runCatching { meta.readText() }.getOrDefault("")
            val malformed = meta.length() == 0L || (!text.contains("model=") && !text.contains("modelHash="))
            val hasBackingShards = identity.modelKey in healthyModels
            if (malformed || !hasBackingShards) {
                orphaned.add(meta.name)
            }
        }

        val totalChecked = shardFiles.size + metaFiles.size
        val issueCount = corrupt.size + orphaned.size
        val summary = when {
            totalChecked == 0 -> "No cached shards on disk to verify"
            issueCount == 0 -> "Verified • $healthyShards/$healthyShards shards healthy"
            else -> buildString {
                append("Found $issueCount issue(s): ")
                val parts = mutableListOf<String>()
                if (corrupt.isNotEmpty()) parts.add("${corrupt.size} corrupt shard(s)")
                if (orphaned.isNotEmpty()) parts.add("${orphaned.size} orphaned manifest(s)")
                append(parts.joinToString(", "))
            }
        }

        CacheIntegrityReport(
            checkedAtMs = now,
            totalChecked = totalChecked,
            healthyShards = healthyShards,
            corruptFiles = corrupt,
            orphanedManifests = orphaned,
            summary = summary
        ).also { lastIntegrityReport = it }
    }

    fun purgeCorruptFiles(context: Context): Int = synchronized(policyLock) {
        val dir = getCacheDir(context)
        if (!dir.exists()) return 0
        val report = verifyIntegrity(context)
        val targets = (report.corruptFiles + report.orphanedManifests).toSet()
        if (targets.isEmpty()) return 0

        var removed = 0
        for (file in listManagedCacheFiles(dir).filter { it.name in targets }) {
            if (runCatching { file.delete() }.getOrDefault(false)) {
                removed++
                lruAccessMap.remove(file.name)
            }
        }
        if (removed > 0) {
            ensureLedgerLoadedLocked(dir)
            TensorCacheLedger.saveLruMap(dir, lruAccessMap)
        }
        verifyIntegrity(context)
        removed
    }

    fun getStats(
        context: Context,
        enabled: Boolean = true,
        storageCapMb: Int = 2048,
        activeModelKey: String? = runtimePolicyConfig.activeModelKey,
        pinnedModelKeys: Set<String> = runtimePolicyConfig.pinnedModelKeys,
        autoEvictEnabled: Boolean = runtimePolicyConfig.enabled,
        lowFlashThresholdMb: Int = (runtimePolicyConfig.lowFlashThresholdBytes / (1024L * 1024L)).toInt().coerceIn(100, 4096),
        nowMsForTest: Long = System.currentTimeMillis()
    ): TensorCacheStats = synchronized(policyLock) {
        val dir = getCacheDir(context)
        ensureLedgerLoadedLocked(dir)
        ensureHistoryLoadedLocked(dir)

        val clampedCapMb = storageCapMb.coerceIn(256, 8192)
        val clampedLowFlashMb = lowFlashThresholdMb.coerceIn(100, 4096)
        val lowFlashBytes = clampedLowFlashMb.toLong() * 1024L * 1024L
        val allFiles = listManagedCacheFiles(dir)
        val (availableBytes, totalDeviceBytes) = queryDeviceStorage(dir)
        val totalBytes = allFiles.sumOf { it.length() }
        val totalMb = totalBytes / (1024f * 1024f)
        val shardFiles = allFiles.filter { !it.name.endsWith(".meta") && !it.name.endsWith(".tmp") }
        val savedMb = totalBandwidthSavedBytes / (1024f * 1024f)

        val activeSanitized = activeModelKey?.takeIf { it.isNotBlank() }?.let { sanitizeModelKey(it) }
        val pinnedSanitized = pinnedModelKeys.map { sanitizeModelKey(it) }.toSet()

        val manifestNames = extractManifestModelNames(allFiles.filter { it.name.endsWith(".meta") })
        val grouped = groupFilesByModel(
            allFiles = allFiles,
            manifestNames = manifestNames,
            totalCacheBytes = totalBytes,
            activeSanitized = activeSanitized,
            pinnedSanitized = pinnedSanitized
        )
        val ageBuckets = groupShardsByAge(
            shardFiles = shardFiles,
            manifestNames = manifestNames,
            totalShardBytes = shardFiles.sumOf { it.length() },
            activeSanitized = activeSanitized,
            pinnedSanitized = pinnedSanitized,
            nowMs = nowMsForTest
        )

        val capBytes = clampedCapMb.toLong() * 1024L * 1024L
        val capUtilPct = if (capBytes > 0L) (totalBytes.toFloat() / capBytes.toFloat()) * 100f else 0f

        val totalLookups = totalHits + totalMisses
        val hitRatePct = if (totalLookups > 0) ((totalHits * 100f) / totalLookups.toFloat()).toInt().coerceIn(0, 100) else 0

        val alertLevel = when {
            capUtilPct >= 95f -> CacheAlertLevel.CRITICAL
            availableBytes in 1L until lowFlashBytes -> CacheAlertLevel.LOW_DEVICE_STORAGE
            capUtilPct >= 80f -> CacheAlertLevel.WARNING
            else -> CacheAlertLevel.NORMAL
        }

        val allProtected = grouped.isNotEmpty() && grouped.all { it.isActiveModel || it.isPinned }

        val status = when {
            !enabled -> "Paused (layers stream directly without disk caching)"
            alertLevel == CacheAlertLevel.CRITICAL && allProtected -> "Cap Full (all cached models protected)"
            alertLevel == CacheAlertLevel.CRITICAL -> "Cap Alert (${"%.1f".format(totalMb)} / $clampedCapMb MB)"
            alertLevel == CacheAlertLevel.LOW_DEVICE_STORAGE -> "Low Device Flash (${"%.2f".format(availableBytes / (1024f * 1024f * 1024f))} GB free)"
            shardFiles.isNotEmpty() -> {
                val lruTag = if (autoEvictEnabled) "LRU Auto" else "Manual"
                "Active • $lruTag (${"%.1f".format(totalMb)} MB • ${shardFiles.size} shards)"
            }
            allFiles.isNotEmpty() -> "Indexed (${allFiles.size} model shard manifest ready)"
            else -> "Ready (auto-caches layer shards on first run)"
        }

        TensorCacheStats(
            cachedBytes = totalBytes,
            cachedMb = totalMb,
            layerCount = shardFiles.size,
            hitCount = totalHits,
            bandwidthSavedMb = savedMb,
            isEnabled = enabled,
            statusLabel = status,
            storageCapMb = clampedCapMb,
            capUtilizationPct = capUtilPct,
            deviceTotalBytes = totalDeviceBytes,
            deviceAvailableBytes = availableBytes,
            missCount = totalMisses,
            hitRatePct = hitRatePct,
            modelCount = grouped.size,
            models = grouped,
            ageBuckets = ageBuckets,
            alertLevel = alertLevel,
            lastVerifiedAtMs = lastIntegrityReport?.checkedAtMs,
            integrityReport = lastIntegrityReport,
            autoEvictEnabled = autoEvictEnabled,
            targetHeadroomPct = 85,
            lowFlashThresholdMb = clampedLowFlashMb,
            recentEvictions = evictionHistory.toList(),
            allRemainingProtected = allProtected
        )
    }

    internal fun formatLayerSpan(indices: List<Int>): String {
        if (indices.isEmpty()) return "Manifest"
        val sorted = indices.distinct().sorted()
        val ranges = mutableListOf<String>()
        var start = sorted.first()
        var prev = start
        for (i in 1 until sorted.size) {
            val current = sorted[i]
            if (current == prev + 1) {
                prev = current
            } else {
                ranges.add(if (start == prev) "L$start" else "L$start–L$prev")
                start = current
                prev = current
            }
        }
        ranges.add(if (start == prev) "L$start" else "L$start–L$prev")
        return if (ranges.size <= 3) {
            ranges.joinToString(", ")
        } else {
            "${ranges.take(2).joinToString(", ")} +${ranges.size - 2}"
        }
    }

    private fun ensureLedgerLoadedLocked(dir: File) {
        if (!lruLedgerLoaded) {
            lruAccessMap.clear()
            lruAccessMap.putAll(TensorCacheLedger.loadLruMap(dir))
            lruLedgerLoaded = true
        }
    }

    private fun ensureHistoryLoadedLocked(dir: File) {
        if (!historyLoaded) {
            evictionHistory.clear()
            evictionHistory.addAll(TensorCacheLedger.loadEvictionHistory(dir))
            historyLoaded = true
        }
    }

    private fun listManagedCacheFiles(dir: File): List<File> {
        if (!dir.exists()) return emptyList()
        return dir.walkTopDown()
            .filter { it.isFile && !TensorCacheLedger.isInternalOrSentinelFile(it.name) }
            .toList()
    }

    private data class ParsedFileIdentity(
        val modelKey: String,
        val layerIndex: Int?,
        val isManifest: Boolean
    )

    private fun parseCacheFileIdentity(fileName: String): ParsedFileIdentity {
        LAYER_BIN_REGEX.matchEntire(fileName)?.let { m ->
            return ParsedFileIdentity(m.groupValues[1], m.groupValues[2].toIntOrNull(), false)
        }
        SHORT_LAYER_BIN_REGEX.matchEntire(fileName)?.let { m ->
            return ParsedFileIdentity(m.groupValues[1], m.groupValues[2].toIntOrNull(), false)
        }
        LAYER_GGUF_REGEX.matchEntire(fileName)?.let { m ->
            return ParsedFileIdentity(m.groupValues[1], m.groupValues[2].toIntOrNull(), false)
        }
        SHARD_INDEX_META_REGEX.matchEntire(fileName)?.let { m ->
            return ParsedFileIdentity(m.groupValues[1], null, true)
        }
        RESIDENCY_META_REGEX.matchEntire(fileName)?.let { m ->
            return ParsedFileIdentity(m.groupValues[1], null, true)
        }
        val stem = fileName.substringBeforeLast('.').ifBlank { "unassigned" }
        return ParsedFileIdentity(stem, null, fileName.endsWith(".meta"))
    }

    private fun extractManifestModelNames(metaFiles: List<File>): Map<String, String> {
        val map = mutableMapOf<String, String>()
        for (meta in metaFiles) {
            val id = parseCacheFileIdentity(meta.name)
            runCatching {
                val lines = meta.readLines()
                val raw = lines.firstOrNull { it.startsWith("model=") }?.removePrefix("model=")
                    ?: lines.firstOrNull { it.startsWith("modelHash=") }?.removePrefix("modelHash=")
                if (!raw.isNullOrBlank()) {
                    map[id.modelKey] = raw.trim()
                }
            }
        }
        return map
    }

    private fun resolveDisplayName(modelKey: String, manifestNames: Map<String, String>): String {
        val raw = manifestNames[modelKey] ?: modelKey
        KNOWN_PRESET_NAMES[raw.lowercase()]?.let { return it }
        KNOWN_PRESET_NAMES[modelKey.lowercase()]?.let { return it }
        return raw.replace('_', ' ').trim().ifBlank { modelKey }
    }

    private fun groupFilesByModel(
        allFiles: List<File>,
        manifestNames: Map<String, String>,
        totalCacheBytes: Long,
        activeSanitized: String?,
        pinnedSanitized: Set<String>
    ): List<CachedModelUsage> {
        if (allFiles.isEmpty()) return emptyList()

        data class Accumulator(
            var bytes: Long = 0L,
            var shardCount: Int = 0,
            val layers: MutableList<Int> = mutableListOf(),
            var lastModifiedMs: Long = 0L,
            var lastAccessedMs: Long = 0L,
            var hasCorrupt: Boolean = false
        )

        val buckets = linkedMapOf<String, Accumulator>()
        for (file in allFiles) {
            val id = parseCacheFileIdentity(file.name)
            val acc = buckets.getOrPut(id.modelKey) { Accumulator() }
            val len = file.length()
            val mod = file.lastModified()
            val access = lruAccessMap[file.name] ?: mod
            acc.bytes += len
            acc.lastModifiedMs = maxOf(acc.lastModifiedMs, mod)
            acc.lastAccessedMs = maxOf(acc.lastAccessedMs, access)
            if (!id.isManifest) {
                if (file.name.endsWith(".tmp") || len == 0L) {
                    acc.hasCorrupt = true
                } else {
                    acc.shardCount++
                    id.layerIndex?.let { acc.layers.add(it) }
                }
            }
        }

        return buckets.entries.map { (key, acc) ->
            val sizeMb = acc.bytes / (1024f * 1024f)
            val sharePct = if (totalCacheBytes > 0L) {
                ((acc.bytes.toFloat() / totalCacheBytes.toFloat()) * 100f).coerceIn(0f, 100f)
            } else 0f
            val sortedLayers = acc.layers.distinct().sorted()
            val displayName = resolveDisplayName(key, manifestNames)
            CachedModelUsage(
                modelKey = key,
                displayName = displayName,
                bytes = acc.bytes,
                sizeMb = sizeMb,
                shardCount = acc.shardCount,
                layerIndices = sortedLayers,
                layerSpanLabel = formatLayerSpan(sortedLayers),
                sharePct = sharePct,
                lastModifiedMs = acc.lastModifiedMs,
                hasCorruptShards = acc.hasCorrupt,
                lastAccessedMs = acc.lastAccessedMs,
                isActiveModel = activeSanitized != null && key == activeSanitized,
                isPinned = key in pinnedSanitized,
                modelTypeLabel = resolveModelTypeLabel(key, displayName)
            )
        }.sortedByDescending { it.bytes }
    }

    private fun resolveModelTypeLabel(modelKey: String, displayName: String): String {
        val probe = "${modelKey.lowercase()} ${displayName.lowercase()}"
        val family = when {
            "qwen" in probe || "small-1" in probe -> "Qwen"
            "llama" in probe -> "Llama"
            "phi" in probe -> "Phi"
            "gemma" in probe -> "Gemma"
            "mistral" in probe || "mixtral" in probe -> "Mistral"
            "deepseek" in probe -> "DeepSeek"
            else -> "Custom"
        }
        val quant = when {
            "q4" in probe -> "Q4"
            "q5" in probe -> "Q5"
            "q6" in probe -> "Q6"
            "q8" in probe -> "Q8"
            "f16" in probe || "fp16" in probe -> "FP16"
            else -> "GGUF"
        }
        return "$family • $quant"
    }

    private fun groupShardsByAge(
        shardFiles: List<File>,
        manifestNames: Map<String, String>,
        totalShardBytes: Long,
        activeSanitized: String?,
        pinnedSanitized: Set<String>,
        nowMs: Long
    ): List<CacheAgeBucketUsage> {
        data class BucketAcc(
            var bytes: Long = 0L,
            var shardCount: Int = 0,
            val modelKeys: LinkedHashSet<String> = linkedSetOf(),
            val modelNames: LinkedHashSet<String> = linkedSetOf(),
            var evictableShardCount: Int = 0,
            var evictableBytes: Long = 0L,
            var protectedShardCount: Int = 0
        )

        val buckets = linkedMapOf<CacheAgeBucket, BucketAcc>().apply {
            CacheAgeBucket.entries.forEach { put(it, BucketAcc()) }
        }

        for (file in shardFiles) {
            val len = file.length()
            if (len <= 0L) continue
            val id = parseCacheFileIdentity(file.name)
            val lastAccess = lruAccessMap[file.name] ?: file.lastModified()
            val ageMs = (nowMs - lastAccess).coerceAtLeast(0L)
            val bucket = CacheAgeBucket.forAgeMs(ageMs)
            val acc = buckets.getValue(bucket)

            acc.bytes += len
            acc.shardCount++
            acc.modelKeys.add(id.modelKey)
            acc.modelNames.add(resolveDisplayName(id.modelKey, manifestNames))

            val isProtected = (activeSanitized != null && id.modelKey == activeSanitized) ||
                (id.modelKey in pinnedSanitized)
            if (isProtected) {
                acc.protectedShardCount++
            } else {
                acc.evictableShardCount++
                acc.evictableBytes += len
            }
        }

        return CacheAgeBucket.entries.map { bucket ->
            val acc = buckets.getValue(bucket)
            val sharePct = if (totalShardBytes > 0L) {
                ((acc.bytes.toFloat() / totalShardBytes.toFloat()) * 100f).coerceIn(0f, 100f)
            } else 0f
            CacheAgeBucketUsage(
                bucket = bucket,
                bytes = acc.bytes,
                sizeMb = acc.bytes / (1024f * 1024f),
                sharePct = sharePct,
                shardCount = acc.shardCount,
                modelKeys = acc.modelKeys.toList(),
                modelNames = acc.modelNames.toList(),
                evictableShardCount = acc.evictableShardCount,
                evictableBytes = acc.evictableBytes,
                protectedShardCount = acc.protectedShardCount
            )
        }
    }

    private fun queryDeviceStorage(dir: File): Pair<Long, Long> {
        return runCatching {
            val stat = StatFs(dir.absolutePath)
            val avail = stat.availableBytes
            val total = stat.totalBytes
            if (total > 0L) avail to total else dir.usableSpace to dir.totalSpace
        }.getOrElse {
            dir.usableSpace to dir.totalSpace
        }
    }
}
