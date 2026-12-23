package com.example.ui.silica

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material.icons.outlined.NetworkCheck
import androidx.compose.material.icons.outlined.Palette
import androidx.compose.material.icons.outlined.WifiFind
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.minimumInteractiveComponentSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.example.R
import com.example.ui.theme.ClusterColors
import com.example.ui.theme.SilicaAmber
import com.example.ui.theme.SilicaCrimson
import com.example.ui.theme.SilicaCyan
import com.example.ui.theme.SilicaEmerald
import com.example.ui.theme.SilicaEmeraldBright
import kotlin.math.abs
import kotlin.math.ceil
import kotlin.math.roundToInt

internal const val TELEMETRY_WINDOW_MS = 60_000L
private const val MAX_TIMED_HISTORY_SAMPLES = 60

internal enum class LinkLatencyGrade(val label: String) {
    ULTRA_LOW("Sub-1.5ms"),
    LOW_LATENCY("Low-Latency"),
    ELEVATED("Elevated"),
    DEGRADED("Degraded"),
    UNKNOWN("—")
}

internal enum class LinkTransportLane {
    ALL,
    WIRED_USB,
    WIFI_5G,
    WIFI_24G
}

/** User-selectable color palettes for the 60s Recharts-inspired telemetry sparklines. */
enum class SparklineColorTheme(val testTag: String) {
    EMERALD("net_theme_emerald"),
    CYBERPUNK_CYAN("net_theme_cyan"),
    AMBER_WARNING("net_theme_amber")
}

internal data class SparklinePalette(
    val jitterLine: Color,
    val throughputLine: Color,
    val swatch: Color
)

internal fun resolveSparklinePalette(theme: SparklineColorTheme): SparklinePalette = when (theme) {
    SparklineColorTheme.EMERALD -> SparklinePalette(
        jitterLine = SilicaEmeraldBright,
        throughputLine = SilicaEmerald,
        swatch = SilicaEmerald
    )
    SparklineColorTheme.CYBERPUNK_CYAN -> SparklinePalette(
        jitterLine = ClusterColors[4],
        throughputLine = SilicaCyan,
        swatch = SilicaCyan
    )
    SparklineColorTheme.AMBER_WARNING -> SparklinePalette(
        jitterLine = SilicaCrimson,
        throughputLine = SilicaAmber,
        swatch = SilicaAmber
    )
}

data class TimedLinkSample(
    val timestampMs: Long,
    val rttMs: Float?,
    val jitterMs: Float?,
    val throughputMbps: Float?
)

internal data class RttSampleSummary(
    val count: Int,
    val minMs: Float,
    val p50Ms: Float,
    val p95Ms: Float,
    val maxMs: Float,
    val jitterMs: Float
)

internal fun classifyLinkGrade(
    rttMs: Double,
    pktLossPct: Double,
    isOnline: Boolean
): LinkLatencyGrade {
    if (!isOnline || (rttMs <= 0.0 && pktLossPct <= 0.0)) return LinkLatencyGrade.UNKNOWN
    return when {
        rttMs <= 1.5 && pktLossPct <= 0.0 -> LinkLatencyGrade.ULTRA_LOW
        rttMs <= 6.0 && pktLossPct <= 0.15 -> LinkLatencyGrade.LOW_LATENCY
        rttMs <= 14.0 && pktLossPct < 0.5 -> LinkLatencyGrade.ELEVATED
        else -> LinkLatencyGrade.DEGRADED
    }
}

internal fun linkGradeColor(grade: LinkLatencyGrade, fallback: Color): Color = when (grade) {
    LinkLatencyGrade.ULTRA_LOW -> SilicaEmerald
    LinkLatencyGrade.LOW_LATENCY -> SilicaCyan
    LinkLatencyGrade.ELEVATED -> SilicaAmber
    LinkLatencyGrade.DEGRADED -> SilicaCrimson
    LinkLatencyGrade.UNKNOWN -> fallback
}

internal fun classifyLinkTransport(
    linkType: String,
    address: String,
    isMaster: Boolean
): LinkTransportLane {
    val raw = linkType.trim().lowercase()
    val addr = address.trim().lowercase()
    return when {
        raw.contains("2.4") || raw.contains("24g") || raw.contains("wifi_2") ->
            LinkTransportLane.WIFI_24G
        raw.contains("wifi") || raw.contains("wlan") || raw.contains("5g") ->
            LinkTransportLane.WIFI_5G
        raw.contains("usb") || raw.contains("adb") || raw.contains("loopback") ||
            raw.contains("local_bus") || raw.contains("wired") || raw.contains("eth") ||
            raw.contains("lan") ->
            LinkTransportLane.WIRED_USB
        isMaster || addr.startsWith("127.0.0.1") || addr.startsWith("localhost") ->
            LinkTransportLane.WIRED_USB
        else -> LinkTransportLane.ALL
    }
}

internal fun formatTransportLabel(
    linkType: String,
    lane: LinkTransportLane,
    isMaster: Boolean
): String {
    val raw = linkType.trim().uppercase()
    return when {
        isMaster && (raw.isEmpty() || raw == "LOCAL_BUS") -> "Local Bus"
        raw.contains("USB") || raw.contains("ADB") -> "USB ADB"
        raw.contains("2.4") || raw.contains("24G") || raw.contains("WIFI_2") -> "Wi-Fi 2.4G"
        raw.contains("5G") -> "Wi-Fi 5G"
        raw.contains("WIFI") || raw.contains("WLAN") -> "Wi-Fi"
        raw.contains("ETH") || raw.contains("WIRED") -> "Ethernet"
        raw.contains("LAN") -> "LAN"
        lane == LinkTransportLane.WIRED_USB -> "Wired / USB"
        lane == LinkTransportLane.WIFI_5G -> "Wi-Fi 5G"
        lane == LinkTransportLane.WIFI_24G -> "Wi-Fi 2.4G"
        else -> "Direct"
    }
}

internal fun appendRollingSample(
    existing: List<Float>,
    sample: Float,
    maxSamples: Int = 20
): List<Float> {
    if (!sample.isFinite() || sample <= 0f) return existing
    val next = existing + sample
    return if (next.size > maxSamples) next.takeLast(maxSamples) else next
}

/**
 * Appends a timestamped link sample and prunes entries older than [windowMs] (default 60s).
 * Instantaneous jitter is derived strictly from consecutive real RTT samples (null on first sample).
 */
