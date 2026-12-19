package com.example.ui.silica

import android.app.Application
import android.content.Context
import android.os.Looper
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipe
import androidx.room.Room
import androidx.test.core.app.ApplicationProvider
import com.example.data.ClusterLabDatabase
import com.example.data.SilicaPreferencesRepository
import com.example.data.SilicaRepository
import com.example.service.EvictionPolicyConfig
import com.example.service.TensorCacheManager
import com.example.ui.theme.SilicaClusterTheme
import java.io.File
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/**
 * Full-stack end-to-end Critical User Journey (CUJ) tests covering:
 * Compose UI (SilicaAppScreen -> SilicaClusterScreen -> SilicaTensorCacheDashboard)
 *   -> SilicaViewModel -> SilicaRepository (Room + DataStore) -> TensorCacheManager -> Filesystem.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], qualifiers = "w412dp-h915dp-420dpi")
class TensorCacheEndToEndTest {

    @get:Rule
    val composeRule = createComposeRule()

    private lateinit var app: Application
    private lateinit var context: Context
    private lateinit var db: ClusterLabDatabase
    private lateinit var prefs: SilicaPreferencesRepository
    private lateinit var repository: SilicaRepository
    private lateinit var viewModel: SilicaViewModel

    @Before
    fun setUp() {
        // These CUJs cover the legacy 3-tab shell (retained behind -PsilicaNewUi=false);
        // force it via the Phase 6 test seam so the flag flip does not orphan them.
        forceLegacyUiForTest = true
        app = ApplicationProvider.getApplicationContext()
        context = app
        TensorCacheManager.updateRuntimePolicyConfig(EvictionPolicyConfig(enabled = false))
        TensorCacheManager.clearCache(context)

        db = Room.inMemoryDatabaseBuilder(context, ClusterLabDatabase::class.java)
            .allowMainThreadQueries()
            .build()
        prefs = SilicaPreferencesRepository(context)
        runBlocking {
            prefs.updateConfig {
                it.copy(
                    selectedModelId = "small-1.5b",
                    tensorCacheEnabled = true,
                    tensorCacheCapMb = 2048,
                    tensorCacheAutoEvictEnabled = true,
                    tensorCacheLowFlashAutoEvictEnabled = true,
                    tensorCacheLowFlashThresholdMb = 500,
                    tensorCacheMaxAgeAutoEvictEnabled = false,
                    tensorCacheMaxAgeHours = 168,
                    pinnedCacheModelKeys = emptySet(),
                    onboardingCompleted = true
                )
            }
        }
        repository = SilicaRepository(
            chatDao = db.silicaChatDao(),
            peerDao = db.savedPeerDao(),
            prefs = prefs
        )
    }

    @After
    fun tearDown() {
        forceLegacyUiForTest = false
        if (::viewModel.isInitialized) {
            viewModel.clearForTest()
        }
        TensorCacheManager.updateRuntimePolicyConfig(EvictionPolicyConfig(enabled = false))
        TensorCacheManager.clearCache(context)
        db.close()
    }

    private fun launchAppAndOpenClusterTab() {
        viewModel = SilicaViewModel(app, repository)
        composeRule.setContent {
            SilicaClusterTheme(darkTheme = true) {
                SilicaAppScreen(viewModel = viewModel)
            }
        }
        composeRule.waitForIdle()
        waitUntilTagExists("nav_bar_silica_cluster")
        composeRule.onNodeWithTag("nav_bar_silica_cluster").performClick()
        composeRule.waitForIdle()
        waitUntilTagExists("cluster_screen_list")
        composeRule.onNodeWithTag("cluster_screen_list")
            .performScrollToNode(hasTestTag("tensor_cache_dashboard"))
        composeRule.waitForIdle()
    }

    /**
     * Smoothly scrolls `cluster_screen_list` using interpolated `swipe(...)` gestures
     * until the target node inside the Tensor Cache Dashboard sits inside the safe
     * central touch zone (well clear of both top bar and bottom snackbars).
     */
    private fun scrollDashboardToNode(tag: String) {
        composeRule.waitForIdle()
        waitUntilTagExists("cluster_screen_list")
        if (composeRule.onAllNodesWithTag(tag, useUnmergedTree = true).fetchSemanticsNodes().isEmpty()) {
            composeRule.onNodeWithTag("cluster_screen_list")
                .performScrollToNode(hasTestTag("tensor_cache_dashboard"))
            composeRule.waitForIdle()
        }
        waitUntilTagExists(tag)
        composeRule.waitForIdle()

        val listNode = composeRule.onNodeWithTag("cluster_screen_list")
        val listBounds = listNode.fetchSemanticsNode().boundsInRoot
        val safeTop = listBounds.top + 80f
        val safeBottom = listBounds.bottom - 340f
        val targetCenterY = (safeTop + safeBottom) / 2f

        repeat(16) {
            val matches = composeRule.onAllNodesWithTag(tag, useUnmergedTree = true).fetchSemanticsNodes()
            if (matches.isEmpty()) {
                listNode.performScrollToNode(hasTestTag("tensor_cache_dashboard"))
                composeRule.waitForIdle()
                return@repeat
            }
            val node = matches.first()
            val unclippedTop = node.positionInRoot.y
            val unclippedBottom = unclippedTop + node.size.height
            val nodeCenterY = (unclippedTop + unclippedBottom) / 2f
            val clippedBounds = node.boundsInRoot
            if (nodeCenterY in safeTop..safeBottom && clippedBounds.height > 10f) return

            val maxStep = (listBounds.height * 0.65f).coerceAtLeast(300f)
            val deltaY = (nodeCenterY - targetCenterY).coerceIn(-maxStep, maxStep)
            listNode.performTouchInput {
                val dragX = (left + 18f).coerceIn(left + 4f, right - 4f)
                val midY = (top + bottom) / 2f
                val halfSpan = (kotlin.math.abs(deltaY) * 0.55f).coerceAtMost((bottom - top) * 0.42f)
                val startY = if (deltaY > 0f) midY + halfSpan else midY - halfSpan
                val endY = if (deltaY > 0f) midY - halfSpan else midY + halfSpan
                swipe(
                    start = Offset(dragX, startY),
                    end = Offset(dragX, endY),
                    durationMillis = 350L
                )
            }
            composeRule.waitForIdle()

            // Stop early only if the true unclipped position did not move (actual top/bottom limit)
            val afterMatches = composeRule.onAllNodesWithTag(tag, useUnmergedTree = true).fetchSemanticsNodes()
            if (afterMatches.isNotEmpty() && kotlin.math.abs(afterMatches.first().positionInRoot.y - unclippedTop) < 2f) {
                return
            }
        }
    }

    // These bounds only cap how long a wait may take; the assertions still decide the
    // outcome. CI runners are slower than developer machines, and this test drives the
    // whole Robolectric + Compose stack plus background eviction, so 5s was tight.
    private fun waitUntilTagExists(tag: String, timeoutMs: Long = 15_000L) {
        composeRule.waitUntil(timeoutMs) {
            composeRule.onAllNodesWithTag(tag, useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty()
        }
    }

    private fun waitUntilTagGone(tag: String, timeoutMs: Long = 15_000L) {
        composeRule.waitUntil(timeoutMs) {
            composeRule.onAllNodesWithTag(tag, useUnmergedTree = true).fetchSemanticsNodes().isEmpty()
        }
    }

    private fun waitUntilTextExists(
        text: String,
        substring: Boolean = false,
        timeoutMs: Long = 15_000L
    ) {
        composeRule.waitUntil(timeoutMs) {
            composeRule.onAllNodesWithText(text, substring = substring, useUnmergedTree = true)
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
    }

    /**
     * Waits for the persisted engine config to satisfy [predicate].
     *
     * The UI persists through a coroutine that needs the main looper, so this pumps the
     * looper between reads. Blocking inside `composeRule.waitUntil { runBlocking { ... } }`
     * starves that coroutine, which made cuj2/cuj6 time out on slower CI runners.
     */
    private fun waitUntilConfig(
        timeoutMs: Long = 15_000L,
        predicate: (com.example.data.SilicaEngineConfig) -> Boolean
    ) {
        val deadline = System.currentTimeMillis() + timeoutMs
        var last = runBlocking { prefs.configFlow.first() }
        while (System.currentTimeMillis() < deadline) {
            composeRule.waitForIdle()
            shadowOf(Looper.getMainLooper()).idle()
            last = runBlocking { prefs.configFlow.first() }
            if (predicate(last)) return
            Thread.sleep(20)
        }
        throw AssertionError(
            "engine config never matched the expected state within ${timeoutMs}ms (last=$last)"
        )
    }

    @Test
    fun cuj1_dashboardVisualizesStorageRingTelemetryAndPerModelBreakdown() {
        val chunkA = ByteArray(1024 * 64) { 0x2A }
        val chunkB = ByteArray(1024 * 32) { 0x3B }
        TensorCacheManager.putLayerData(context, "small-1.5b", 0, chunkA)
        TensorCacheManager.putLayerData(context, "small-1.5b", 1, chunkA)
        TensorCacheManager.putLayerData(context, "phi-3.5-mini-q4", 0, chunkB)
        TensorCacheManager.putLayerData(context, "llama-3.2-3b-q4", 3, chunkB)

        // Generate real hit/miss telemetry before launching UI
        assertTrue(TensorCacheManager.hasLayerCached(context, "small-1.5b", 0))
        assertTrue(TensorCacheManager.hasLayerCached(context, "small-1.5b", 1))
        assertFalse(TensorCacheManager.hasLayerCached(context, "small-1.5b", 99))

        launchAppAndOpenClusterTab()

        waitUntilTagExists("cached_model_row_small-1_5b")
        scrollDashboardToNode("tensor_cache_ring_gauge")
        composeRule.onNodeWithTag("tensor_cache_ring_gauge").assertIsDisplayed()
        scrollDashboardToNode("tensor_cache_segmented_bar")
        composeRule.onNodeWithTag("tensor_cache_segmented_bar").assertIsDisplayed()
        composeRule.onNodeWithText("HIT RATE").assertExists()
        composeRule.onNodeWithText("BW SAVED").assertExists()
        composeRule.onNodeWithText("SHARDS").assertExists()
        composeRule.onNodeWithText("FREE FLASH").assertExists()

        composeRule.onNodeWithTag("tensor_cache_breakdown_chart").assertExists()
        composeRule.onNodeWithTag("breakdown_bar_model_small-1_5b").assertExists()
        composeRule.onNodeWithTag("breakdown_bar_model_phi-3_5-mini-q4").assertExists()
        composeRule.onNodeWithTag("breakdown_bar_model_llama-3_2-3b-q4").assertExists()

        composeRule.onNodeWithTag("cached_model_row_small-1_5b").assertExists()
        composeRule.onNodeWithTag("cached_model_row_phi-3_5-mini-q4").assertExists()
        composeRule.onNodeWithTag("cached_model_row_llama-3_2-3b-q4").assertExists()
        assertTrue(
            composeRule.onAllNodesWithText("Qwen2.5-1.5B-Instruct", useUnmergedTree = true).fetchSemanticsNodes().size >= 2
        )
        assertTrue(
            composeRule.onAllNodesWithText("ACTIVE", useUnmergedTree = true).fetchSemanticsNodes().size >= 2
        )
        assertTrue(
            composeRule.onAllNodesWithText("Phi-3.5-Mini-Instruct", useUnmergedTree = true).fetchSemanticsNodes().size >= 2
        )
        assertTrue(
            composeRule.onAllNodesWithText("Llama-3.2-3B-Instruct", useUnmergedTree = true).fetchSemanticsNodes().size >= 2
        )
    }

    @Test
    fun cuj2_pinModelAndUpdateStorageCapAndAutoEvictPersistToDataStore() {
        val chunk = ByteArray(1024 * 16) { 0x44 }
        TensorCacheManager.putLayerData(context, "small-1.5b", 0, chunk)
        TensorCacheManager.putLayerData(context, "phi-3.5-mini-q4", 0, chunk)

        launchAppAndOpenClusterTab()
        scrollDashboardToNode("pin_model_phi-3_5-mini-q4")

        // Pin Phi-3.5-Mini via UI button -> PINNED tag appears & DataStore updates
        composeRule.onNodeWithTag("pin_model_phi-3_5-mini-q4").performClick()
        waitUntilTextExists("PINNED")

        val afterPinCfg = runBlocking { prefs.configFlow.first() }
        assertTrue(
            "DataStore should persist pinned model key",
            "phi-3_5-mini-q4" in afterPinCfg.pinnedCacheModelKeys
        )

        // Expand Storage Cap Budget controls and choose 512 MB preset
        scrollDashboardToNode("tensor_cache_cap_toggle_button")
        composeRule.onNodeWithTag("tensor_cache_cap_toggle_button").performClick()
        scrollDashboardToNode("tensor_cache_cap_preset_512")
        composeRule.onNodeWithTag("tensor_cache_cap_preset_512")
            .assertIsDisplayed()
            .assertIsEnabled()
            .performClick()
        waitUntilConfig { it.tensorCacheCapMb == 512 }
        assertEquals(512, runBlocking { prefs.configFlow.first().tensorCacheCapMb })

        // Toggle Auto-Evict LRU switch OFF -> persists false -> toggle back ON -> persists true
        scrollDashboardToNode("tensor_cache_auto_evict_switch")
        composeRule.onNodeWithTag("tensor_cache_auto_evict_switch").assertIsOn().performClick()
        waitUntilConfig { !it.tensorCacheAutoEvictEnabled }
        composeRule.onNodeWithTag("tensor_cache_auto_evict_switch").assertIsOff()

        scrollDashboardToNode("tensor_cache_auto_evict_switch")
        composeRule.onNodeWithTag("tensor_cache_auto_evict_switch").performClick()
        waitUntilConfig { it.tensorCacheAutoEvictEnabled }
        composeRule.onNodeWithTag("tensor_cache_auto_evict_switch").assertIsOn()

        // Trigger manual Run Policy button
        scrollDashboardToNode("run_cache_policy_button")
        composeRule.onNodeWithTag("run_cache_policy_button").performClick()
        composeRule.waitForIdle()
        assertEquals(2, TensorCacheManager.getStats(context).modelCount)
    }

    @Test
    fun cuj3_clearUnpinnedDialogProtectsActiveAndPinnedModelsAndLogsEvictionActivity() {
        val chunk = ByteArray(1024 * 64) { 0x5A }
        val activeShard = TensorCacheManager.putLayerData(context, "small-1.5b", 0, chunk)
        val pinnedShard = TensorCacheManager.putLayerData(context, "phi-3.5-mini-q4", 0, chunk)
        val unpinnedA0 = TensorCacheManager.putLayerData(context, "llama-3.2-3b-q4", 0, chunk)
        val unpinnedA1 = TensorCacheManager.putLayerData(context, "llama-3.2-3b-q4", 1, chunk)
        val unpinnedB0 = TensorCacheManager.putLayerData(context, "qwen2.5-7b-q4", 0, chunk)
        TensorCacheManager.writeShardIndexEntry(context, "llama-3.2-3b-q4", 0, 1, 1024L)
        val manifestFile = File(TensorCacheManager.getCacheDir(context), "llama-3_2-3b-q4_shard_index.meta")
        val sentinelFile = File(TensorCacheManager.getCacheDir(context), "ggml_rpc_ready_51052").apply {
            writeText("ready")
        }

        launchAppAndOpenClusterTab()
        scrollDashboardToNode("pin_model_phi-3_5-mini-q4")

        // Pin phi-3.5-mini-q4 via UI so both small-1.5b (Active) and phi-3.5-mini-q4 (Pinned) are protected
        composeRule.onNodeWithTag("pin_model_phi-3_5-mini-q4").performClick()
        waitUntilTextExists("PINNED")

        // Open Clear Unpinned confirmation dialog
        scrollDashboardToNode("clear_unpinned_cache_button")
        composeRule.onNodeWithTag("clear_unpinned_cache_button")
            .assertIsEnabled()
            .performClick()

        waitUntilTagExists("confirm_clear_unpinned_cache_button")
        composeRule.onNodeWithText("Clear Unpinned Model Shards?").assertIsDisplayed()
        composeRule.onNode(
            hasText("Evict 2 unpinned model(s) (3 shard(s))", substring = true)
        ).assertIsDisplayed()
        composeRule.onNode(
            hasText("2 protected model(s)", substring = true)
        ).assertIsDisplayed()

        // Confirm bulk eviction
        composeRule.onNodeWithTag("confirm_clear_unpinned_cache_button").performClick()

        // Wait for unpinned rows to vanish from UI
        waitUntilTagGone("cached_model_row_llama-3_2-3b-q4")
        waitUntilTagGone("cached_model_row_qwen2_5-7b-q4")

        // Verify disk state: active, pinned, and RPC sentinel survived; unpinned shards & manifest deleted
        assertTrue("Active model shard must survive Clear Unpinned", activeShard.exists())
        assertTrue("Pinned model shard must survive Clear Unpinned", pinnedShard.exists())
        assertTrue("Runtime RPC sentinel must survive Clear Unpinned", sentinelFile.exists())
        assertFalse("Unpinned Llama L0 must be deleted", unpinnedA0.exists())
        assertFalse("Unpinned Llama L1 must be deleted", unpinnedA1.exists())
        assertFalse("Unpinned Qwen 7B L0 must be deleted", unpinnedB0.exists())
        assertFalse("Unpinned manifest must be deleted", manifestFile.exists())

        // Protected rows remain visible in UI & Clear Unpinned disables with 0 unpinned remaining
        composeRule.onNodeWithTag("cached_model_row_small-1_5b").assertExists()
        composeRule.onNodeWithTag("cached_model_row_phi-3_5-mini-q4").assertExists()
        scrollDashboardToNode("clear_unpinned_cache_button")
        composeRule.onNodeWithTag("clear_unpinned_cache_button").assertIsNotEnabled()

        // Eviction Activity Log records the CLEAR_UNPINNED event and expands cleanly
        scrollDashboardToNode("toggle_eviction_log_button")
        composeRule.onNodeWithTag("toggle_eviction_log_button").performClick()
        waitUntilTagExists("eviction_event_row_clear_unpinned")
        composeRule.onNodeWithTag("eviction_event_row_clear_unpinned").assertExists()
    }

    @Test
    fun cuj4_selectiveModelEvictionAndClearAllResetDashboardToEmptyState() {
        val chunk = ByteArray(1024 * 16) { 0x31 }
        val keepFile = TensorCacheManager.putLayerData(context, "small-1.5b", 0, chunk)
        val evictFile = TensorCacheManager.putLayerData(context, "phi-3.5-mini-q4", 0, chunk)

        launchAppAndOpenClusterTab()
        scrollDashboardToNode("evict_model_phi-3_5-mini-q4")

        // Selectively evict single model via row trash button
        composeRule.onNodeWithTag("evict_model_phi-3_5-mini-q4").performClick()
        waitUntilTagGone("cached_model_row_phi-3_5-mini-q4")
        assertFalse("Evicted model file must be removed", evictFile.exists())
        assertTrue("Other model file must stay intact", keepFile.exists())

        // Tap Clear All -> confirm dialog -> verify empty state
        scrollDashboardToNode("clear_tensor_cache_button")
        composeRule.onNodeWithTag("clear_tensor_cache_button").performClick()
        waitUntilTagExists("confirm_clear_tensor_cache_button")
        composeRule.onNodeWithTag("confirm_clear_tensor_cache_button").performClick()

        waitUntilTagExists("tensor_cache_empty_state")
        assertFalse("Remaining file must be removed by Clear All", keepFile.exists())
        assertEquals(0, TensorCacheManager.getStats(context).layerCount)
    }

    @Test
    fun cuj5_verifyIntegrityDetectsCorruptAndOrphanedFilesAndPurgesThemCleanly() {
        val healthy = TensorCacheManager.putLayerData(context, "small-1.5b", 0, ByteArray(4096) { 0x7E })
        val cacheDir = TensorCacheManager.getCacheDir(context)
        val corrupt = File(cacheDir, "broken_model_layer_1.bin").apply { writeBytes(ByteArray(0)) }
        val orphan = File(cacheDir, "orphan_model_shard_index.meta").apply {
            writeText("model=orphan_model\nlayers=0..2\n")
        }
        val sentinel = File(cacheDir, "ggml_rpc_ready_51052").apply { writeText("ready") }

        launchAppAndOpenClusterTab()
        scrollDashboardToNode("verify_tensor_cache_button")

        // Tap Verify Shards -> integrity card reports issues with Purge button
        composeRule.onNodeWithTag("verify_tensor_cache_button").performClick()
        scrollDashboardToNode("purge_corrupt_cache_button")
        composeRule.onNodeWithTag("tensor_cache_integrity_card").assertExists()

        // Tap Purge -> corrupt & orphan removed, healthy shard & sentinel preserved, Purge button disappears
        composeRule.onNodeWithTag("purge_corrupt_cache_button").performClick()
        waitUntilTagGone("purge_corrupt_cache_button")

        assertTrue("Healthy shard must survive purge", healthy.exists())
        assertTrue("Runtime sentinel must survive purge", sentinel.exists())
        assertFalse("Corrupt 0-byte shard must be purged", corrupt.exists())
        assertFalse("Orphaned manifest must be purged", orphan.exists())
    }

    @Test
    fun cuj6_autoEvictConfigurationSettingsPersistLowStorageThresholdAndEvictExpiredCacheByAge() {
        val chunk = ByteArray(1024 * 32) { 0x6C }
        val activeShard = TensorCacheManager.putLayerData(context, "small-1.5b", 0, chunk)
        val expiredShard = TensorCacheManager.putLayerData(context, "llama-3.2-3b-q4", 0, chunk)
        val freshShard = TensorCacheManager.putLayerData(context, "phi-3.5-mini-q4", 0, chunk)

        // Backdate expiredShard to 10 days ago so enabling 7d (168h) age auto-eviction immediately cleans it
        val tenDaysAgoMs = System.currentTimeMillis() - (10L * 24L * 3_600_000L)
        TensorCacheManager.recordShardAccess(context, expiredShard.name, tenDaysAgoMs)
        TensorCacheManager.recordShardAccess(context, activeShard.name, tenDaysAgoMs)

        launchAppAndOpenClusterTab()
        scrollDashboardToNode("tensor_cache_low_flash_preset_1024")

        // Change Low Storage Threshold from 500 MB default -> 1 GB (1024 MB)
        composeRule.onNodeWithTag("tensor_cache_low_flash_preset_1024")
            .assertIsDisplayed()
            .assertIsEnabled()
            .performClick()
        waitUntilConfig { it.tensorCacheLowFlashThresholdMb == 1024 }
        assertEquals(1024, runBlocking { prefs.configFlow.first().tensorCacheLowFlashThresholdMb })

        // Toggle Low Storage Threshold switch OFF then back ON
        scrollDashboardToNode("tensor_cache_low_flash_switch")
        composeRule.onNodeWithTag("tensor_cache_low_flash_switch").assertIsOn().performClick()
        waitUntilConfig { !it.tensorCacheLowFlashAutoEvictEnabled }
        scrollDashboardToNode("tensor_cache_low_flash_switch")
        composeRule.onNodeWithTag("tensor_cache_low_flash_switch").assertIsOff().performClick()
        waitUntilConfig { it.tensorCacheLowFlashAutoEvictEnabled }

        // Enable Max Cache Age Limit (default 7d) -> immediately auto-evicts 10-day-old unprotected shard
        scrollDashboardToNode("tensor_cache_max_age_switch")
        composeRule.onNodeWithTag("tensor_cache_max_age_switch").assertIsOff().performClick()
        waitUntilConfig { it.tensorCacheMaxAgeAutoEvictEnabled }

        // Verify expired unprotected shard vanished while active & fresh shards remained intact
        waitUntilTagGone("cached_model_row_llama-3_2-3b-q4")
        assertFalse("10-day-old unprotected shard must be auto-evicted", expiredShard.exists())
        assertTrue("Active model shard must stay protected despite age", activeShard.exists())
        assertTrue("Fresh unprotected shard must stay intact", freshShard.exists())

        // Select 24h max age preset and verify DataStore persists 24
        scrollDashboardToNode("tensor_cache_max_age_preset_24")
        composeRule.onNodeWithTag("tensor_cache_max_age_preset_24")
            .assertIsDisplayed()
            .assertIsEnabled()
            .performClick()
        waitUntilConfig { it.tensorCacheMaxAgeHours == 24 }
        assertEquals(24, runBlocking { prefs.configFlow.first().tensorCacheMaxAgeHours })

        // Verify Eviction Activity Log recorded the Cache Age event
        scrollDashboardToNode("toggle_eviction_log_button")
        composeRule.onNodeWithTag("toggle_eviction_log_button").performClick()
        waitUntilTagExists("eviction_event_row_expired_age")
        composeRule.onNodeWithTag("eviction_event_row_expired_age").assertExists()
    }

    @Test
    fun cuj7_breakdownChartTogglesByModelAndByAgeShowsTooltipAndQuickEvicts() {
        val largeChunk = ByteArray(1024 * 64) { 0x51 }
        val smallChunk = ByteArray(1024 * 16) { 0x52 }
        val activeShard = TensorCacheManager.putLayerData(context, "small-1.5b", 0, smallChunk)
        val phiShard = TensorCacheManager.putLayerData(context, "phi-3.5-mini-q4", 0, largeChunk)
        val staleLlamaShard = TensorCacheManager.putLayerData(context, "llama-3.2-3b-q4", 0, largeChunk)

        // Backdate both activeShard and staleLlamaShard to > 7 days ago so > 7d bucket has 1 protected + 1 evictable
        val tenDaysAgoMs = System.currentTimeMillis() - (10L * 24L * 3_600_000L)
        TensorCacheManager.recordShardAccess(context, activeShard.name, tenDaysAgoMs)
        TensorCacheManager.recordShardAccess(context, staleLlamaShard.name, tenDaysAgoMs)

        launchAppAndOpenClusterTab()

        // 1. By Model mode: tap Phi-3.5-Mini bar -> tooltip opens -> Quick Evict removes Phi from disk & UI
        scrollDashboardToNode("breakdown_bar_model_phi-3_5-mini-q4")
        composeRule.onNodeWithTag("breakdown_bar_model_phi-3_5-mini-q4")
            .assertIsDisplayed()
            .performClick()

        scrollDashboardToNode("breakdown_tooltip_card")
        composeRule.onNodeWithTag("breakdown_tooltip_card").assertIsDisplayed()
        scrollDashboardToNode("breakdown_tooltip_evict_button")
        composeRule.onNodeWithTag("breakdown_tooltip_evict_button")
            .assertIsEnabled()
            .performClick()

        waitUntilTagGone("breakdown_bar_model_phi-3_5-mini-q4")
        assertFalse("Quick Evict in By Model tooltip must delete Phi shard", phiShard.exists())
        assertTrue("Active model shard must remain intact", activeShard.exists())

        // 2. Switch to By Age mode -> tap > 7d bar -> tooltip opens -> Quick Evict removes stale Llama while protecting Active
        scrollDashboardToNode("breakdown_mode_age")
        composeRule.onNodeWithTag("breakdown_mode_age").performClick()
        scrollDashboardToNode("breakdown_bar_age_over_7d")
        composeRule.onNodeWithTag("breakdown_bar_age_over_7d")
            .assertIsDisplayed()
            .performClick()

        scrollDashboardToNode("breakdown_tooltip_card")
        composeRule.onNodeWithTag("breakdown_tooltip_card").assertIsDisplayed()
        composeRule.onNode(
            hasText("1 protected shard(s)", substring = true)
        ).assertExists()

        scrollDashboardToNode("breakdown_tooltip_evict_button")
        composeRule.onNodeWithTag("breakdown_tooltip_evict_button")
            .assertIsEnabled()
            .performClick()

        waitUntilTagGone("cached_model_row_llama-3_2-3b-q4")
        assertFalse("Quick Evict in > 7d tooltip must delete stale unprotected Llama shard", staleLlamaShard.exists())
        assertTrue("Stale active shard must stay protected during age-bucket Quick Evict", activeShard.exists())

        // 3. Eviction Activity Log records the age-bucket cleanup
        scrollDashboardToNode("toggle_eviction_log_button")
        composeRule.onNodeWithTag("toggle_eviction_log_button").performClick()
        waitUntilTagExists("eviction_event_row_expired_age")
        composeRule.onNodeWithTag("eviction_event_row_expired_age").assertExists()
    }

    @Test
    fun cuj8_headerClearAllCacheButtonShowsSafetyConfirmationAndEvacuatesAllShards() {
        val chunk = ByteArray(1024 * 48) { 0x4E }
        val activeShard = TensorCacheManager.putLayerData(context, "small-1.5b", 0, chunk)
        val pinnedShard = TensorCacheManager.putLayerData(context, "phi-3.5-mini-q4", 0, chunk)
        val unpinnedShard = TensorCacheManager.putLayerData(context, "llama-3.2-3b-q4", 0, chunk)
        val sentinel = File(TensorCacheManager.getCacheDir(context), "ggml_rpc_ready_51052").apply {
            writeText("ready")
        }

        runBlocking {
            prefs.updateConfig { it.copy(pinnedCacheModelKeys = setOf("phi-3_5-mini-q4")) }
        }

        launchAppAndOpenClusterTab()
        scrollDashboardToNode("header_clear_all_cache_button")

        // 1. Tap header Clear All Cache -> safety confirmation dialog appears with model/shard summary
        composeRule.onNodeWithTag("header_clear_all_cache_button")
            .assertIsDisplayed()
            .assertIsEnabled()
            .performClick()

        waitUntilTagExists("confirm_clear_tensor_cache_button")
        composeRule.onNodeWithText("Clear All Cached Weights?").assertIsDisplayed()
        composeRule.onNode(
            hasText("Evacuate all 3 cached model(s) (3 shard(s)", substring = true)
        ).assertIsDisplayed()

        // 2. Cancel must preserve all shards safely
        composeRule.onNodeWithTag("cancel_clear_tensor_cache_button").performClick()
        waitUntilTagGone("confirm_clear_tensor_cache_button")
        assertTrue("Cancel must keep active shard", activeShard.exists())
        assertTrue("Cancel must keep pinned shard", pinnedShard.exists())
        assertTrue("Cancel must keep unpinned shard", unpinnedShard.exists())

        // 3. Tap header Clear All Cache again and confirm -> bulk evacuation removes all shards (including active & pinned)
        scrollDashboardToNode("header_clear_all_cache_button")
        composeRule.onNodeWithTag("header_clear_all_cache_button").performClick()
        waitUntilTagExists("confirm_clear_tensor_cache_button")
        composeRule.onNodeWithTag("confirm_clear_tensor_cache_button").performClick()

        waitUntilTagExists("tensor_cache_empty_state")
        assertFalse("Active shard must be evacuated by Clear All Cache", activeShard.exists())
        assertFalse("Pinned shard must be evacuated by Clear All Cache", pinnedShard.exists())
        assertFalse("Unpinned shard must be evacuated by Clear All Cache", unpinnedShard.exists())
        assertTrue("Runtime RPC sentinel must survive Clear All Cache", sentinel.exists())
        assertEquals(0, TensorCacheManager.getStats(context).layerCount)

        // 4. Header Clear All Cache button disables once cache is empty
        scrollDashboardToNode("header_clear_all_cache_button")
        composeRule.onNodeWithTag("header_clear_all_cache_button").assertIsNotEnabled()
    }
}
