package com.example.service

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import java.io.File
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [29, 34])
class TensorCacheManagerTest {

    private lateinit var context: Context

    @Before
    fun setUp() {
        context = ApplicationProvider.getApplicationContext()
        TensorCacheManager.updateRuntimePolicyConfig(EvictionPolicyConfig(enabled = false))
        TensorCacheManager.clearCache(context)
    }

    @After
    fun tearDown() {
        TensorCacheManager.updateRuntimePolicyConfig(EvictionPolicyConfig(enabled = false))
        TensorCacheManager.clearCache(context)
    }

    @Test
    fun `getStats groups cached weights by model and computes spans, shares, and device storage`() {
        val payloadA = ByteArray(1024 * 64) { 0x2A }
        val payloadB = ByteArray(1024 * 32) { 0x3B }

        TensorCacheManager.putLayerData(context, "small-1.5b", 0, payloadA)
        TensorCacheManager.putLayerData(context, "small-1.5b", 1, payloadA)
        TensorCacheManager.putLayerData(context, "small-1.5b", 2, payloadA)
        TensorCacheManager.putLayerData(context, "llama-3.2-3b-q4", 5, payloadB)
        TensorCacheManager.putLayerData(context, "llama-3.2-3b-q4", 6, payloadB)

        val stats = TensorCacheManager.getStats(context, enabled = true, storageCapMb = 1024)
        assertEquals(5, stats.layerCount)
        assertEquals(2, stats.modelCount)
        assertEquals(1024, stats.storageCapMb)
        assertTrue("Device total storage should be positive", stats.deviceTotalBytes > 0L)
        assertTrue("Device available storage should be positive", stats.deviceAvailableBytes > 0L)

        val primary = stats.models.first()
        assertEquals("Qwen2.5-1.5B-Instruct", primary.displayName)
        assertEquals("L0–L2", primary.layerSpanLabel)
        assertEquals(3, primary.shardCount)
        assertEquals(75f, primary.sharePct, 0.5f)

        val secondary = stats.models[1]
        assertEquals("Llama-3.2-3B-Instruct", secondary.displayName)
        assertEquals("L5–L6", secondary.layerSpanLabel)
        assertEquals(2, secondary.shardCount)
        assertEquals(25f, secondary.sharePct, 0.5f)
    }

    @Test
    fun `hit rate and bandwidth saved reflect real cache hits and misses`() {
        val data = ByteArray(1024 * 128) { 0x11 }
        TensorCacheManager.putLayerData(context, "qwen2.5-3b-q4", 0, data)

        assertTrue(TensorCacheManager.hasLayerCached(context, "qwen2.5-3b-q4", 0))
        assertTrue(TensorCacheManager.hasLayerCached(context, "qwen2.5-3b-q4", 0))
        assertFalse(TensorCacheManager.hasLayerCached(context, "qwen2.5-3b-q4", 99))
        assertNotNull(TensorCacheManager.readLayerData(context, "qwen2.5-3b-q4", 0))

        val stats = TensorCacheManager.getStats(context)
        assertEquals(3, stats.hitCount)
        assertEquals(1, stats.missCount)
        assertEquals(75, stats.hitRatePct)
        assertTrue(stats.bandwidthSavedMb > 0.3f)
    }

    @Test
    fun `evictModel removes only targeted model and trimOldestModel evicts oldest entry`() {
        val data = ByteArray(4096) { 0x55 }
        val f1 = TensorCacheManager.putLayerData(context, "small-1.5b", 0, data)
        val f2 = TensorCacheManager.putLayerData(context, "phi-3.5-mini-q4", 0, data)
        TensorCacheManager.recordShardAccess(context, f1.name, 1_000_000L)
        TensorCacheManager.recordShardAccess(context, f2.name, 2_000_000L)

        val trimmed = TensorCacheManager.trimOldestModel(context)
        assertNotNull(trimmed)
        assertEquals("Qwen2.5-1.5B-Instruct", trimmed!!.first)
        assertEquals(4096L, trimmed.second)

        val afterTrim = TensorCacheManager.getStats(context)
        assertEquals(1, afterTrim.modelCount)
        assertEquals("Phi-3.5-Mini-Instruct", afterTrim.models.single().displayName)

        val freed = TensorCacheManager.evictModel(context, afterTrim.models.single().modelKey)
        assertEquals(4096L, freed)
        assertEquals(0, TensorCacheManager.getStats(context).modelCount)
    }