internal fun appendTimedSample(
    existing: List<TimedLinkSample>,
    timestampMs: Long,
    rttMs: Float?,
    throughputMbps: Float?,
    windowMs: Long = TELEMETRY_WINDOW_MS,
    maxSamples: Int = MAX_TIMED_HISTORY_SAMPLES
): List<TimedLinkSample> {
    val validRtt = rttMs?.takeIf { it.isFinite() && it > 0f }
    val validTp = throughputMbps?.takeIf { it.isFinite() && it > 0f }
    val cutoffMs = timestampMs - windowMs
    val retained = existing.filter { it.timestampMs >= cutoffMs }
    if (validRtt == null && validTp == null) return retained

    val prevRtt = retained.lastOrNull { it.rttMs != null }?.rttMs
    val instantJitter = if (validRtt != null && prevRtt != null) {
        abs(validRtt - prevRtt)
    } else {
        null
    }
    val next = retained + TimedLinkSample(
        timestampMs = timestampMs,
        rttMs = validRtt,
        jitterMs = instantJitter,
        throughputMbps = validTp
    )
    return if (next.size > maxSamples) next.takeLast(maxSamples) else next
}

internal fun extractRttSeries(samples: List<TimedLinkSample>): List<Float> =
    samples.mapNotNull { it.rttMs?.takeIf { v -> v.isFinite() && v > 0f } }

internal fun extractJitterSeries(samples: List<TimedLinkSample>): List<Float> =
    samples.mapNotNull { it.jitterMs?.takeIf { v -> v.isFinite() && v >= 0f } }

internal fun extractThroughputSeries(samples: List<TimedLinkSample>): List<Float> =
    samples.mapNotNull { it.throughputMbps?.takeIf { v -> v.isFinite() && v > 0f } }

/** Returns percentage delta from first to last sample in the window, or null when insufficient data. */
internal fun computeTrendDeltaPct(series: List<Float>): Float? {
    if (series.size < 2) return null
    val first = series.first()
    val last = series.last()
    if (!first.isFinite() || !last.isFinite() || first <= 0f) return null
    return ((last - first) / first) * 100f
}

internal fun summarizeRttSamples(samples: List<Float>): RttSampleSummary? {
    val valid = samples.filter { it.isFinite() && it > 0f }
    if (valid.isEmpty()) return null
    val sorted = valid.sorted()
    fun percentile(p: Float): Float {
        val idx = (ceil(sorted.size * p).toInt() - 1).coerceIn(0, sorted.lastIndex)
        return sorted[idx]
    }
    val jitter = if (valid.size >= 2) {
        var diffSum = 0f
        for (i in 1 until valid.size) {
            diffSum += abs(valid[i] - valid[i - 1])
        }
        diffSum / (valid.size - 1).toFloat()
    } else {
        0f
    }
    return RttSampleSummary(
        count = valid.size,
        minMs = sorted.first(),
        p50Ms = percentile(0.50f),
        p95Ms = percentile(0.95f),
        maxMs = sorted.last(),
        jitterMs = jitter
    )
}

internal fun formatBandwidthLabel(bandwidthMbps: Double, measured: Boolean): String {
    if (!bandwidthMbps.isFinite() || bandwidthMbps <= 0.0) return "—"
    val formatted = if (bandwidthMbps >= 100.0) {
        "${bandwidthMbps.roundToInt()} Mbps"
    } else {
        "${"%.1f".format(bandwidthMbps)} Mbps"
    }
    return if (measured) formatted else "~$formatted"
}

internal fun formatCompactBandwidth(bandwidthMbps: Double, measured: Boolean): String {
    if (!bandwidthMbps.isFinite() || bandwidthMbps <= 0.0) return "—"
    val formatted = if (bandwidthMbps >= 100.0) {
        "${bandwidthMbps.roundToInt()} Mb"
    } else {
        "${"%.1f".format(bandwidthMbps)} Mb"
    }
    return if (measured) formatted else "~$formatted"
}

internal fun filterTelemetryLinks(
    peers: List<ClusterPeerUi>,
    lane: LinkTransportLane
): List<ClusterPeerUi> {
    val matched = if (lane == LinkTransportLane.ALL) {
        peers
    } else {
        peers.filter { classifyLinkTransport(it.linkType, it.address, it.isMaster) == lane }
    }
    return matched.sortedWith(
        compareByDescending<ClusterPeerUi> { it.isOnline }
            .thenByDescending { it.isMaster }
            .thenBy { if (it.latencyMs > 0L) it.latencyMs else Long.MAX_VALUE }
    )
}

