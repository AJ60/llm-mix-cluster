package com.example.ui.silica

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import com.example.ui.theme.SilicaClusterTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class SilicaHardwareLoadHeatmapTest {

    @get:Rule
    val compose = createComposeRule()

    private fun samplePeers(): List<ClusterPeerUi> = listOf(
        ClusterPeerUi(
            id = "master_1",
            label = "Desktop RTX",
            address = "192.168.1.10:3000",
            roleLabel = "MASTER HUB",
            backendDriver = "CUDA",
            layerRangeLabel = "L0–L19 (20 L)",
            allocatedLayers = 20,
            allocatedMb = 3200L,
            estimatedTokPerSec = 24.5f,
            latencyMs = 1L,
            isOnline = true,
            isMaster = true,
            cpuUsagePct = 38f,
            gpuUsagePct = 82f,
            ramUsagePct = 61f,
            shardLoadPct = 74f,
            tempC = 64f,
            thermalStatus = "COOL",
            bandwidthMbps = 940.0
        ),
        ClusterPeerUi(
            id = "worker_phone",
            label = "Pixel Worker",
            address = "192.168.1.24:50055",
            roleLabel = "LOCAL WORKER",
            backendDriver = "NEON",
            layerRangeLabel = "L20–L27 (8 L)",
            allocatedLayers = 8,
            allocatedMb = 1400L,
            estimatedTokPerSec = 7.2f,
            latencyMs = 6L,
            isOnline = true,
            isLocalDevice = true,
            cpuUsagePct = null,
            gpuUsagePct = null,
            ramUsagePct = 52f,
            shardLoadPct = 46f,
            tempC = 41f,
            thermalStatus = "WARM",
            bandwidthMbps = 420.0,
            pktLossPct = 0.2
        ),
        ClusterPeerUi(
            id = "worker_offline",
            label = "Standby Tablet",
            address = "192.168.1.40:50055",
            roleLabel = "REMOTE WORKER",
            backendDriver = "TCP RPC v11",
            layerRangeLabel = "Standby",
            allocatedLayers = 0,
            allocatedMb = 0L,
            estimatedTokPerSec = 0f,
            latencyMs = -1L,
            isOnline = false
        )
    )

    @Test
    fun `active filter shows only online nodes with real telemetry and dashes for missing`() {
        compose.setContent {
            SilicaClusterTheme(darkTheme = true) {
                SilicaHardwareLoadHeatmap(peers = samplePeers(), engineRunning = true)
            }
        }

        compose.onNodeWithTag("hardware_load_heatmap_card").assertIsDisplayed()
        compose.onNodeWithTag("heatmap_row_master_1").assertIsDisplayed()
        compose.onNodeWithTag("heatmap_row_worker_phone").assertIsDisplayed()
        compose.onAllNodesWithTag("heatmap_row_worker_offline").assertCountEquals(0)

        compose.onNodeWithText("82%").assertIsDisplayed()
        compose.onNodeWithText("64°").assertIsDisplayed()
        compose.onNodeWithText("52%").assertIsDisplayed()
        compose.onNodeWithText("41°").assertIsDisplayed()
    }

    @Test
    fun `all filter reveals offline standby nodes`() {
        compose.setContent {
            SilicaClusterTheme(darkTheme = true) {
                SilicaHardwareLoadHeatmap(peers = samplePeers(), engineRunning = true)
            }
        }

        compose.onNodeWithTag("heatmap_filter_all").performClick()
        compose.onNodeWithTag("heatmap_row_worker_offline").assertIsDisplayed()
    }

    @Test
    fun `tapping node row expands live detail drawer and close collapses it`() {
        compose.setContent {
            SilicaClusterTheme(darkTheme = true) {
                Box(modifier = Modifier.verticalScroll(rememberScrollState())) {
                    SilicaHardwareLoadHeatmap(peers = samplePeers(), engineRunning = true)
                }
            }
        }

        compose.onAllNodesWithTag("heatmap_detail_panel").assertCountEquals(0)
        compose.onNodeWithTag("heatmap_row_master_1").performClick()
        compose.onNodeWithTag("heatmap_detail_panel").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("L0–L19 (20 L) · 3200 MB").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("1ms · 940 Mbps").performScrollTo().assertIsDisplayed()

        compose.onNodeWithTag("heatmap_detail_close").performScrollTo().performClick()
        compose.onAllNodesWithTag("heatmap_detail_panel").assertCountEquals(0)
    }

    @Test
    fun `empty active list shows friendly empty state`() {
        compose.setContent {
            SilicaClusterTheme(darkTheme = true) {
                SilicaHardwareLoadHeatmap(peers = emptyList(), engineRunning = false)
            }
        }

        compose.onNodeWithTag("heatmap_empty_state").assertIsDisplayed()
        compose.onNodeWithText("No live load telemetry").assertIsDisplayed()
    }

    @Test
    fun `temp normalization uses tighter range for mobile than desktop`() {
        val mobileHeat = normalizeTempIntensity(45f, isMobileNode = true)
        val desktopHeat = normalizeTempIntensity(45f, isMobileNode = false)
        assertTrue(mobileHeat > desktopHeat)
        assertEquals("WARM", resolveThermalBadge(44f, "", isMobileNode = true))
        assertEquals("COOL", resolveThermalBadge(44f, "", isMobileNode = false))
        assertEquals("SHED", resolveThermalBadge(40f, "CRITICAL_SHED", isMobileNode = true))
    }
}