    @Test
    fun `verifyIntegrity detects zero-byte corrupt shards and orphaned manifests and purgeCorruptFiles removes them`() {
        val healthyData = ByteArray(2048) { 0x7F }
        TensorCacheManager.putLayerData(context, "small-1.5b", 0, healthyData)
        TensorCacheManager.writeShardIndexEntry(context, "small-1.5b", 0, 0, 1024L)

        val cacheDir = TensorCacheManager.getCacheDir(context)
        File(cacheDir, "corrupt_model_layer_1.bin").writeBytes(ByteArray(0))
        File(cacheDir, "orphan_model_shard_index.meta").writeText("model=orphan_model\nlayers=0..2\n")
        // Runtime RPC sentinel must be ignored by integrity checks
        val sentinel = File(cacheDir, "ggml_rpc_ready_51052").apply { writeText("ready") }

        val report = TensorCacheManager.verifyIntegrity(context)
        assertTrue(report.hasIssues)
        assertEquals(1, report.healthyShards)
        assertEquals(1, report.corruptFiles.size)
        assertEquals(1, report.orphanedManifests.size)

        val removed = TensorCacheManager.purgeCorruptFiles(context)
        assertEquals(2, removed)
        assertTrue("Runtime sentinel must remain intact", sentinel.exists())

        val afterPurge = TensorCacheManager.getStats(context)
        assertNotNull(afterPurge.integrityReport)
        assertFalse(afterPurge.integrityReport!!.hasIssues)
        assertEquals(1, afterPurge.layerCount)
    }

    @Test
    fun `enforceEvictionPolicy evicts individual LRU shards to 85 percent headroom and cleans empty manifests`() {
        val chunk = ByteArray(10_000) { 0x42 }
        val s0 = TensorCacheManager.putLayerData(context, "model_alpha", 0, chunk)
        val s1 = TensorCacheManager.putLayerData(context, "model_alpha", 1, chunk)
        val s2 = TensorCacheManager.putLayerData(context, "model_beta", 0, chunk)
        val s3 = TensorCacheManager.putLayerData(context, "model_beta", 1, chunk)
        TensorCacheManager.writeShardIndexEntry(context, "model_beta", 0, 1, 1024L)

        // Make model_beta shards oldest; refresh model_alpha L0 via explicit read-recency
        TensorCacheManager.recordShardAccess(context, s2.name, 1000L)
        TensorCacheManager.recordShardAccess(context, s3.name, 2000L)
        TensorCacheManager.recordShardAccess(context, s1.name, 3000L)
        TensorCacheManager.recordShardAccess(context, s0.name, 4000L)

        // Total ~40,070 bytes; cap = 35,000 bytes -> 85% target = 29,750 bytes -> needs 2 shards evicted (s2, s3)
        val policy = EvictionPolicyConfig(
            enabled = true,
            targetHeadroomRatio = 0.85f,
            storageCapBytesOverride = 35_000L
        )
        val result = TensorCacheManager.enforceEvictionPolicy(
            context = context,
            trigger = EvictionTrigger.CAP_CHANGED,
            config = policy
        )

        assertTrue(result.triggered)
        assertEquals(2, result.evictedShardCount)
        assertEquals(listOf(s2.name, s3.name), result.evictedFiles)
        assertFalse("Oldest shard s2 should be deleted", s2.exists())
        assertFalse("Second oldest shard s3 should be deleted", s3.exists())
        assertTrue("Recently accessed s0 must survive", s0.exists())
        assertTrue("Newer shard s1 must survive", s1.exists())
        assertFalse(
            "Orphaned manifest for fully evicted model_beta should be cleaned up",
            File(TensorCacheManager.getCacheDir(context), "model_beta_shard_index.meta").exists()
        )
        assertFalse(result.remainingOverCap)
        assertNotNull(result.event)
        assertEquals(EvictionTrigger.CAP_CHANGED, result.event!!.trigger)

        val stats = TensorCacheManager.getStats(context)
        assertEquals(1, stats.recentEvictions.size)
        assertEquals(2, stats.layerCount)
    }