@Composable
fun SilicaNetworkTelemetryMonitor(
    peers: List<ClusterPeerUi>,
    engineRunning: Boolean,
    modifier: Modifier = Modifier,
    initialHistory: Map<String, List<TimedLinkSample>> = emptyMap(),
    initialSparklineTheme: SparklineColorTheme = SparklineColorTheme.EMERALD,
    onSparklineThemeChange: (SparklineColorTheme) -> Unit = {},
    clockMs: () -> Long = { System.currentTimeMillis() }
) {
    val cs = MaterialTheme.colorScheme
    var selectedLane by remember { mutableStateOf(LinkTransportLane.ALL) }
    var selectedPeerId by remember { mutableStateOf<String?>(null) }
    var sparklineTheme by rememberSaveable { mutableStateOf(initialSparklineTheme) }
    val rawPalette = remember(sparklineTheme) { resolveSparklinePalette(sparklineTheme) }
    val animatedJitterColor by animateColorAsState(
        targetValue = rawPalette.jitterLine,
        animationSpec = tween(durationMillis = 280),
        label = "sparkline_jitter_color"
    )
    val animatedThroughputColor by animateColorAsState(
        targetValue = rawPalette.throughputLine,
        animationSpec = tween(durationMillis = 280),
        label = "sparkline_throughput_color"
    )
    val activePalette = SparklinePalette(
        jitterLine = animatedJitterColor,
        throughputLine = animatedThroughputColor,
        swatch = rawPalette.swatch
    )
    val timedHistory = remember {
        mutableStateMapOf<String, List<TimedLinkSample>>().apply {
            initialHistory.forEach { (id, samples) -> put(id, samples) }
        }
    }

    LaunchedEffect(peers) {
        val nowMs = clockMs()
        val activeIds = peers.mapTo(hashSetOf()) { it.id }
        timedHistory.keys.toList().forEach { id ->
            if (id !in activeIds) timedHistory.remove(id)
        }
        peers.forEach { peer ->
            val existing = timedHistory[peer.id].orEmpty()
            if (peer.isOnline && (peer.latencyMs > 0L || peer.bandwidthMbps > 0.0)) {
                timedHistory[peer.id] = appendTimedSample(
                    existing = existing,
                    timestampMs = nowMs,
                    rttMs = peer.latencyMs.takeIf { it > 0L }?.toFloat(),
                    throughputMbps = peer.bandwidthMbps.takeIf { it > 0.0 }?.toFloat()
                )
            } else {
                val cutoffMs = nowMs - TELEMETRY_WINDOW_MS
                timedHistory[peer.id] = existing.filter { it.timestampMs >= cutoffMs }
            }
        }
    }

    val visibleLinks = remember(peers, selectedLane) {
        filterTelemetryLinks(peers, selectedLane)
    }

    val onlinePeers = remember(peers) { peers.filter { it.isOnline } }
    val rttSamples = remember(onlinePeers) { onlinePeers.mapNotNull { it.latencyMs.takeIf { ms -> ms > 0L } } }
    val avgRttMs = remember(rttSamples) {
        if (rttSamples.isNotEmpty()) rttSamples.average() else null
    }
    val workerBws = remember(onlinePeers) {
        onlinePeers.filter { !it.isMaster && it.bandwidthMbps > 0.0 }.map { it.bandwidthMbps }
    }
    val allBws = remember(onlinePeers) {
        onlinePeers.filter { it.bandwidthMbps > 0.0 }.map { it.bandwidthMbps }
    }
    val linkBwMbps = remember(workerBws, allBws) {
        when {
            workerBws.isNotEmpty() -> workerBws.minOrNull()
            allBws.isNotEmpty() -> allBws.maxOrNull()
            else -> null
        }
    }
    val maxLossPct = remember(onlinePeers) {
        onlinePeers.maxOfOrNull { it.pktLossPct.coerceAtLeast(0.0) }
    }
    val selectedPeer = remember(visibleLinks, selectedPeerId) {
        visibleLinks.firstOrNull { it.id == selectedPeerId }
    }

    val pulseTransition = rememberInfiniteTransition(label = "net_pulse")
    val pulseAlpha by pulseTransition.animateFloat(
        initialValue = 0.4f,
        targetValue = 1.0f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = 1200, easing = LinearEasing),
            repeatMode = RepeatMode.Reverse
        ),
        label = "net_pulse_alpha"
    )
    val hasActiveProbe = engineRunning || rttSamples.isNotEmpty()

    Surface(
        shape = MaterialTheme.shapes.large,
        color = cs.surfaceContainer,
        border = BorderStroke(1.dp, cs.outlineVariant),
        modifier = modifier
            .fillMaxWidth()
            .testTag("network_telemetry_monitor_card")
    ) {
        Column(
            modifier = Modifier.padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp)
        ) {
            // Header
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier.weight(1f)
                ) {
                    Box(
                        modifier = Modifier
                            .size(32.dp)
                            .clip(RoundedCornerShape(8.dp))
                            .background(cs.secondaryContainer.copy(alpha = 0.7f)),
                        contentAlignment = Alignment.Center
                    ) {
                        Icon(
                            imageVector = Icons.Outlined.NetworkCheck,
                            contentDescription = stringResource(R.string.cluster_net_title),
                            tint = cs.secondary,
                            modifier = Modifier.size(18.dp)
                        )
                    }
                    Column(verticalArrangement = Arrangement.spacedBy(1.dp)) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(6.dp)
                        ) {
                            Text(
                                text = stringResource(R.string.cluster_net_title),
                                style = MaterialTheme.typography.titleSmall,
                                fontWeight = FontWeight.SemiBold,
                                color = cs.onSurface,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis
                            )
                            Box(
                                modifier = Modifier
                                    .size(7.dp)
                                    .alpha(if (hasActiveProbe) pulseAlpha else 0.4f)
                                    .clip(CircleShape)
                                    .background(if (hasActiveProbe) activePalette.swatch else cs.outline)
                            )
                        }
                        Text(
                            text = stringResource(R.string.cluster_net_subtitle),
                            style = MaterialTheme.typography.labelSmall,
                            color = cs.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis
                        )
                    }
                }
            }

            // Cluster-wide link KPI strip
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(6.dp)
            ) {
                NetKpiPill(
                    label = stringResource(R.string.cluster_net_kpi_avg_rtt),
                    value = avgRttMs?.let { "${"%.1f".format(it)} ms" } ?: "—",
                    accent = when {
                        avgRttMs == null -> cs.onSurfaceVariant
                        avgRttMs <= 1.5 -> SilicaEmerald
                        avgRttMs <= 6.0 -> SilicaCyan
                        avgRttMs <= 14.0 -> SilicaAmber
                        else -> SilicaCrimson
                    },
                    modifier = Modifier.weight(1f)
                )
                NetKpiPill(
                    label = stringResource(R.string.cluster_net_kpi_min_bw),
                    value = linkBwMbps?.let {
                        if (it >= 100.0) "${it.roundToInt()} Mb" else "${"%.0f".format(it)} Mb"
                    } ?: "—",
                    accent = if (linkBwMbps != null) cs.secondary else cs.onSurfaceVariant,
                    modifier = Modifier.weight(1f)
                )
                NetKpiPill(
                    label = stringResource(R.string.cluster_net_kpi_max_loss),
                    value = maxLossPct?.let { "${"%.1f".format(it)}%" } ?: "—",
                    accent = when {
                        maxLossPct == null -> cs.onSurfaceVariant
                        maxLossPct <= 0.0 -> SilicaEmerald
                        maxLossPct < 0.5 -> SilicaAmber
                        else -> SilicaCrimson
                    },
                    modifier = Modifier.weight(1f)
                )
                NetKpiPill(
                    label = stringResource(R.string.cluster_net_kpi_links),
                    value = "${onlinePeers.size}/${peers.size}",
                    accent = if (onlinePeers.isNotEmpty()) cs.primary else cs.onSurfaceVariant,
                    modifier = Modifier.weight(1f)
                )
            }

            // Transport lane filter chips
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .horizontalScroll(rememberScrollState()),
                horizontalArrangement = Arrangement.spacedBy(6.dp)
            ) {
                LinkFilterChip(
                    label = stringResource(R.string.cluster_net_filter_all),
                    selected = selectedLane == LinkTransportLane.ALL,
                    testTag = "net_filter_all",
                    onClick = { selectedLane = LinkTransportLane.ALL }
                )
                LinkFilterChip(
                    label = stringResource(R.string.cluster_net_filter_wired),
                    selected = selectedLane == LinkTransportLane.WIRED_USB,
                    testTag = "net_filter_wired",
                    onClick = { selectedLane = LinkTransportLane.WIRED_USB }
                )
                LinkFilterChip(
                    label = stringResource(R.string.cluster_net_filter_wifi5),
                    selected = selectedLane == LinkTransportLane.WIFI_5G,
                    testTag = "net_filter_wifi5",
                    onClick = { selectedLane = LinkTransportLane.WIFI_5G }
                )
                LinkFilterChip(
                    label = stringResource(R.string.cluster_net_filter_wifi24),
                    selected = selectedLane == LinkTransportLane.WIFI_24G,
                    testTag = "net_filter_wifi24",
                    onClick = { selectedLane = LinkTransportLane.WIFI_24G }
                )
            }

            // Sparkline color theme toggle bar
            SparklineThemeToggleBar(
                selectedTheme = sparklineTheme,
                onSelectTheme = { chosen ->
                    sparklineTheme = chosen
                    onSparklineThemeChange(chosen)
                }
            )

            // Link nodes table or empty state
            if (visibleLinks.isEmpty()) {
                NetEmptyState()
            } else {
                // Table header row for the 60s sparkline trends
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 4.dp)
                        .testTag("net_table_header"),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    Text(
                        text = stringResource(R.string.cluster_net_col_jitter),
                        style = MaterialTheme.typography.labelSmall,
                        color = cs.onSurfaceVariant.copy(alpha = 0.85f),
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f)
                    )
                    Text(
                        text = stringResource(R.string.cluster_net_col_throughput),
                        style = MaterialTheme.typography.labelSmall,
                        color = cs.onSurfaceVariant.copy(alpha = 0.85f),
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f)
                    )
                    Text(
                        text = stringResource(R.string.cluster_net_col_rtt),
                        style = MaterialTheme.typography.labelSmall,
                        color = cs.onSurfaceVariant.copy(alpha = 0.85f),
                        fontWeight = FontWeight.SemiBold,
                        textAlign = TextAlign.End,
                        modifier = Modifier.width(56.dp)
                    )
                }

                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    visibleLinks.forEach { peer ->
                        val timedSamples = timedHistory[peer.id].orEmpty()
                        LinkTelemetryRow(
                            peer = peer,
                            timedSamples = timedSamples,
                            palette = activePalette,
                            isSelected = selectedPeer?.id == peer.id,
                            isLive = hasActiveProbe && peer.isOnline,
                            pulseAlpha = pulseAlpha,
                            onClick = {
                                selectedPeerId = if (selectedPeerId == peer.id) null else peer.id
                            }
                        )
                    }
                }

                // Expandable detail drawer for selected link
                AnimatedVisibility(
                    visible = selectedPeer != null,
                    enter = expandVertically() + fadeIn(),
                    exit = shrinkVertically() + fadeOut()
                ) {
                    selectedPeer?.let { peer ->
                        val timedSamples = timedHistory[peer.id].orEmpty()
                        val rttSeries = extractRttSeries(timedSamples).ifEmpty {
                            if (peer.isOnline && peer.latencyMs > 0L) {
                                listOf(peer.latencyMs.toFloat())
                            } else {
                                emptyList()
                            }
                        }
                        val jitterSeries = extractJitterSeries(timedSamples)
                        val throughputSeries = extractThroughputSeries(timedSamples).ifEmpty {
                            if (peer.isOnline && peer.bandwidthMbps > 0.0) {
                                listOf(peer.bandwidthMbps.toFloat())
                            } else {
                                emptyList()
                            }
                        }
                        LinkDetailDrawer(
                            peer = peer,
                            summary = summarizeRttSamples(rttSeries),
                            jitterSeries = jitterSeries,
                            throughputSeries = throughputSeries,
                            palette = activePalette,
                            onClose = { selectedPeerId = null }
                        )
                    }
                }

                Text(
                    text = stringResource(R.string.cluster_net_tap_hint),
                    style = MaterialTheme.typography.labelSmall,
                    color = cs.onSurfaceVariant.copy(alpha = 0.8f)
                )
            }

            HorizontalDivider(color = cs.outlineVariant.copy(alpha = 0.5f))
            Text(
                text = stringResource(R.string.cluster_net_legend),
                style = MaterialTheme.typography.labelSmall,
                color = cs.onSurfaceVariant
            )
        }
    }
}

