package com.example.ui.silica.newui

import androidx.compose.material3.MaterialTheme
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import com.example.ui.silica.ClusterPeerUi
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** Smoke tests for the Phase 5b-2 Nodes screen (stateless, no ViewModel). */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class SilicaNodesScreenTest {

    @get:Rule
    val compose = createComposeRule()

    private fun node(
        id: String = "node-1",
        label: String = "Desktop",
        isMaster: Boolean = false,
        isOnline: Boolean = true,
    ) = ClusterPeerUi(
        id = id,
        label = label,
        address = "192.168.1.5:3000",
        roleLabel = if (isMaster) "MASTER HUB" else "WORKER",
        backendDriver = "CUDA",
        layerRangeLabel = "L10-L21",
        allocatedLayers = 12,
        allocatedMb = 1200L,
        estimatedTokPerSec = 8.3f,
        latencyMs = 12L,
        isOnline = isOnline,
        isLocalDevice = false,
        isMaster = isMaster,
        isManualSavedPeer = false
    )

    private fun setContent(
        nodes: List<ClusterPeerUi>,
        activeModel: String = "Qwen2.5-7B-Instruct",
        engineRunning: Boolean = true,
    ) {
        compose.setContent {
            MaterialTheme {
                SilicaNodesScreen(
                    activeModelName = activeModel,
                    engineRunning = engineRunning,
                    fitVerdict = "Best Fit",
                    totalSafePoolMb = 6144L,
                    estimatedClusterTokPerSec = 12.5f,
                    nodes = nodes,
                    isRefreshing = false,
                    onRefresh = {},
                    onAddPeer = {},
                    onOpenQrShare = {},
                    onAutoDetect = {},
                )
            }
        }
    }

    @Test
    fun `renders node card with role layers and throughput`() {
        setContent(listOf(node()))

        compose.onAllNodesWithText("Desktop").onFirst().assertIsDisplayed()
        compose.onNodeWithText("L10-L21 · 1200 MB · 8.3 tok/s").assertIsDisplayed()
        compose.onNodeWithTag("nodes_header_model").assertIsDisplayed()
        compose.onNodeWithTag("hardware_load_heatmap_card").assertIsDisplayed()
    }

    @Test
    fun `master node shows role chip and engine state`() {
        setContent(listOf(node(label = "Desktop Hub", isMaster = true)))

        compose.onAllNodesWithText("Desktop Hub").onFirst().assertIsDisplayed()
        compose.onNodeWithText("MASTER HUB").assertIsDisplayed()
        compose.onNodeWithText("Engine online").assertIsDisplayed()
    }

    @Test
    fun `empty cluster shows auto-detect CTA`() {
        setContent(emptyList())

        compose.onNodeWithText("No nodes yet").assertIsDisplayed()
        compose.onNodeWithTag("nodes_empty_cta").assertIsDisplayed()
    }

    @Test
    fun `offline node renders with standby line`() {
        setContent(listOf(node(label = "Phone B", isOnline = false, isMaster = false).copy(allocatedLayers = 0)))

        compose.onNodeWithText("Phone B").assertIsDisplayed()
        compose.onNodeWithText("Standby — no shards allocated").assertIsDisplayed()
    }
}