    @Test
    fun `enforceEvictionPolicy shields active model, pinned models, and RPC sentinel files`() {
        val chunk = ByteArray(10_000) { 0x33 }
        val activeShard = TensorCacheManager.putLayerData(context, "small-1.5b", 0, chunk)
        val pinnedShard = TensorCacheManager.putLayerData(context, "phi-3.5-mini-q4", 0, chunk)
        val evictableShard = TensorCacheManager.putLayerData(context, "llama-3.2-3b-q4", 0, chunk)
        val sentinel = File(TensorCacheManager.getCacheDir(context), "ggml_rpc_ready_51052").apply {
            writeText("ready")
        }

        // Make active and pinned shards artificially older than the evictable shard
        TensorCacheManager.recordShardAccess(context, activeShard.name, 100L)
        TensorCacheManager.recordShardAccess(context, pinnedShard.name, 200L)
        TensorCacheManager.recordShardAccess(context, evictableShard.name, 900L)

        val policy = EvictionPolicyConfig(
            enabled = true,
            activeModelKey = "small-1.5b",
            pinnedModelKeys = setOf("phi-3.5-mini-q4"),
            storageCapBytesOverride = 15_000L
        )
        val result = TensorCacheManager.enforceEvictionPolicy(
            context = context,
            trigger = EvictionTrigger.MANUAL_POLICY,
            config = policy
        )

        assertTrue(result.triggered)
        assertEquals(1, result.evictedShardCount)
        assertEquals(listOf(evictableShard.name), result.evictedFiles)
        assertEquals(2, result.skippedProtectedCount)
        assertTrue(result.remainingOverCap)
        assertTrue("Active model shard must stay protected", activeShard.exists())
        assertTrue("Pinned model shard must stay protected", pinnedShard.exists())
        assertTrue("RPC sentinel must stay protected", sentinel.exists())
        assertFalse("Unprotected shard must be evicted", evictableShard.exists())

        val stats = TensorCacheManager.getStats(
            context = context,
            activeModelKey = "small-1.5b",
            pinnedModelKeys = setOf("phi-3.5-mini-q4")
        )
        assertTrue(stats.allRemainingProtected)
        assertTrue(stats.models.first { it.modelKey == "small-1_5b" }.isActiveModel)
        assertTrue(stats.models.first { it.modelKey == "phi-3_5-mini-q4" }.isPinned)
    }

    @Test
    fun `enforceEvictionPolicy triggers on low device flash below 512 MB even when under cache cap`() {
        val chunk = ByteArray(10_000) { 0x19 }
        val shard = TensorCacheManager.putLayerData(context, "old_model", 0, chunk)
        TensorCacheManager.recordShardAccess(context, shard.name, 500L)

        val policy = EvictionPolicyConfig(
            enabled = true,
            storageCapMb = 2048,
            lowFlashThresholdBytes = 512L * 1024L * 1024L
        )
        val result = TensorCacheManager.enforceEvictionPolicy(
            context = context,
            trigger = EvictionTrigger.PERIODIC_CHECK,
            config = policy,
            overrideAvailableBytesForTest = 200L * 1024L * 1024L
        )

        assertTrue(result.triggered)
        assertEquals(1, result.evictedShardCount)
        assertFalse(shard.exists())
        assertEquals(EvictionTrigger.LOW_FLASH, result.event?.trigger)
    }