@Composable
private fun NetKpiPill(
    label: String,
    value: String,
    accent: Color,
    modifier: Modifier = Modifier
) {
    val cs = MaterialTheme.colorScheme
    Column(
        modifier = modifier
            .clip(RoundedCornerShape(10.dp))
            .background(cs.surfaceContainerLowest)
            .padding(horizontal = 8.dp, vertical = 7.dp),
        verticalArrangement = Arrangement.spacedBy(2.dp)
    ) {
        Text(
            text = label,
            style = MaterialTheme.typography.labelSmall,
            color = cs.onSurfaceVariant,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis
        )
        Text(
            text = value,
            style = MaterialTheme.typography.labelLarge,
            fontFamily = FontFamily.Monospace,
            fontWeight = FontWeight.Bold,
            color = accent,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis
        )
    }
}

@Composable
private fun LinkFilterChip(
    label: String,
    selected: Boolean,
    testTag: String,
    onClick: () -> Unit
) {
    val cs = MaterialTheme.colorScheme
    Surface(
        shape = RoundedCornerShape(999.dp),
        color = if (selected) cs.secondaryContainer else cs.surfaceContainerLowest,
        border = BorderStroke(
            width = 1.dp,
            color = if (selected) cs.secondary else cs.outlineVariant
        ),
        modifier = Modifier
            .minimumInteractiveComponentSize()
            .clip(RoundedCornerShape(999.dp))
            .clickable(onClick = onClick)
            .testTag(testTag)
    ) {
        Box(
            modifier = Modifier.padding(horizontal = 12.dp, vertical = 8.dp),
            contentAlignment = Alignment.Center
        ) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelSmall,
                fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                color = if (selected) cs.onSecondaryContainer else cs.onSurfaceVariant,
                maxLines = 1
            )
        }
    }
}

