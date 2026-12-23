package com.example.ui.silica

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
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
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material.icons.outlined.GridView
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.minimumInteractiveComponentSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.example.R
import com.example.ui.theme.SilicaAmber
import com.example.ui.theme.SilicaCrimson
import com.example.ui.theme.SilicaCyan
import com.example.ui.theme.SilicaEmerald
import kotlin.math.roundToInt

internal enum class HeatmapFilterMode {
    ACTIVE,
    ALL
}

/**
 * Normalizes a temperature (°C) onto a 0..1 heat intensity scale.
 * Android/mobile nodes use a tighter ceiling (30°C–52°C) than desktop/master hubs (35°C–90°C).
 */
internal fun normalizeTempIntensity(tempC: Float, isMobileNode: Boolean): Float {
    val floor = if (isMobileNode) 30f else 35f
    val ceil = if (isMobileNode) 52f else 90f
    return ((tempC - floor) / (ceil - floor)).coerceIn(0f, 1f)
}

/** Smooth 4-stop thermal color ramp aligned with Silica's emerald/cyan/amber/crimson tokens. */
internal fun heatmapRampColor(intensity: Float): Color {
    val clamped = intensity.coerceIn(0f, 1f)
    return when {
        clamped < 0.35f -> lerp(SilicaEmerald, SilicaCyan, clamped / 0.35f)
        clamped < 0.70f -> lerp(SilicaCyan, SilicaAmber, (clamped - 0.35f) / 0.35f)
        else -> lerp(SilicaAmber, SilicaCrimson, (clamped - 0.70f) / 0.30f)
    }
}

internal fun resolveThermalBadge(tempC: Float?, thermalStatus: String, isMobileNode: Boolean): String {
    val status = thermalStatus.trim().uppercase()
    return when {
        status.contains("CRITICAL") || status.contains("SHED") || status.contains("EMERGENCY") -> "SHED"
        status.contains("HOT") || status.contains("SEVERE") || status.contains("THROTTLE") -> "HOT"
        status.contains("MODERATE") || status.contains("WARN") || status.contains("WARM") -> "WARM"
        tempC != null && tempC > 0f -> {
            val intensity = normalizeTempIntensity(tempC, isMobileNode)
            when {
                intensity >= 0.85f -> "HOT"
                intensity >= 0.55f -> "WARM"
                else -> "COOL"
            }
        }
        else -> "—"
    }
}

internal fun filterHeatmapNodes(peers: List<ClusterPeerUi>, mode: HeatmapFilterMode): List<ClusterPeerUi> {
    val filtered = when (mode) {
        HeatmapFilterMode.ACTIVE -> peers.filter { it.isOnline }
        HeatmapFilterMode.ALL -> peers
    }
    return filtered.sortedWith(
        compareByDescending<ClusterPeerUi> { it.isOnline }
            .thenByDescending { it.isMaster }
            .thenByDescending { it.allocatedLayers }
            .thenBy { it.label }
    )
}

/**
 * Real-time 2D hardware load heatmap matrix for cluster nodes (CPU, GPU, RAM, TEMP).
 * Strictly driven by live [ClusterPeerUi] telemetry — missing metrics render as "—".
 */