    @Test
    fun `putLayerData automatically enforces LRU eviction when write pushes cache over cap`() {
        val chunk = ByteArray(10_000) { 0x61 }
        val policy = EvictionPolicyConfig(
            enabled = true,
            targetHeadroomRatio = 0.85f,
            storageCapBytesOverride = 25_000L
        )
        val first = TensorCacheManager.putLayerData(context, "model_one", 0, chunk, policy)
        TensorCacheManager.recordShardAccess(context, first.name, 100L)
        val second = TensorCacheManager.putLayerData(context, "model_one", 1, chunk, policy)
        TensorCacheManager.recordShardAccess(context, second.name, 200L)

        // Third write pushes total to 30,000 > 25,000 -> auto-evicts oldest shard (`first`)
        val third = TensorCacheManager.putLayerData(context, "model_two", 0, chunk, policy)

        assertFalse("Oldest shard should be auto-evicted on write", first.exists())
        assertTrue("Second shard should remain (20,000 <= 21,250 target)", second.exists())
        assertTrue("Newly written shard should remain", third.exists())
    }

    @Test
    fun `evictUnpinnedModels bulk removes unpinned shards and manifests while preserving active, pinned, and sentinels`() {
        val chunk = ByteArray(8_192) { 0x5A }
        val activeShard = TensorCacheManager.putLayerData(context, "small-1.5b", 0, chunk)
        val pinnedShard = TensorCacheManager.putLayerData(context, "phi-3.5-mini-q4", 0, chunk)
        val unpinnedA0 = TensorCacheManager.putLayerData(context, "llama-3.2-3b-q4", 0, chunk)
        val unpinnedA1 = TensorCacheManager.putLayerData(context, "llama-3.2-3b-q4", 1, chunk)
        val unpinnedB0 = TensorCacheManager.putLayerData(context, "qwen2.5-7b-q4", 0, chunk)
        TensorCacheManager.writeShardIndexEntry(context, "llama-3.2-3b-q4", 0, 1, 1024L)
        val sentinel = File(TensorCacheManager.getCacheDir(context), "ggml_rpc_ready_51052").apply {
            writeText("ready")
        }

        val beforeStats = TensorCacheManager.getStats(
            context = context,
            activeModelKey = "small-1.5b",
            pinnedModelKeys = setOf("phi-3.5-mini-q4")
        )
        assertEquals(2, beforeStats.unpinnedModels.size)
        assertEquals(3, beforeStats.unpinnedShardCount)
        assertEquals(2, beforeStats.protectedModelCount)
        assertTrue(beforeStats.unpinnedBytes >= 3L * 8_192L)

        val result = TensorCacheManager.evictUnpinnedModels(
            context = context,
            config = EvictionPolicyConfig(
                enabled = true,
                activeModelKey = "small-1.5b",
                pinnedModelKeys = setOf("phi-3.5-mini-q4")
            )
        )

        assertTrue(result.triggered)
        assertEquals(3, result.evictedShardCount)
        assertEquals(2, result.skippedProtectedCount)
        assertEquals(EvictionTrigger.CLEAR_UNPINNED, result.event?.trigger)
        assertTrue("Active model shard must remain", activeShard.exists())
        assertTrue("Pinned model shard must remain", pinnedShard.exists())
        assertTrue("RPC sentinel must remain", sentinel.exists())
        assertFalse("Unpinned A0 must be deleted", unpinnedA0.exists())
        assertFalse("Unpinned A1 must be deleted", unpinnedA1.exists())
        assertFalse("Unpinned B0 must be deleted", unpinnedB0.exists())
        assertFalse(
            "Unpinned manifest must be deleted",
            File(TensorCacheManager.getCacheDir(context), "llama-3_2-3b-q4_shard_index.meta").exists()
        )

        val afterStats = TensorCacheManager.getStats(
            context = context,
            activeModelKey = "small-1.5b",
            pinnedModelKeys = setOf("phi-3.5-mini-q4")
        )
        assertEquals(0, afterStats.unpinnedModels.size)
        assertEquals(2, afterStats.modelCount)
        assertEquals(1, afterStats.recentEvictions.size)
        assertEquals(EvictionTrigger.CLEAR_UNPINNED, afterStats.recentEvictions.first().trigger)
    }