@Composable
private fun SparklineThemeToggleBar(
    selectedTheme: SparklineColorTheme,
    onSelectTheme: (SparklineColorTheme) -> Unit
) {
    val cs = MaterialTheme.colorScheme
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .horizontalScroll(rememberScrollState())
            .testTag("net_sparkline_theme_bar"),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp)
    ) {
        Icon(
            imageVector = Icons.Outlined.Palette,
            contentDescription = stringResource(R.string.cluster_net_theme_label),
            tint = cs.onSurfaceVariant,
            modifier = Modifier.size(16.dp)
        )
        SparklineColorTheme.entries.forEach { theme ->
            val palette = resolveSparklinePalette(theme)
            val isSelected = selectedTheme == theme
            val label = stringResource(
                when (theme) {
                    SparklineColorTheme.EMERALD -> R.string.cluster_net_theme_emerald
                    SparklineColorTheme.CYBERPUNK_CYAN -> R.string.cluster_net_theme_cyan
                    SparklineColorTheme.AMBER_WARNING -> R.string.cluster_net_theme_amber
                }
            )
            Surface(
                shape = RoundedCornerShape(999.dp),
                color = if (isSelected) palette.swatch.copy(alpha = 0.16f) else cs.surfaceContainerLowest,
                border = BorderStroke(
                    width = if (isSelected) 1.25.dp else 1.dp,
                    color = if (isSelected) palette.swatch else cs.outlineVariant
                ),
                modifier = Modifier
                    .minimumInteractiveComponentSize()
                    .clip(RoundedCornerShape(999.dp))
                    .clickable { onSelectTheme(theme) }
                    .semantics {
                        selected = isSelected
                        contentDescription = "Use $label sparkline theme"
                    }
                    .testTag(theme.testTag)
            ) {
                Row(
                    modifier = Modifier.padding(horizontal = 10.dp, vertical = 7.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp)
                ) {
                    Box(
                        modifier = Modifier
                            .size(9.dp)
                            .clip(CircleShape)
                            .background(
                                Brush.linearGradient(
                                    colors = listOf(palette.throughputLine, palette.jitterLine)
                                )
                            )
                    )
                    Text(
                        text = label,
                        style = MaterialTheme.typography.labelSmall,
                        fontWeight = if (isSelected) FontWeight.SemiBold else FontWeight.Medium,
                        color = if (isSelected) cs.onSurface else cs.onSurfaceVariant,
                        maxLines = 1
                    )
                }
            }
        }
    }
}

@Composable
private fun LinkTelemetryRow(
    peer: ClusterPeerUi,
    timedSamples: List<TimedLinkSample>,
    palette: SparklinePalette,
    isSelected: Boolean,
    isLive: Boolean,
    pulseAlpha: Float,
    onClick: () -> Unit
) {
    val cs = MaterialTheme.colorScheme
    val lane = classifyLinkTransport(peer.linkType, peer.address, peer.isMaster)
    val transportLabel = formatTransportLabel(peer.linkType, lane, peer.isMaster)
    val grade = classifyLinkGrade(peer.latencyMs.toDouble(), peer.pktLossPct, peer.isOnline)
    val accent = linkGradeColor(grade, cs.outline)
    val linkTitle = if (peer.isMaster) {
        peer.label
    } else {
        "Master ↔ ${peer.label}"
    }

    val jitterSeries = remember(timedSamples) { extractJitterSeries(timedSamples) }
    val latestJitter = jitterSeries.lastOrNull()
    val jColor = if (latestJitter != null) palette.jitterLine else cs.outline

    val throughputSeries = remember(timedSamples, peer.isOnline, peer.bandwidthMbps) {
        extractThroughputSeries(timedSamples).ifEmpty {
            if (peer.isOnline && peer.bandwidthMbps > 0.0) {
                listOf(peer.bandwidthMbps.toFloat())
            } else {
                emptyList()
            }
        }
    }
    val tpColor = if (peer.bandwidthMbps > 0.0) palette.throughputLine else cs.outline
    val tpDelta = remember(throughputSeries) { computeTrendDeltaPct(throughputSeries) }
    val jitterDelta = remember(jitterSeries) { computeTrendDeltaPct(jitterSeries) }

    Surface(
        shape = RoundedCornerShape(12.dp),
        color = if (isSelected) cs.surfaceContainerHighest else cs.surfaceContainerLowest,
        border = BorderStroke(
            width = if (isSelected) 1.5.dp else 1.dp,
            color = if (isSelected) accent.copy(alpha = 0.85f) else cs.outlineVariant.copy(alpha = 0.7f)
        ),
        modifier = Modifier
            .fillMaxWidth()
            .minimumInteractiveComponentSize()
            .clip(RoundedCornerShape(12.dp))
            .clickable(onClick = onClick)
            .testTag("net_link_row_${peer.id}")
    ) {
        Column(
            modifier = Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp)
        ) {
            // Node identity & transport/grade badges
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(7.dp),
                    modifier = Modifier.weight(1f)
                ) {
                    Box(
                        modifier = Modifier
                            .size(8.dp)
                            .clip(CircleShape)
                            .background(if (peer.isOnline) accent else cs.outline)
                    )
                    Text(
                        text = linkTitle,
                        style = MaterialTheme.typography.bodySmall,
                        fontWeight = FontWeight.SemiBold,
                        color = cs.onSurface,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                }
                Spacer(Modifier.width(6.dp))
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(4.dp)
                ) {
                    CompactBadge(
                        text = transportLabel,
                        fg = cs.onSurfaceVariant,
                        bg = cs.surfaceContainerHigh
                    )
                    CompactBadge(
                        text = grade.label,
                        fg = accent,
                        bg = accent.copy(alpha = 0.14f)
                    )
                }
            }

            // Nodes table sparkline cells: Jitter (60s) | Throughput (60s) | RTT & Loss
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp)
            ) {
                // Jitter 60s mini sparkline cell
                SparklineTableCell(
                    valueText = latestJitter?.let { "±${"%.1f".format(it)}ms" } ?: "—",
                    valueColor = if (latestJitter != null) jColor else cs.onSurfaceVariant,
                    badgeText = jitterDelta?.let { formatTrendDelta(it) },
                    badgeColor = when {
                        jitterDelta == null -> cs.onSurfaceVariant
                        jitterDelta > 10f -> SilicaCrimson
                        jitterDelta < -10f -> SilicaEmerald
                        else -> cs.onSurfaceVariant
                    },
                    samples = jitterSeries,
                    lineColor = jColor,
                    gridColor = cs.outlineVariant.copy(alpha = 0.45f),
                    contentDesc = "60-second jitter trend for ${peer.label}",
                    isLive = isLive,
                    pulseAlpha = pulseAlpha,
                    minFloorZero = true,
                    sparklineTestTag = "net_jitter_sparkline_${peer.id}",
                    modifier = Modifier.weight(1f)
                )

                // Throughput 60s mini sparkline cell
                SparklineTableCell(
                    valueText = formatCompactBandwidth(peer.bandwidthMbps, peer.bandwidthMeasured),
                    valueColor = if (peer.bandwidthMbps > 0.0) tpColor else cs.onSurfaceVariant,
                    badgeText = tpDelta?.let { formatTrendDelta(it) } ?: if (peer.bandwidthMbps > 0.0) {
                        stringResource(
                            if (peer.bandwidthMeasured) {
                                R.string.cluster_net_measured_badge
                            } else {
                                R.string.cluster_net_estimated_badge
                            }
                        )
                    } else null,
                    badgeColor = when {
                        tpDelta != null && tpDelta < -10f -> SilicaAmber
                        tpDelta != null && tpDelta > 10f -> SilicaEmerald
                        peer.bandwidthMeasured -> SilicaEmerald
                        else -> cs.onSurfaceVariant
                    },
                    samples = throughputSeries,
                    lineColor = tpColor,
                    gridColor = cs.outlineVariant.copy(alpha = 0.45f),
                    contentDesc = "60-second throughput trend for ${peer.label}",
                    isLive = isLive,
                    pulseAlpha = pulseAlpha,
                    minFloorZero = false,
                    sparklineTestTag = "net_throughput_sparkline_${peer.id}",
                    modifier = Modifier.weight(1f)
                )

                // Trailing RTT & Packet Loss column
                Column(
                    horizontalAlignment = Alignment.End,
                    modifier = Modifier.width(56.dp)
                ) {
                    Text(
                        text = if (peer.isOnline && peer.latencyMs > 0L) {
                            "${peer.latencyMs} ms"
                        } else {
                            "—"
                        },
                        style = MaterialTheme.typography.labelLarge,
                        fontFamily = FontFamily.Monospace,
                        fontWeight = FontWeight.Bold,
                        color = if (peer.isOnline) accent else cs.onSurfaceVariant,
                        maxLines = 1
                    )
                    Text(
                        text = if (peer.isOnline) {
                            "${"%.1f".format(peer.pktLossPct.coerceAtLeast(0.0))}% loss"
                        } else {
                            "—"
                        },
                        style = MaterialTheme.typography.labelSmall,
                        fontFamily = FontFamily.Monospace,
                        fontWeight = FontWeight.Medium,
                        color = when {
                            !peer.isOnline -> cs.onSurfaceVariant
                            peer.pktLossPct <= 0.0 -> SilicaEmerald
                            peer.pktLossPct < 0.5 -> SilicaAmber
                            else -> SilicaCrimson
                        },
                        maxLines = 1
                    )
                }
            }
        }
    }
}