@Composable
fun SilicaHardwareLoadHeatmap(
    peers: List<ClusterPeerUi>,
    engineRunning: Boolean,
    modifier: Modifier = Modifier
) {
    val cs = MaterialTheme.colorScheme
    var filterMode by remember { mutableStateOf(HeatmapFilterMode.ACTIVE) }
    var selectedNodeId by remember { mutableStateOf<String?>(null) }

    val displayedNodes = remember(peers, filterMode) {
        filterHeatmapNodes(peers, filterMode)
    }
    val activeCount = remember(peers) { peers.count { it.isOnline } }
    val selectedPeer = remember(displayedNodes, selectedNodeId) {
        displayedNodes.firstOrNull { it.id == selectedNodeId }
    }
    val peakTempNode = remember(displayedNodes) {
        displayedNodes.filter { it.tempC != null && it.tempC > 0f }.maxByOrNull { it.tempC ?: 0f }
    }

    val pulseTransition = rememberInfiniteTransition(label = "heatmap_live_pulse")
    val pulseAlpha by pulseTransition.animateFloat(
        initialValue = 0.45f,
        targetValue = 1.0f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = 1100, easing = LinearEasing),
            repeatMode = RepeatMode.Reverse
        ),
        label = "pulse_alpha"
    )

    Surface(
        shape = MaterialTheme.shapes.large,
        color = cs.surfaceContainer,
        border = BorderStroke(1.dp, cs.outlineVariant),
        tonalElevation = 1.dp,
        modifier = modifier
            .fillMaxWidth()
            .testTag("hardware_load_heatmap_card")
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
                Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp)
                    ) {
                        Box(
                            modifier = Modifier
                                .size(8.dp)
                                .alpha(if (activeCount > 0 && engineRunning) pulseAlpha else 1f)
                                .background(
                                    color = if (activeCount > 0) cs.primary else cs.outline,
                                    shape = CircleShape
                                )
                        )
                        Text(
                            text = stringResource(R.string.cluster_heatmap_title),
                            style = MaterialTheme.typography.titleMedium,
                            fontWeight = FontWeight.Bold,
                            color = cs.onSurface,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis
                        )
                    }
                    val subtitle = buildString {
                        append(stringResource(R.string.cluster_heatmap_subtitle))
                        if (peakTempNode?.tempC != null) {
                            append(" · Peak ${peakTempNode.tempC.roundToInt()}°C")
                        }
                    }
                    Text(
                        text = subtitle,
                        style = MaterialTheme.typography.bodySmall,
                        color = cs.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                }

                Spacer(Modifier.width(8.dp))

                // Compact Active / All toggle
                Row(
                    modifier = Modifier
                        .clip(RoundedCornerShape(10.dp))
                        .background(cs.surfaceContainerLowest)
                        .padding(2.dp),
                    horizontalArrangement = Arrangement.spacedBy(2.dp),
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    HeatmapModeTogglePill(
                        label = stringResource(R.string.cluster_heatmap_filter_active),
                        selected = filterMode == HeatmapFilterMode.ACTIVE,
                        onClick = { filterMode = HeatmapFilterMode.ACTIVE },
                        testTag = "heatmap_filter_active"
                    )
                    HeatmapModeTogglePill(
                        label = stringResource(R.string.cluster_heatmap_filter_all),
                        selected = filterMode == HeatmapFilterMode.ALL,
                        onClick = { filterMode = HeatmapFilterMode.ALL },
                        testTag = "heatmap_filter_all"
                    )
                }
            }

            if (displayedNodes.isEmpty()) {
                HeatmapEmptyState()
            } else {
                // Column Headers
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 4.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp)
                ) {
                    Text(
                        text = stringResource(R.string.cluster_heatmap_col_node),
                        style = MaterialTheme.typography.labelSmall,
                        fontWeight = FontWeight.SemiBold,
                        color = cs.onSurfaceVariant,
                        modifier = Modifier.weight(1.45f)
                    )
                    MetricColumnHeader(
                        text = stringResource(R.string.cluster_heatmap_col_cpu),
                        modifier = Modifier.weight(1f)
                    )
                    MetricColumnHeader(
                        text = stringResource(R.string.cluster_heatmap_col_gpu),
                        modifier = Modifier.weight(1f)
                    )
                    MetricColumnHeader(
                        text = stringResource(R.string.cluster_heatmap_col_ram),
                        modifier = Modifier.weight(1f)
                    )
                    MetricColumnHeader(
                        text = stringResource(R.string.cluster_heatmap_col_temp),
                        modifier = Modifier.weight(1f)
                    )
                }

                // Matrix Rows
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    displayedNodes.forEach { peer ->
                        HeatmapNodeRow(
                            peer = peer,
                            isSelected = selectedPeer?.id == peer.id,
                            onClick = {
                                selectedNodeId = if (selectedNodeId == peer.id) null else peer.id
                            }
                        )
                    }
                }

                // Gradient Legend + Tap hint
                HeatmapLegendRow(
                    modifier = Modifier
                        .fillMaxWidth()
                        .testTag("heatmap_legend_bar")
                )

                // Expandable Live Detail Drawer
                AnimatedVisibility(
                    visible = selectedPeer != null,
                    enter = expandVertically(spring(stiffness = Spring.StiffnessMediumLow)) + fadeIn(),
                    exit = shrinkVertically(spring(stiffness = Spring.StiffnessMedium)) + fadeOut()
                ) {
                    selectedPeer?.let { peer ->
                        HeatmapDetailDrawer(
                            peer = peer,
                            onClose = { selectedNodeId = null }
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun HeatmapModeTogglePill(
    label: String,
    selected: Boolean,
    onClick: () -> Unit,
    testTag: String
) {
    val cs = MaterialTheme.colorScheme
    val bg by animateColorAsState(
        targetValue = if (selected) cs.primaryContainer else Color.Transparent,
        animationSpec = spring(stiffness = Spring.StiffnessMediumLow),
        label = "pill_bg"
    )
    val fg by animateColorAsState(
        targetValue = if (selected) cs.onPrimaryContainer else cs.onSurfaceVariant,
        animationSpec = spring(stiffness = Spring.StiffnessMediumLow),
        label = "pill_fg"
    )
    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier
            .minimumInteractiveComponentSize()
            .clip(RoundedCornerShape(8.dp))
            .background(bg)
            .clickable(onClick = onClick)
            .padding(horizontal = 10.dp, vertical = 6.dp)
            .testTag(testTag)
    ) {
        Text(
            text = label,
            style = MaterialTheme.typography.labelSmall,
            fontWeight = if (selected) FontWeight.Bold else FontWeight.Medium,
            color = fg
        )
    }
}

@Composable
private fun MetricColumnHeader(text: String, modifier: Modifier = Modifier) {
    Text(
        text = text,
        style = MaterialTheme.typography.labelSmall,
        fontWeight = FontWeight.SemiBold,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        textAlign = TextAlign.Center,
        modifier = modifier
    )
}

@Composable
private fun HeatmapNodeRow(
    peer: ClusterPeerUi,
    isSelected: Boolean,
    onClick: () -> Unit
) {
    val cs = MaterialTheme.colorScheme
    val isMobile = !peer.isMaster && (
        peer.isLocalDevice ||
            peer.address.contains("android", ignoreCase = true) ||
            peer.roleLabel.contains("LOCAL", ignoreCase = true)
        )
    val rowBg by animateColorAsState(
        targetValue = if (isSelected) cs.surfaceContainerHigh else cs.surfaceContainerLowest,
        animationSpec = spring(stiffness = Spring.StiffnessMediumLow),
        label = "row_bg"
    )
    val borderColor = if (isSelected) cs.primary.copy(alpha = 0.75f) else cs.outlineVariant.copy(alpha = 0.55f)

    val shortRole = when {
        peer.isMaster -> "HUB"
        peer.isLocalDevice -> "LOC"
        else -> "WRK"
    }

    Surface(
        shape = RoundedCornerShape(12.dp),
        color = rowBg,
        border = BorderStroke(if (isSelected) 1.5.dp else 1.dp, borderColor),
        modifier = Modifier
            .fillMaxWidth()
            .minimumInteractiveComponentSize()
            .clip(RoundedCornerShape(12.dp))
            .clickable(onClick = onClick)
            .testTag("heatmap_row_${peer.id}")
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 8.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp)
        ) {
            // Node label & compact role tag
            Column(
                modifier = Modifier.weight(1.45f),
                verticalArrangement = Arrangement.spacedBy(2.dp)
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(5.dp)
                ) {
                    Box(
                        modifier = Modifier
                            .size(6.dp)
                            .background(
                                color = if (peer.isOnline) cs.primary else cs.outline,
                                shape = CircleShape
                            )
                    )
                    Text(
                        text = peer.label.substringBefore(" (This Phone)"),
                        style = MaterialTheme.typography.labelMedium,
                        fontWeight = FontWeight.SemiBold,
                        color = if (peer.isOnline) cs.onSurface else cs.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                }
                Row(
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text(
                        text = shortRole,
                        style = MaterialTheme.typography.labelSmall,
                        fontFamily = FontFamily.Monospace,
                        color = if (peer.isMaster) cs.primary else cs.secondary
                    )
                    if (peer.allocatedLayers > 0) {
                        Text(
                            text = "· ${peer.allocatedLayers}L",
                            style = MaterialTheme.typography.labelSmall,
                            fontFamily = FontFamily.Monospace,
                            color = cs.onSurfaceVariant
                        )
                    }
                }
            }

            HeatmapCell(
                label = peer.cpuUsagePct?.let { "${it.roundToInt()}%" } ?: "—",
                intensity = peer.cpuUsagePct?.div(100f),
                modifier = Modifier.weight(1f)
            )
            HeatmapCell(
                label = peer.gpuUsagePct?.let { "${it.roundToInt()}%" } ?: "—",
                intensity = peer.gpuUsagePct?.div(100f),
                modifier = Modifier.weight(1f)
            )
            HeatmapCell(
                label = peer.ramUsagePct?.let { "${it.roundToInt()}%" } ?: "—",
                intensity = peer.ramUsagePct?.div(100f),
                modifier = Modifier.weight(1f)
            )
            HeatmapCell(
                label = peer.tempC?.let { "${it.roundToInt()}°" } ?: "—",
                intensity = peer.tempC?.let { normalizeTempIntensity(it, isMobile) },
                modifier = Modifier.weight(1f)
            )
        }
    }
}