    @Test
    fun `evictUnpinnedModels is a safe no-op when all cached models are protected`() {
        val chunk = ByteArray(4_096) { 0x12 }
        val activeShard = TensorCacheManager.putLayerData(context, "small-1.5b", 0, chunk)
        val pinnedShard = TensorCacheManager.putLayerData(context, "phi-3.5-mini-q4", 0, chunk)

        val result = TensorCacheManager.evictUnpinnedModels(
            context = context,
            config = EvictionPolicyConfig(
                enabled = true,
                activeModelKey = "small-1.5b",
                pinnedModelKeys = setOf("phi-3.5-mini-q4")
            )
        )

        assertFalse(result.triggered)
        assertEquals(0, result.evictedShardCount)
        assertEquals(2, result.skippedProtectedCount)
        assertTrue(activeShard.exists())
        assertTrue(pinnedShard.exists())
    }

    @Test
    fun `enforceEvictionPolicy respects lowFlashEvictEnabled toggle and custom threshold`() {
        val chunk = ByteArray(10_000) { 0x19 }
        val shard = TensorCacheManager.putLayerData(context, "old_model", 0, chunk)
        TensorCacheManager.recordShardAccess(context, shard.name, 500L)

        // When lowFlashEvictEnabled = false, low flash alone must NOT evict
        val disabledResult = TensorCacheManager.enforceEvictionPolicy(
            context = context,
            trigger = EvictionTrigger.PERIODIC_CHECK,
            config = EvictionPolicyConfig(
                enabled = true,
                storageCapMb = 2048,
                lowFlashEvictEnabled = false,
                lowFlashThresholdBytes = 1024L * 1024L * 1024L
            ),
            overrideAvailableBytesForTest = 200L * 1024L * 1024L
        )
        assertFalse(disabledResult.triggered)
        assertTrue(shard.exists())

        // When enabled with 1024 MB threshold and 800 MB free flash, eviction triggers
        val enabledResult = TensorCacheManager.enforceEvictionPolicy(
            context = context,
            trigger = EvictionTrigger.PERIODIC_CHECK,
            config = EvictionPolicyConfig(
                enabled = true,
                storageCapMb = 2048,
                lowFlashEvictEnabled = true,
                lowFlashThresholdBytes = 1024L * 1024L * 1024L
            ),
            overrideAvailableBytesForTest = 800L * 1024L * 1024L
        )
        assertTrue(enabledResult.triggered)
        assertEquals(1, enabledResult.evictedShardCount)
        assertEquals(EvictionTrigger.LOW_FLASH, enabledResult.event?.trigger)
        assertFalse(shard.exists())
    }