private fun formatTrendDelta(deltaPct: Float): String {
    val rounded = deltaPct.roundToInt()
    return when {
        rounded > 0 -> "+$rounded%"
        rounded < 0 -> "$rounded%"
        else -> "0%"
    }
}

@Composable
private fun SparklineTableCell(
    valueText: String,
    valueColor: Color,
    badgeText: String?,
    badgeColor: Color,
    samples: List<Float>,
    lineColor: Color,
    gridColor: Color,
    contentDesc: String,
    isLive: Boolean,
    pulseAlpha: Float,
    minFloorZero: Boolean,
    sparklineTestTag: String,
    modifier: Modifier = Modifier
) {
    Column(
        modifier = modifier
            .clip(RoundedCornerShape(8.dp))
            .background(MaterialTheme.colorScheme.surfaceContainer.copy(alpha = 0.65f))
            .padding(horizontal = 6.dp, vertical = 4.dp),
        verticalArrangement = Arrangement.spacedBy(3.dp)
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically
        ) {
            Text(
                text = valueText,
                style = MaterialTheme.typography.labelSmall,
                fontFamily = FontFamily.Monospace,
                fontWeight = FontWeight.SemiBold,
                color = valueColor,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )
            if (!badgeText.isNullOrBlank()) {
                Text(
                    text = badgeText,
                    style = MaterialTheme.typography.labelSmall,
                    fontFamily = FontFamily.Monospace,
                    color = badgeColor,
                    maxLines = 1
                )
            }
        }
        MiniRechartsSparkline(
            samples = samples,
            lineColor = lineColor,
            gridColor = gridColor,
            contentDesc = contentDesc,
            isLive = isLive,
            pulseAlpha = pulseAlpha,
            minFloorZero = minFloorZero,
            modifier = Modifier
                .fillMaxWidth()
                .height(24.dp)
                .testTag(sparklineTestTag)
        )
    }
}

/**
 * Recharts-inspired smooth AreaChart sparkline with dashed reference grid, vertical gradient fill,
 * cubic Bézier smoothing, and pulsing active terminal dot. Draws exclusively using DrawScope size.
 */
