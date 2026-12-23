package com.example.ui.silica

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import com.example.data.MasterClusterSnapshot
import com.example.data.RemoteClusterNodeInfo
import com.example.service.DeviceTelemetryState
import com.example.ui.theme.SilicaClusterTheme
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class SilicaLayerShardingAnimationTest {

    @get:Rule
    val compose = createComposeRule()

    private fun snapshotWithSplit(
        masterLayers: Int,
        phoneLayers: Int,
        extraLayers: Int = 0
    ): MasterClusterSnapshot {
        val nodes = buildList {
            add(
                RemoteClusterNodeInfo(
                    id = "master-1",
                    label = "Desktop Hub",
                    osType = "Windows",
                    backendDriver = "CUDA",
                    layerStart = 0,
                    layerEnd = (masterLayers - 1).coerceAtLeast(0),
                    allocatedLayers = masterLayers,
                    allocatedMb = masterLayers * 160L,
                    estimatedTokPerSec = 24f,
                    isMaster = true
                )
            )
            add(
                RemoteClusterNodeInfo(
                    id = "phone-local",
                    label = "Pixel Worker",
                    osType = "Android",
                    backendDriver = "NEON",
                    layerStart = masterLayers,
                    layerEnd = masterLayers + phoneLayers - 1,
                    allocatedLayers = phoneLayers,
                    allocatedMb = phoneLayers * 160L,
                    estimatedTokPerSec = 8f,
                    isMaster = false
                )
            )
            if (extraLayers > 0) {
                add(
                    RemoteClusterNodeInfo(
                        id = "tablet-2",
                        label = "Galaxy Tab",
                        osType = "Android",
                        backendDriver = "Vulkan",
                        layerStart = masterLayers + phoneLayers,
                        layerEnd = masterLayers + phoneLayers + extraLayers - 1,
                        allocatedLayers = extraLayers,
                        allocatedMb = extraLayers * 160L,
                        estimatedTokPerSec = 6f,
                        isMaster = false
                    )
                )
            }
        }
        return MasterClusterSnapshot(
            activeModelId = "qwen-7b",
            activeModelName = "Qwen2.5-7B",
            hasMmproj = false,
            engineRunning = true,
            totalSafePoolMb = 8192L,
            neededMb = 5120L,
            fitVerdict = "Best Fit",
            estimatedClusterTokPerSec = 18.5f,
            nodes = nodes
        )
    }

    @Test
    fun `computeTensorSplitSegments produces normalized multi node fractions`() {
        val telemetry = DeviceTelemetryState(workerId = "phone-local", safeCapMb = 3072L)
        val snap = snapshotWithSplit(masterLayers = 16, phoneLayers = 8, extraLayers = 8)

        val (total, segments) = computeTensorSplitSegments(snap, telemetry, masterReachable = true)

        assertEquals(32, total)
        assertEquals(3, segments.size)
        assertEquals(0.5f, segments[0].fraction, 0.001f)
        assertEquals(0.25f, segments[1].fraction, 0.001f)
        assertEquals(0.25f, segments[2].fraction, 0.001f)
        assertEquals("Master", segments[0].label)
        assertEquals("Phone", segments[1].label)
        assertEquals("Galaxy", segments[2].label)

        val sigA = splitSignatureFor(segments)
        val (_, shiftedSegments) = computeTensorSplitSegments(
            snapshotWithSplit(masterLayers = 12, phoneLayers = 12, extraLayers = 8),
            telemetry,
            masterReachable = true
        )
        assertNotEquals(sigA, splitSignatureFor(shiftedSegments))
    }

    @Test
    fun `rebalancing split triggers rebalancing badge and animates cleanly`() {
        compose.mainClock.autoAdvance = false
        val telemetry = DeviceTelemetryState(workerId = "phone-local", safeCapMb = 4096L)
        var currentSnapshot by mutableStateOf(snapshotWithSplit(masterLayers = 20, phoneLayers = 8))

        compose.setContent {
            SilicaClusterTheme(darkTheme = true) {
                Box(modifier = Modifier.verticalScroll(rememberScrollState())) {
                    SilicaLayerShardingCard(
                        clusterSnapshot = currentSnapshot,
                        telemetry = telemetry,
                        activeModelDisplayName = "Qwen2.5-7B",
                        isStreamingChat = false,
                        liveStreamingTokPerSec = 0f,
                        masterReachable = true
                    )
                }
            }
        }

        compose.mainClock.advanceTimeBy(600L)
        compose.onNodeWithTag("layer_sharding_card").assertIsDisplayed()
        compose.onNodeWithTag("tensor_split_bar").assertIsDisplayed()
        compose.onNodeWithTag("ram_residency_bar").assertIsDisplayed()
        compose.onAllNodesWithTag("rebalancing_badge").assertCountEquals(0)

        // Trigger auto-balancer split recalculation
        compose.runOnIdle {
            currentSnapshot = snapshotWithSplit(masterLayers = 14, phoneLayers = 14)
        }
        compose.mainClock.advanceTimeByFrame()
        compose.waitForIdle()
        compose.mainClock.advanceTimeBy(450L)

        compose.onNodeWithTag("rebalancing_badge").assertIsDisplayed()
        compose.onNodeWithText("REBALANCING").assertIsDisplayed()

        // Wait until animation + badge settle window completes
        compose.mainClock.advanceTimeBy(2600L)
        compose.waitForIdle()
        compose.onAllNodesWithTag("rebalancing_badge").assertCountEquals(0)
        assertTrue(currentSnapshot.nodes.first().allocatedLayers == 14)
    }
}