    @Test
    fun `enforceEvictionPolicy evicts only expired unprotected shards when maxAgeEvictEnabled is on`() {
        val chunk = ByteArray(8_192) { 0x2F }
        val nowMs = 1_800_000_000_000L
        val hourMs = 3_600_000L

        val expiredUnprotected = TensorCacheManager.putLayerData(context, "llama-3.2-3b-q4", 0, chunk)
        val freshUnprotected = TensorCacheManager.putLayerData(context, "qwen2.5-7b-q4", 0, chunk)
        val expiredActive = TensorCacheManager.putLayerData(context, "small-1.5b", 0, chunk)
        val expiredPinned = TensorCacheManager.putLayerData(context, "phi-3.5-mini-q4", 0, chunk)
        TensorCacheManager.writeShardIndexEntry(context, "llama-3.2-3b-q4", 0, 0, 1024L)

        // Set timestamps: 48h old for expired shards, 2h old for fresh shard
        TensorCacheManager.recordShardAccess(context, expiredUnprotected.name, nowMs - 48L * hourMs)
        TensorCacheManager.recordShardAccess(context, expiredActive.name, nowMs - 48L * hourMs)
        TensorCacheManager.recordShardAccess(context, expiredPinned.name, nowMs - 48L * hourMs)
        TensorCacheManager.recordShardAccess(context, freshUnprotected.name, nowMs - 2L * hourMs)

        val result = TensorCacheManager.enforceEvictionPolicy(
            context = context,
            trigger = EvictionTrigger.PERIODIC_CHECK,
            config = EvictionPolicyConfig(
                enabled = true,
                storageCapMb = 2048,
                lowFlashEvictEnabled = false,
                maxAgeEvictEnabled = true,
                maxCacheAgeHours = 24,
                activeModelKey = "small-1.5b",
                pinnedModelKeys = setOf("phi-3.5-mini-q4")
            ),
            nowMsForTest = nowMs
        )

        assertTrue(result.triggered)
        assertEquals(1, result.evictedShardCount)
        assertEquals(listOf(expiredUnprotected.name), result.evictedFiles)
        assertEquals(EvictionTrigger.EXPIRED_AGE, result.event?.trigger)
        assertFalse("Expired unprotected shard must be evicted", expiredUnprotected.exists())
        assertFalse(
            "Orphaned manifest for expired model must be cleaned up",
            File(TensorCacheManager.getCacheDir(context), "llama-3_2-3b-q4_shard_index.meta").exists()
        )
        assertTrue("Fresh unprotected shard must remain", freshUnprotected.exists())
        assertTrue("Expired active model must stay protected", expiredActive.exists())
        assertTrue("Expired pinned model must stay protected", expiredPinned.exists())
    }

    @Test
    fun `getStats computes accurate per-shard age buckets and model type labels`() {
        val nowMs = 2_000_000_000_000L
        val hourMs = 3_600_000L

        val fresh = TensorCacheManager.putLayerData(context, "small-1.5b", 0, ByteArray(1024 * 10) { 0x11 })
        val twoDaysOld = TensorCacheManager.putLayerData(context, "phi-3.5-mini-q4", 0, ByteArray(1024 * 20) { 0x22 })
        val fiveDaysOld = TensorCacheManager.putLayerData(context, "llama-3.2-3b-q4", 0, ByteArray(1024 * 30) { 0x33 })
        val tenDaysOld = TensorCacheManager.putLayerData(context, "qwen2.5-7b-q4", 0, ByteArray(1024 * 40) { 0x44 })

        TensorCacheManager.recordShardAccess(context, fresh.name, nowMs - 2L * hourMs)
        TensorCacheManager.recordShardAccess(context, twoDaysOld.name, nowMs - 48L * hourMs)
        TensorCacheManager.recordShardAccess(context, fiveDaysOld.name, nowMs - 120L * hourMs)
        TensorCacheManager.recordShardAccess(context, tenDaysOld.name, nowMs - 240L * hourMs)

        val stats = TensorCacheManager.getStats(
            context = context,
            activeModelKey = "small-1.5b",
            pinnedModelKeys = setOf("phi-3.5-mini-q4"),
            nowMsForTest = nowMs
        )

        assertEquals(4, stats.ageBuckets.size)
        val byBucket = stats.ageBuckets.associateBy { it.bucket }

        assertEquals(1, byBucket.getValue(CacheAgeBucket.UNDER_24H).shardCount)
        assertEquals(1, byBucket.getValue(CacheAgeBucket.UNDER_24H).protectedShardCount)
        assertEquals(0, byBucket.getValue(CacheAgeBucket.UNDER_24H).evictableShardCount)

        assertEquals(1, byBucket.getValue(CacheAgeBucket.DAYS_1_TO_3).shardCount)
        assertEquals(1, byBucket.getValue(CacheAgeBucket.DAYS_1_TO_3).protectedShardCount)

        assertEquals(1, byBucket.getValue(CacheAgeBucket.DAYS_3_TO_7).shardCount)
        assertEquals(1, byBucket.getValue(CacheAgeBucket.DAYS_3_TO_7).evictableShardCount)

        assertEquals(1, byBucket.getValue(CacheAgeBucket.OVER_7D).shardCount)
        assertEquals(1, byBucket.getValue(CacheAgeBucket.OVER_7D).evictableShardCount)
        assertEquals(40f, byBucket.getValue(CacheAgeBucket.OVER_7D).sharePct, 0.5f)

        val llamaModel = stats.models.first { it.modelKey == "llama-3_2-3b-q4" }
        assertEquals("Llama • Q4", llamaModel.modelTypeLabel)
    }