@Composable
private fun MiniRechartsSparkline(
    samples: List<Float>,
    lineColor: Color,
    gridColor: Color,
    contentDesc: String,
    isLive: Boolean,
    pulseAlpha: Float,
    minFloorZero: Boolean,
    modifier: Modifier = Modifier
) {
    Canvas(
        modifier = modifier.semantics { contentDescription = contentDesc }
    ) {
        val w = size.width
        val h = size.height
        if (w <= 0f || h <= 0f) return@Canvas

        val dashEffect = PathEffect.dashPathEffect(floatArrayOf(6f, 6f), 0f)
        // Subtle Recharts-style dashed horizontal reference lines
        drawLine(
            color = gridColor,
            start = Offset(0f, h * 0.5f),
            end = Offset(w, h * 0.5f),
            strokeWidth = 0.8.dp.toPx(),
            pathEffect = dashEffect
        )
        drawLine(
            color = gridColor.copy(alpha = 0.3f),
            start = Offset(0f, h - 1.dp.toPx()),
            end = Offset(w, h - 1.dp.toPx()),
            strokeWidth = 0.6.dp.toPx()
        )

        if (samples.isEmpty()) return@Canvas

        val padX = 3.dp.toPx()
        val padY = 4.dp.toPx()
        val usableW = (w - padX * 2f).coerceAtLeast(2f)
        val usableH = (h - padY * 2f).coerceAtLeast(2f)

        if (samples.size == 1) {
            val y = if (minFloorZero && samples.first() <= 0f) h - padY else h * 0.5f
            val fillPath = Path().apply {
                moveTo(padX, h)
                lineTo(padX, y)
                lineTo(w - padX, y)
                lineTo(w - padX, h)
                close()
            }
            drawPath(
                path = fillPath,
                brush = Brush.verticalGradient(
                    colors = listOf(lineColor.copy(alpha = 0.16f), Color.Transparent)
                )
            )
            drawLine(
                color = lineColor.copy(alpha = 0.65f),
                start = Offset(padX, y),
                end = Offset(w - padX, y),
                strokeWidth = 1.5.dp.toPx(),
                cap = StrokeCap.Round
            )
            val endCenter = Offset(w - padX, y)
            if (isLive) {
                drawCircle(
                    color = lineColor.copy(alpha = 0.30f * pulseAlpha),
                    radius = 5.dp.toPx(),
                    center = endCenter
                )
            }
            drawCircle(
                color = lineColor,
                radius = 2.6.dp.toPx(),
                center = endCenter
            )
            return@Canvas
        }

        val rawMin = samples.minOrNull() ?: 0f
        val rawMax = samples.maxOrNull() ?: rawMin
        val minVal = if (minFloorZero) 0f else rawMin
        val span = (rawMax - minVal).takeIf { it > 0.001f } ?: 1f
        val isFlat = (rawMax - rawMin) <= 0.001f
        val stepX = usableW / (samples.size - 1).toFloat()

        val points = samples.mapIndexed { idx, v ->
            val x = padX + idx * stepX
            val normalized = if (isFlat) {
                if (minFloorZero && rawMax <= 0.001f) 0f else 0.5f
            } else {
                ((v - minVal) / span).coerceIn(0f, 1f)
            }
            Offset(x, h - padY - normalized * usableH)
        }

        // Smooth cubic Bézier curve (monotone-style horizontal control points)
        val linePath = Path().apply {
            moveTo(points.first().x, points.first().y)
            for (i in 1 until points.size) {
                val prev = points[i - 1]
                val curr = points[i]
                val ctrlX = (prev.x + curr.x) * 0.5f
                cubicTo(ctrlX, prev.y, ctrlX, curr.y, curr.x, curr.y)
            }
        }
        val fillPath = Path().apply {
            addPath(linePath)
            lineTo(points.last().x, h)
            lineTo(points.first().x, h)
            close()
        }

        drawPath(
            path = fillPath,
            brush = Brush.verticalGradient(
                colors = listOf(lineColor.copy(alpha = 0.30f), Color.Transparent)
            )
        )
        drawPath(
            path = linePath,
            color = lineColor,
            style = Stroke(width = 1.7.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round)
        )

        val lastPt = points.last()
        if (isLive) {
            drawCircle(
                color = lineColor.copy(alpha = 0.32f * pulseAlpha),
                radius = 5.dp.toPx(),
                center = lastPt
            )
        }
        drawCircle(
            color = lineColor,
            radius = 2.6.dp.toPx(),
            center = lastPt
        )
    }
}

@Composable
private fun LinkDetailDrawer(
    peer: ClusterPeerUi,
    summary: RttSampleSummary?,
    jitterSeries: List<Float>,
    throughputSeries: List<Float>,
    palette: SparklinePalette,
    onClose: () -> Unit
) {
    val cs = MaterialTheme.colorScheme
    val bwStatus = if (peer.bandwidthMbps > 0.0) {
        val tag = if (peer.bandwidthMeasured) {
            stringResource(R.string.cluster_net_measured_badge)
        } else {
            stringResource(R.string.cluster_net_estimated_badge)
        }
        "${formatBandwidthLabel(peer.bandwidthMbps, peer.bandwidthMeasured)} ($tag)"
    } else {
        "Unprobed"
    }
    val rpcLabel = when (peer.nativeRpcReady) {
        true -> "Ready"
        false -> "Pending"
        null -> "—"
    }
    val hbLabel = if (peer.heartbeatAgeS > 0L) "${peer.heartbeatAgeS}s ago" else "Live"
    val tpColor = if (peer.bandwidthMbps > 0.0) palette.throughputLine else cs.outline
    val jColor = if (jitterSeries.isNotEmpty()) palette.jitterLine else cs.outline

    Surface(
        shape = RoundedCornerShape(12.dp),
        color = cs.surfaceContainerHigh,
        border = BorderStroke(1.dp, cs.outlineVariant),
        modifier = Modifier
            .fillMaxWidth()
            .testTag("net_detail_panel")
    ) {
        Column(
            modifier = Modifier.padding(12.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp)
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically
            ) {
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = peer.label,
                        style = MaterialTheme.typography.labelLarge,
                        fontWeight = FontWeight.SemiBold,
                        color = cs.onSurface,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                    Text(
                        text = "${peer.address} · ${peer.backendDriver}",
                        style = MaterialTheme.typography.labelSmall,
                        color = cs.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                }
                IconButton(
                    onClick = onClose,
                    modifier = Modifier
                        .minimumInteractiveComponentSize()
                        .testTag("net_detail_close")
                ) {
                    Icon(
                        imageVector = Icons.Outlined.Close,
                        contentDescription = stringResource(R.string.cluster_net_detail_close),
                        tint = cs.onSurfaceVariant,
                        modifier = Modifier.size(18.dp)
                    )
                }
            }

            HorizontalDivider(color = cs.outlineVariant.copy(alpha = 0.5f))

            // Side-by-side 60s Jitter & Throughput expanded area charts
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp)
            ) {
                DetailTrendCard(
                    title = stringResource(R.string.cluster_net_detail_jitter_60s),
                    series = jitterSeries,
                    unit = "ms",
                    color = jColor,
                    minFloorZero = true,
                    contentDesc = "Expanded 60-second jitter chart for ${peer.label}",
                    testTag = "net_detail_jitter_chart",
                    modifier = Modifier.weight(1f)
                )
                DetailTrendCard(
                    title = stringResource(R.string.cluster_net_detail_throughput_60s),
                    series = throughputSeries,
                    unit = "Mbps",
                    color = tpColor,
                    minFloorZero = false,
                    contentDesc = "Expanded 60-second throughput chart for ${peer.label}",
                    testTag = "net_detail_throughput_chart",
                    modifier = Modifier.weight(1f)
                )
            }

            Text(
                text = stringResource(R.string.cluster_net_detail_rtt_stats),
                style = MaterialTheme.typography.labelSmall,
                color = cs.onSurfaceVariant,
                fontWeight = FontWeight.SemiBold
            )
            if (summary != null) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    DetailMetric("MIN", "${"%.1f".format(summary.minMs)}ms", Modifier.weight(1f))
                    DetailMetric("P50", "${"%.1f".format(summary.p50Ms)}ms", Modifier.weight(1f))
                    DetailMetric("P95", "${"%.1f".format(summary.p95Ms)}ms", Modifier.weight(1f))
                    DetailMetric(
                        "JITTER",
                        if (summary.count >= 2) "±${"%.1f".format(summary.jitterMs)}ms" else "—",
                        Modifier.weight(1f)
                    )
                }
            } else {
                Text(
                    text = "Awaiting first live RTT sample…",
                    style = MaterialTheme.typography.bodySmall,
                    color = cs.onSurfaceVariant
                )
            }

            Text(
                text = stringResource(R.string.cluster_net_detail_link_health),
                style = MaterialTheme.typography.labelSmall,
                color = cs.onSurfaceVariant,
                fontWeight = FontWeight.SemiBold
            )
            DetailRow("Throughput (BWPR)", bwStatus)
            DetailRow("Packet Loss", "${"%.2f".format(peer.pktLossPct.coerceAtLeast(0.0))}%")
            DetailRow("Native RPC", rpcLabel)
            DetailRow("Heartbeat", hbLabel)
            if (peer.connectionStatus.isNotBlank()) {
                DetailRow("Status", peer.connectionStatus)
            }
            DetailRow(
                "Shard Hand-off",
                if (peer.allocatedLayers > 0) "${peer.layerRangeLabel} · ${peer.allocatedMb} MB" else "Standby"
            )
        }
    }
}