@Composable
private fun HeatmapCell(
    label: String,
    intensity: Float?,
    modifier: Modifier = Modifier
) {
    val cs = MaterialTheme.colorScheme
    val hasValue = intensity != null
    val baseRamp = if (hasValue) heatmapRampColor(intensity) else cs.surfaceContainerHigh
    val fillAlpha = if (hasValue) 0.22f + (intensity.coerceIn(0f, 1f) * 0.56f) else 0.7f
    val animatedFill by animateColorAsState(
        targetValue = if (hasValue) baseRamp.copy(alpha = fillAlpha) else cs.surfaceContainerHigh,
        animationSpec = spring(stiffness = Spring.StiffnessMediumLow),
        label = "cell_fill"
    )
    val animatedBorder by animateColorAsState(
        targetValue = if (hasValue) baseRamp.copy(alpha = 0.55f) else cs.outlineVariant.copy(alpha = 0.4f),
        animationSpec = spring(stiffness = Spring.StiffnessMediumLow),
        label = "cell_border"
    )

    Box(
        contentAlignment = Alignment.Center,
        modifier = modifier
            .height(34.dp)
            .clip(RoundedCornerShape(8.dp))
            .background(animatedFill)
            .padding(horizontal = 2.dp)
    ) {
        Surface(
            shape = RoundedCornerShape(8.dp),
            color = Color.Transparent,
            border = BorderStroke(1.dp, animatedBorder),
            modifier = Modifier.matchParentSize()
        ) {}
        Text(
            text = label,
            style = MaterialTheme.typography.labelSmall,
            fontFamily = FontFamily.Monospace,
            fontWeight = if (hasValue) FontWeight.Bold else FontWeight.Normal,
            color = if (hasValue) cs.onSurface else cs.onSurfaceVariant.copy(alpha = 0.7f),
            maxLines = 1
        )
    }
}