    @Test
    fun `evictShardsInAgeBucket deletes only unprotected shards in target bucket and logs event`() {
        val nowMs = 2_000_000_000_000L
        val hourMs = 3_600_000L

        val staleActive = TensorCacheManager.putLayerData(context, "small-1.5b", 0, ByteArray(4096) { 0x10 })
        val stalePinned = TensorCacheManager.putLayerData(context, "phi-3.5-mini-q4", 0, ByteArray(4096) { 0x20 })
        val staleUnprotected = TensorCacheManager.putLayerData(context, "llama-3.2-3b-q4", 0, ByteArray(8192) { 0x30 })
        val freshUnprotected = TensorCacheManager.putLayerData(context, "qwen2.5-7b-q4", 0, ByteArray(4096) { 0x40 })
        val sentinel = File(TensorCacheManager.getCacheDir(context), "ggml_rpc_ready_51052").apply { writeText("ready") }

        TensorCacheManager.recordShardAccess(context, staleActive.name, nowMs - 240L * hourMs)
        TensorCacheManager.recordShardAccess(context, stalePinned.name, nowMs - 240L * hourMs)
        TensorCacheManager.recordShardAccess(context, staleUnprotected.name, nowMs - 240L * hourMs)
        TensorCacheManager.recordShardAccess(context, freshUnprotected.name, nowMs - 2L * hourMs)

        val result = TensorCacheManager.evictShardsInAgeBucket(
            context = context,
            bucket = CacheAgeBucket.OVER_7D,
            config = EvictionPolicyConfig(
                enabled = true,
                activeModelKey = "small-1.5b",
                pinnedModelKeys = setOf("phi-3.5-mini-q4")
            ),
            nowMsForTest = nowMs
        )

        assertTrue(result.triggered)
        assertEquals(1, result.evictedShardCount)
        assertEquals(2, result.skippedProtectedCount)
        assertEquals(EvictionTrigger.EXPIRED_AGE, result.event?.trigger)
        assertFalse("Stale unprotected shard must be evicted", staleUnprotected.exists())
        assertTrue("Stale active shard must survive", staleActive.exists())
        assertTrue("Stale pinned shard must survive", stalePinned.exists())
        assertTrue("Fresh unprotected shard outside bucket must survive", freshUnprotected.exists())
        assertTrue("Runtime sentinel must survive", sentinel.exists())
    }

    @Test
    fun `formatLayerSpan condenses contiguous and discontiguous layer lists`() {
        assertEquals("L0–L3", TensorCacheManager.formatLayerSpan(listOf(0, 1, 2, 3)))
        assertEquals("L0–L2, L5, L8–L9", TensorCacheManager.formatLayerSpan(listOf(0, 2, 1, 5, 9, 8)))
        assertEquals("Manifest", TensorCacheManager.formatLayerSpan(emptyList()))
    }
}
