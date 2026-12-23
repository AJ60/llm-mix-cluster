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
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class SilicaNetworkTelemetryMonitorTest {

    @get:Rule
    val compose = createComposeRule()

    private fun samplePeers(): List<ClusterPeerUi> = listOf(
        ClusterPeerUi(
            id = "master_1",
            label = "Desktop RTX",
            address = "127.0.0.1:3000",
            roleLabel = "MASTER HUB",
            backendDriver = "CUDA",
            layerRangeLabel = "L0–L19 (20 L)",
            allocatedLayers = 20,
            allocatedMb = 3200L,
            estimatedTokPerSec = 24.5f,
            latencyMs = 1L,
            isOnline = true,
            isMaster = true,
            bandwidthMbps = 950.0,
            bandwidthMeasured = true,
            pktLossPct = 0.0,
            linkType = "LOCAL_BUS",
            nativeRpcReady = true
        ),
        ClusterPeerUi(
            id = "worker_usb",
            label = "Pixel USB",
            address = "127.0.0.1:50055",
            roleLabel = "LOCAL WORKER",
            backendDriver = "NEON",
            layerRangeLabel = "L20–L27 (8 L)",
            allocatedLayers = 8,
            allocatedMb = 1400L,
            estimatedTokPerSec = 7.2f,
            latencyMs = 4L,
            isOnline = true,
            isLocalDevice = true,
            bandwidthMbps = 420.0,
            bandwidthMeasured = true,
            pktLossPct = 0.0,
            linkType = "USB",
            heartbeatAgeS = 3L,
            connectionStatus = "CONNECTED",
            nativeRpcReady = true
        ),
        ClusterPeerUi(
            id = "worker_wifi24",
            label = "Tablet 2.4G",
            address = "192.168.1.44:50055",
            roleLabel = "REMOTE WORKER",
            backendDriver = "NEON",
            layerRangeLabel = "Standby",
            allocatedLayers = 0,
            allocatedMb = 0L,
            estimatedTokPerSec = 0f,
            latencyMs = 22L,
            isOnline = true,
            bandwidthMbps = 48.5,
            bandwidthMeasured = false,
            pktLossPct = 1.2,
            linkType = "WIFI_2.4G",
            heartbeatAgeS = 11L,
            nativeRpcReady = false
        )
    )

    private fun seeded60sHistory(nowMs: Long = 100_000L): Map<String, List<TimedLinkSample>> = mapOf(
        "worker_usb" to listOf(
            TimedLinkSample(nowMs - 40_000L, rttMs = 3f, jitterMs = null, throughputMbps = 400f),
            TimedLinkSample(nowMs - 25_000L, rttMs = 5f, jitterMs = 2.0f, throughputMbps = 410f),
            TimedLinkSample(nowMs - 10_000L, rttMs = 4f, jitterMs = 1.0f, throughputMbps = 420f)
        )
    )

    @Test
    fun `renders live star links table with 60s jitter and throughput sparklines`() {
        val nowMs = 100_000L
        compose.setContent {
            SilicaClusterTheme(darkTheme = true) {
                Box(modifier = Modifier.verticalScroll(rememberScrollState())) {
                    SilicaNetworkTelemetryMonitor(
                        peers = samplePeers(),
                        engineRunning = true,
                        initialHistory = seeded60sHistory(nowMs),
                        clockMs = { nowMs }
                    )
                }
            }
        }

        compose.onNodeWithTag("network_telemetry_monitor_card").assertIsDisplayed()
        compose.onNodeWithTag("net_table_header").assertIsDisplayed()
        compose.onNodeWithText("JITTER (60s)").assertIsDisplayed()
        compose.onNodeWithText("THROUGHPUT (60s)").assertIsDisplayed()

        compose.onNodeWithTag("net_link_row_master_1").performScrollTo().assertIsDisplayed()
        compose.onNodeWithTag("net_jitter_sparkline_master_1", useUnmergedTree = true).performScrollTo().assertIsDisplayed()
        compose.onNodeWithTag("net_throughput_sparkline_master_1", useUnmergedTree = true).performScrollTo().assertIsDisplayed()

        compose.onNodeWithTag("net_link_row_worker_usb").performScrollTo().assertIsDisplayed()
        compose.onNodeWithTag("net_jitter_sparkline_worker_usb", useUnmergedTree = true).performScrollTo().assertIsDisplayed()
        compose.onNodeWithTag("net_throughput_sparkline_worker_usb", useUnmergedTree = true).performScrollTo().assertIsDisplayed()

        compose.onNodeWithTag("net_link_row_worker_wifi24").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("Sub-1.5ms").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("Low-Latency").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("Degraded").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("420 Mb").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("~48.5 Mb").performScrollTo().assertIsDisplayed()
    }

    @Test
    fun `transport filter isolates wired and wifi 24g links`() {
        compose.setContent {
            SilicaClusterTheme(darkTheme = true) {
                Box(modifier = Modifier.verticalScroll(rememberScrollState())) {
                    SilicaNetworkTelemetryMonitor(peers = samplePeers(), engineRunning = true)
                }
            }
        }

        compose.onNodeWithTag("net_filter_wired").performClick()
        compose.onNodeWithTag("net_link_row_master_1").performScrollTo().assertIsDisplayed()
        compose.onNodeWithTag("net_link_row_worker_usb").performScrollTo().assertIsDisplayed()
        compose.onAllNodesWithTag("net_link_row_worker_wifi24").assertCountEquals(0)

        compose.onNodeWithTag("net_filter_wifi24").performScrollTo().performClick()
        compose.onNodeWithTag("net_link_row_worker_wifi24").performScrollTo().assertIsDisplayed()
        compose.onAllNodesWithTag("net_link_row_worker_usb").assertCountEquals(0)

        compose.onNodeWithTag("net_filter_wifi5").performScrollTo().performClick()
        compose.onNodeWithTag("net_empty_state").performScrollTo().assertIsDisplayed()
    }

    @Test
    fun `tapping link row expands detail drawer with 60s charts and close collapses it`() {
        val nowMs = 100_000L
        compose.setContent {
            SilicaClusterTheme(darkTheme = true) {
                Box(modifier = Modifier.verticalScroll(rememberScrollState())) {
                    SilicaNetworkTelemetryMonitor(
                        peers = samplePeers(),
                        engineRunning = true,
                        initialHistory = seeded60sHistory(nowMs),
                        clockMs = { nowMs }
                    )
                }
            }
        }

        compose.onAllNodesWithTag("net_detail_panel").assertCountEquals(0)
        compose.onNodeWithTag("net_link_row_worker_usb").performScrollTo().performClick()
        compose.onNodeWithTag("net_detail_panel").performScrollTo().assertIsDisplayed()
        compose.onNodeWithTag("net_detail_jitter_chart").performScrollTo().assertIsDisplayed()
        compose.onNodeWithTag("net_detail_throughput_chart").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("420 Mbps (measured)").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("3s ago").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("Ready").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("L20–L27 (8 L) · 1400 MB").performScrollTo().assertIsDisplayed()

        compose.onNodeWithTag("net_detail_close").performScrollTo().performClick()
        compose.onAllNodesWithTag("net_detail_panel").assertCountEquals(0)
    }

    @Test
    fun `empty peers renders helpful empty state`() {
        compose.setContent {
            SilicaClusterTheme(darkTheme = true) {
                SilicaNetworkTelemetryMonitor(peers = emptyList(), engineRunning = false)
            }
        }

        compose.onNodeWithTag("net_empty_state").assertIsDisplayed()
        compose.onNodeWithText("No matching link probes").assertIsDisplayed()
    }

    @Test
    fun `60s timed history prunes stale entries derives jitter and computes trend delta`() {
        val t0 = 100_000L
        var history = emptyList<TimedLinkSample>()
        // First sample: jitter is null (no previous RTT to diff against)
        history = appendTimedSample(history, t0, rttMs = 4f, throughputMbps = 200f)
        assertEquals(1, history.size)
        assertNull(history.first().jitterMs)

        // Second sample 20s later: jitter = |7 - 4| = 3
        history = appendTimedSample(history, t0 + 20_000L, rttMs = 7f, throughputMbps = 250f)
        assertEquals(2, history.size)
        assertEquals(3f, history.last().jitterMs!!, 0.01f)

        // Third sample 75s after t0: t0 sample (>60s old) must be pruned, jitter = |5 - 7| = 2
        history = appendTimedSample(history, t0 + 75_000L, rttMs = 5f, throughputMbps = 200f)
        assertEquals(2, history.size)
        assertEquals(t0 + 20_000L, history.first().timestampMs)
        assertEquals(2f, history.last().jitterMs!!, 0.01f)

        assertEquals(listOf(3f, 2f), extractJitterSeries(history))
        assertEquals(listOf(250f, 200f), extractThroughputSeries(history))
        assertEquals(-20f, computeTrendDeltaPct(listOf(250f, 200f))!!, 0.01f)
        assertNull(computeTrendDeltaPct(listOf(200f)))
    }

    @Test
    fun `grade classification and rolling sample summary match expected bounds`() {
        assertEquals(LinkLatencyGrade.ULTRA_LOW, classifyLinkGrade(1.2, 0.0, isOnline = true))
        assertEquals(LinkLatencyGrade.LOW_LATENCY, classifyLinkGrade(4.5, 0.1, isOnline = true))
        assertEquals(LinkLatencyGrade.ELEVATED, classifyLinkGrade(10.0, 0.2, isOnline = true))
        assertEquals(LinkLatencyGrade.DEGRADED, classifyLinkGrade(18.0, 0.0, isOnline = true))
        assertEquals(LinkLatencyGrade.DEGRADED, classifyLinkGrade(3.0, 0.8, isOnline = true))
        assertEquals(LinkLatencyGrade.UNKNOWN, classifyLinkGrade(5.0, 0.0, isOnline = false))

        assertNull(summarizeRttSamples(emptyList()))
        val summary = summarizeRttSamples(listOf(2f, 4f, 6f, 8f, 10f))
        assertNotNull(summary)
        summary!!
        assertEquals(5, summary.count)
        assertEquals(2f, summary.minMs, 0.01f)
        assertEquals(6f, summary.p50Ms, 0.01f)
        assertEquals(10f, summary.p95Ms, 0.01f)
        assertEquals(2f, summary.jitterMs, 0.01f)

        var rolling = emptyList<Float>()
        for (i in 1..25) {
            rolling = appendRollingSample(rolling, i.toFloat(), maxSamples = 20)
        }
        assertEquals(20, rolling.size)
        assertTrue(rolling.first() == 6f && rolling.last() == 25f)
    }

    @Test
    fun `sparkline color theme toggle updates selection and notifies listener`() {
        val selections = mutableListOf<SparklineColorTheme>()
        compose.setContent {
            SilicaClusterTheme(darkTheme = true) {
                Box(modifier = Modifier.verticalScroll(rememberScrollState())) {
                    SilicaNetworkTelemetryMonitor(
                        peers = samplePeers(),
                        engineRunning = true,
                        onSparklineThemeChange = { selections += it }
                    )
                }
            }
        }

        compose.onNodeWithTag("net_sparkline_theme_bar").assertIsDisplayed()
        compose.onNodeWithTag("net_theme_emerald").assertIsDisplayed()
        compose.onNodeWithTag("net_theme_cyan").assertIsDisplayed()
        compose.onNodeWithTag("net_theme_amber").assertIsDisplayed()

        compose.onNodeWithTag("net_theme_cyan").performClick()
        compose.onNodeWithTag("net_theme_amber").performClick()
        compose.onNodeWithTag("net_theme_emerald").performClick()

        assertEquals(
            listOf(
                SparklineColorTheme.CYBERPUNK_CYAN,
                SparklineColorTheme.AMBER_WARNING,
                SparklineColorTheme.EMERALD
            ),
            selections
        )

        val emerald = resolveSparklinePalette(SparklineColorTheme.EMERALD)
        val cyan = resolveSparklinePalette(SparklineColorTheme.CYBERPUNK_CYAN)
        val amber = resolveSparklinePalette(SparklineColorTheme.AMBER_WARNING)
        assertTrue(emerald.throughputLine != cyan.throughputLine)
        assertTrue(cyan.throughputLine != amber.throughputLine)
        assertTrue(amber.jitterLine != emerald.jitterLine)
    }
}