@Composable
private fun DetailTrendCard(
    title: String,
    series: List<Float>,
    unit: String,
    color: Color,
    minFloorZero: Boolean,
    contentDesc: String,
    testTag: String,
    modifier: Modifier = Modifier
) {
    val cs = MaterialTheme.colorScheme
    val minVal = series.minOrNull()
    val maxVal = series.maxOrNull()
    val delta = computeTrendDeltaPct(series)

    Column(
        modifier = modifier
            .clip(RoundedCornerShape(10.dp))
            .background(cs.surfaceContainerLowest)
            .padding(8.dp)
            .testTag(testTag),
        verticalArrangement = Arrangement.spacedBy(4.dp)
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically
        ) {
            Text(
                text = title,
                style = MaterialTheme.typography.labelSmall,
                color = cs.onSurfaceVariant,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f)
            )
            if (delta != null) {
                Text(
                    text = formatTrendDelta(delta),
                    style = MaterialTheme.typography.labelSmall,
                    fontFamily = FontFamily.Monospace,
                    fontWeight = FontWeight.SemiBold,
                    color = color
                )
            }
        }
        MiniRechartsSparkline(
            samples = series,
            lineColor = color,
            gridColor = cs.outlineVariant.copy(alpha = 0.5f),
            contentDesc = contentDesc,
            isLive = series.isNotEmpty(),
            pulseAlpha = 1f,
            minFloorZero = minFloorZero,
            modifier = Modifier
                .fillMaxWidth()
                .height(36.dp)
        )
        Text(
            text = if (minVal != null && maxVal != null) {
                "${"%.1f".format(minVal)}–${"%.1f".format(maxVal)} $unit (${series.size}pt)"
            } else {
                "Collecting 60s…"
            },
            style = MaterialTheme.typography.labelSmall,
            fontFamily = FontFamily.Monospace,
            color = cs.onSurfaceVariant,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis
        )
    }
}

@Composable
private fun DetailMetric(label: String, value: String, modifier: Modifier = Modifier) {
    val cs = MaterialTheme.colorScheme
    Column(
        modifier = modifier
            .clip(RoundedCornerShape(8.dp))
            .background(cs.surfaceContainerLowest)
            .padding(horizontal = 6.dp, vertical = 6.dp),
        verticalArrangement = Arrangement.spacedBy(2.dp)
    ) {
        Text(
            text = label,
            style = MaterialTheme.typography.labelSmall,
            color = cs.onSurfaceVariant
        )
        Text(
            text = value,
            style = MaterialTheme.typography.labelMedium,
            fontFamily = FontFamily.Monospace,
            fontWeight = FontWeight.SemiBold,
            color = cs.onSurface,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis
        )
    }
}

@Composable
private fun DetailRow(label: String, value: String) {
    val cs = MaterialTheme.colorScheme
    Row(
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically
    ) {
        Text(
            text = label,
            style = MaterialTheme.typography.bodySmall,
            color = cs.onSurfaceVariant
        )
        Text(
            text = value,
            style = MaterialTheme.typography.bodySmall,
            fontFamily = FontFamily.Monospace,
            fontWeight = FontWeight.Medium,
            color = cs.onSurface,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis
        )
    }
}

@Composable
private fun CompactBadge(text: String, fg: Color, bg: Color) {
    Box(
        modifier = Modifier
            .clip(RoundedCornerShape(6.dp))
            .background(bg)
            .padding(horizontal = 6.dp, vertical = 2.dp),
        contentAlignment = Alignment.Center
    ) {
        Text(
            text = text,
            style = MaterialTheme.typography.labelSmall,
            color = fg,
            maxLines = 1
        )
    }
}

@Composable
private fun NetEmptyState() {
    val cs = MaterialTheme.colorScheme
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .background(cs.surfaceContainerLowest)
            .padding(vertical = 20.dp, horizontal = 16.dp)
            .testTag("net_empty_state"),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(6.dp)
    ) {
        Icon(
            imageVector = Icons.Outlined.WifiFind,
            contentDescription = stringResource(R.string.cluster_net_empty_title),
            tint = cs.onSurfaceVariant.copy(alpha = 0.7f),
            modifier = Modifier.size(28.dp)
        )
        Text(
            text = stringResource(R.string.cluster_net_empty_title),
            style = MaterialTheme.typography.labelLarge,
            fontWeight = FontWeight.SemiBold,
            color = cs.onSurface
        )
        Text(
            text = stringResource(R.string.cluster_net_empty_tip),
            style = MaterialTheme.typography.bodySmall,
            color = cs.onSurfaceVariant
        )
    }
}