@Composable
private fun HeatmapLegendRow(modifier: Modifier = Modifier) {
    val cs = MaterialTheme.colorScheme
    Column(modifier = modifier, verticalArrangement = Arrangement.spacedBy(5.dp)) {
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(6.dp)
                .clip(RoundedCornerShape(3.dp))
                .background(
                    Brush.horizontalGradient(
                        listOf(
                            SilicaEmerald.copy(alpha = 0.75f),
                            SilicaCyan.copy(alpha = 0.80f),
                            SilicaAmber.copy(alpha = 0.88f),
                            SilicaCrimson.copy(alpha = 0.92f)
                        )
                    )
                )
        )
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically
        ) {
            Text(
                text = stringResource(R.string.cluster_heatmap_legend_cool),
                style = MaterialTheme.typography.labelSmall,
                color = cs.onSurfaceVariant
            )
            Text(
                text = stringResource(R.string.cluster_heatmap_tap_hint),
                style = MaterialTheme.typography.labelSmall,
                color = cs.onSurfaceVariant.copy(alpha = 0.8f),
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )
            Text(
                text = stringResource(R.string.cluster_heatmap_legend_crit),
                style = MaterialTheme.typography.labelSmall,
                color = cs.onSurfaceVariant
            )
        }
    }
}

@Composable
private fun HeatmapDetailDrawer(
    peer: ClusterPeerUi,
    onClose: () -> Unit
) {
    val cs = MaterialTheme.colorScheme
    val isMobile = !peer.isMaster && (
        peer.isLocalDevice ||
            peer.address.contains("android", ignoreCase = true) ||
            peer.roleLabel.contains("LOCAL", ignoreCase = true)
        )
    val thermalBadge = resolveThermalBadge(peer.tempC, peer.thermalStatus, isMobile)
    val badgeColor = when (thermalBadge) {
        "SHED", "HOT" -> SilicaCrimson
        "WARM" -> SilicaAmber
        "COOL" -> SilicaEmerald
        else -> cs.outline
    }

    Surface(
        shape = RoundedCornerShape(14.dp),
        color = cs.surfaceContainerLowest,
        border = BorderStroke(1.dp, cs.outlineVariant),
        modifier = Modifier
            .fillMaxWidth()
            .testTag("heatmap_detail_panel")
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
                        style = MaterialTheme.typography.titleSmall,
                        fontWeight = FontWeight.Bold,
                        color = cs.onSurface,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                    Text(
                        text = "${peer.backendDriver} · ${peer.address}",
                        style = MaterialTheme.typography.labelSmall,
                        color = cs.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                }
                Surface(
                    shape = RoundedCornerShape(8.dp),
                    color = badgeColor.copy(alpha = 0.16f),
                    border = BorderStroke(1.dp, badgeColor.copy(alpha = 0.5f))
                ) {
                    Text(
                        text = if (peer.tempC != null) "$thermalBadge ${peer.tempC.roundToInt()}°C" else thermalBadge,
                        style = MaterialTheme.typography.labelSmall,
                        fontFamily = FontFamily.Monospace,
                        fontWeight = FontWeight.Bold,
                        color = badgeColor,
                        modifier = Modifier.padding(horizontal = 8.dp, vertical = 4.dp)
                    )
                }
                IconButton(onClick = onClose, modifier = Modifier.testTag("heatmap_detail_close")) {
                    Icon(
                        imageVector = Icons.Outlined.Close,
                        contentDescription = stringResource(R.string.cluster_heatmap_close_detail),
                        tint = cs.onSurfaceVariant,
                        modifier = Modifier.size(18.dp)
                    )
                }
            }

            HorizontalDivider(color = cs.outlineVariant.copy(alpha = 0.5f))

            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                HeatmapMetricBar(label = "CPU", pct = peer.cpuUsagePct)
                HeatmapMetricBar(label = "GPU", pct = peer.gpuUsagePct)
                HeatmapMetricBar(label = "RAM", pct = peer.ramUsagePct)
                if (peer.shardLoadPct != null) {
                    HeatmapMetricBar(label = "SHARD CAP", pct = peer.shardLoadPct)
                }
            }

            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(12.dp)
            ) {
                Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text(
                        text = stringResource(R.string.cluster_heatmap_detail_shards),
                        style = MaterialTheme.typography.labelSmall,
                        color = cs.onSurfaceVariant
                    )
                    Text(
                        text = if (peer.allocatedLayers > 0) {
                            "${peer.layerRangeLabel} · ${peer.allocatedMb} MB"
                        } else {
                            "Standby"
                        },
                        style = MaterialTheme.typography.bodySmall,
                        fontFamily = FontFamily.Monospace,
                        color = cs.onSurface
                    )
                }
                Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text(
                        text = stringResource(R.string.cluster_heatmap_detail_link),
                        style = MaterialTheme.typography.labelSmall,
                        color = cs.onSurfaceVariant
                    )
                    val linkSummary = buildList {
                        if (peer.latencyMs > 0L) add("${peer.latencyMs}ms")
                        if (peer.bandwidthMbps > 0.0) add("${peer.bandwidthMbps.roundToInt()} Mbps")
                        if (peer.pktLossPct > 0.0) add("${"%.1f".format(peer.pktLossPct)}% loss")
                    }.joinToString(" · ").ifBlank { if (peer.isLocalDevice) "Local bus" else "—" }
                    Text(
                        text = linkSummary,
                        style = MaterialTheme.typography.bodySmall,
                        fontFamily = FontFamily.Monospace,
                        color = cs.onSurface
                    )
                }
            }
        }
    }
}

@Composable
private fun HeatmapMetricBar(label: String, pct: Float?) {
    val cs = MaterialTheme.colorScheme
    val barColor = pct?.let { heatmapRampColor(it / 100f) } ?: cs.outlineVariant
    Column(verticalArrangement = Arrangement.spacedBy(3.dp)) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween
        ) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelSmall,
                color = cs.onSurfaceVariant
            )
            Text(
                text = pct?.let { "${it.roundToInt()}%" } ?: "—",
                style = MaterialTheme.typography.labelSmall,
                fontFamily = FontFamily.Monospace,
                fontWeight = FontWeight.SemiBold,
                color = if (pct != null) cs.onSurface else cs.onSurfaceVariant
            )
        }
        LinearProgressIndicator(
            progress = { (pct?.div(100f) ?: 0f).coerceIn(0f, 1f) },
            color = barColor,
            trackColor = cs.surfaceContainerHigh,
            modifier = Modifier
                .fillMaxWidth()
                .height(6.dp)
                .clip(RoundedCornerShape(3.dp))
        )
    }
}

@Composable
private fun HeatmapEmptyState() {
    val cs = MaterialTheme.colorScheme
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .padding(vertical = 18.dp, horizontal = 8.dp)
            .testTag("heatmap_empty_state"),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(6.dp)
    ) {
        Icon(
            imageVector = Icons.Outlined.GridView,
            contentDescription = null,
            tint = cs.onSurfaceVariant,
            modifier = Modifier.size(28.dp)
        )
        Text(
            text = stringResource(R.string.cluster_heatmap_empty_title),
            style = MaterialTheme.typography.titleSmall,
            color = cs.onSurface
        )
        Text(
            text = stringResource(R.string.cluster_heatmap_empty_tip),
            style = MaterialTheme.typography.bodySmall,
            color = cs.onSurfaceVariant,
            textAlign = TextAlign.Center
        )
    }
}
