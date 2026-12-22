package com.example.ui.silica.newui

import androidx.compose.animation.animateContentSize
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Hub
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.outlined.AddLink
import androidx.compose.material.icons.outlined.QrCode2
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.example.ui.silica.ClusterPeerUi
import com.example.ui.silica.SilicaHardwareLoadHeatmap
import com.example.ui.silica.SilicaNetworkTelemetryMonitor

/**
 * Cluster topology for the new shell: merged node list, active model,
 * and shard allocation. Read-only by design — tensor-cache management and
 * diagnostics stay in the legacy UI. Stateless for smoke tests.
 */
@Composable
fun SilicaNodesScreen(
    activeModelName: String,
    engineRunning: Boolean,
    fitVerdict: String,
    totalSafePoolMb: Long,
    estimatedClusterTokPerSec: Float,
    nodes: List<ClusterPeerUi>,
    isRefreshing: Boolean,
    onRefresh: () -> Unit,
    onAddPeer: () -> Unit,
    onOpenQrShare: () -> Unit,
    onAutoDetect: () -> Unit,
    modifier: Modifier = Modifier
) {
    val cs = MaterialTheme.colorScheme
    Column(
        modifier = modifier
            .fillMaxSize()
            .padding(horizontal = 16.dp, vertical = 14.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp)
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically
        ) {
            Text(
                text = "Cluster nodes",
                style = MaterialTheme.typography.titleLarge,
                fontWeight = FontWeight.Bold,
                color = cs.onSurface
            )
            Row(horizontalArrangement = Arrangement.spacedBy(2.dp)) {
                if (isRefreshing) {
                    CircularProgressIndicator(modifier = Modifier.size(22.dp), strokeWidth = 2.dp)
                }
                IconButton(onClick = onAddPeer, modifier = Modifier.testTag("nodes_add_peer")) {
                    Icon(Icons.Outlined.AddLink, contentDescription = "Add peer", tint = cs.onSurfaceVariant)
                }
                IconButton(onClick = onOpenQrShare, modifier = Modifier.testTag("nodes_qr_share")) {
                    Icon(Icons.Outlined.QrCode2, contentDescription = "Show pairing QR", tint = cs.onSurfaceVariant)
                }
                IconButton(onClick = onRefresh, modifier = Modifier.testTag("nodes_refresh")) {
                    Icon(Icons.Filled.Refresh, contentDescription = "Refresh", tint = cs.onSurfaceVariant)
                }
            }
        }

        ClusterHeaderCard(
            activeModelName = activeModelName,
            engineRunning = engineRunning,
            fitVerdict = fitVerdict,
            totalSafePoolMb = totalSafePoolMb,
            estimatedClusterTokPerSec = estimatedClusterTokPerSec
        )

        if (nodes.isEmpty()) {
            EmptyNodes(onAutoDetect = onAutoDetect)
        } else {
            LazyColumn(
                modifier = Modifier
                    .fillMaxWidth()
                    .testTag("nodes_list"),
                verticalArrangement = Arrangement.spacedBy(10.dp)
            ) {
                val totalPoolLayers = nodes.sumOf { it.allocatedLayers.coerceAtLeast(0) }.coerceAtLeast(28)
                items(nodes, key = { it.id }) { peer ->
                    NodeCard(peer = peer, totalPoolLayers = totalPoolLayers)
                }
                item(key = "hardware_load_heatmap") {
                    SilicaHardwareLoadHeatmap(
                        peers = nodes,
                        engineRunning = engineRunning
                    )
                }
                item(key = "network_telemetry_monitor") {
                    SilicaNetworkTelemetryMonitor(
                        peers = nodes,
                        engineRunning = engineRunning
                    )
                }
                item { Spacer(Modifier.height(6.dp)) }
            }
        }
    }
}

@Composable
private fun ClusterHeaderCard(
    activeModelName: String,
    engineRunning: Boolean,
    fitVerdict: String,
    totalSafePoolMb: Long,
    estimatedClusterTokPerSec: Float,
) {
    val cs = MaterialTheme.colorScheme
    Surface(
        shape = RoundedCornerShape(16.dp),
        color = cs.surface,
        tonalElevation = 1.dp,
        modifier = Modifier
            .fillMaxWidth()
            .testTag("nodes_header")
    ) {
        Column(
            modifier = Modifier.padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(6.dp)
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp)
            ) {
                Icon(
                    imageVector = Icons.Filled.Hub,
                    contentDescription = null,
                    tint = cs.primary,
                    modifier = Modifier.size(20.dp)
                )
                Text(
                    text = activeModelName,
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.Bold,
                    color = cs.onSurface,
                    modifier = Modifier
                        .weight(1f)
                        .testTag("nodes_header_model")
                )
                MiniChip(
                    label = if (engineRunning) "Engine online" else "Engine offline",
                    highlighted = engineRunning
                )
            }
            Text(
                text = "Fit: $fitVerdict · Pool: ${"%.1f".format(totalSafePoolMb / 1024f)} GB · " +
                    "${"%.1f".format(estimatedClusterTokPerSec)} tok/s est.",
                style = MaterialTheme.typography.bodySmall,
                color = cs.onSurfaceVariant
            )
        }
    }
}

@Composable
private fun NodeCard(peer: ClusterPeerUi, totalPoolLayers: Int = 28) {
    val cs = MaterialTheme.colorScheme
    val shareTarget = if (peer.isOnline && peer.allocatedLayers > 0) {
        (peer.allocatedLayers.toFloat() / totalPoolLayers.coerceAtLeast(1).toFloat()).coerceIn(0.06f, 1f)
    } else {
        0f
    }
    val animatedShare by animateFloatAsState(
        targetValue = shareTarget,
        animationSpec = spring(dampingRatio = Spring.DampingRatioLowBouncy, stiffness = Spring.StiffnessMediumLow),
        label = "node_card_share_${peer.id}"
    )

    Surface(
        shape = RoundedCornerShape(14.dp),
        color = cs.surface,
        tonalElevation = 1.dp,
        modifier = Modifier
            .fillMaxWidth()
            .animateContentSize(
                animationSpec = spring(dampingRatio = Spring.DampingRatioNoBouncy, stiffness = Spring.StiffnessMediumLow)
            )
            .testTag("nodes_node_card")
    ) {
        Column(
            modifier = Modifier.padding(14.dp),
            verticalArrangement = Arrangement.spacedBy(5.dp)
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp)
            ) {
                OnlineDot(isOnline = peer.isOnline)
                Text(
                    text = peer.label,
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.SemiBold,
                    color = cs.onSurface,
                    modifier = Modifier.weight(1f)
                )
                MiniChip(label = peer.roleLabel)
            }
            Text(
                text = peer.address,
                style = MaterialTheme.typography.bodySmall,
                color = cs.onSurfaceVariant
            )
            if (peer.allocatedLayers > 0) {
                Text(
                    text = "${peer.layerRangeLabel} · ${peer.allocatedMb} MB · " +
                        "${"%.1f".format(peer.estimatedTokPerSec)} tok/s",
                    style = MaterialTheme.typography.bodySmall,
                    color = cs.onSurfaceVariant
                )
                LinearProgressIndicator(
                    progress = { animatedShare },
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(4.dp)
                        .clip(RoundedCornerShape(2.dp)),
                    color = if (peer.isMaster) cs.primary else cs.secondary,
                    trackColor = cs.surfaceContainerHighest
                )
            } else {
                Text(
                    text = "Standby — no shards allocated",
                    style = MaterialTheme.typography.bodySmall,
                    color = cs.onSurfaceVariant
                )
            }
            if (peer.backendDriver.isNotBlank() || peer.latencyMs > 0) {
                val link = buildList {
                    if (peer.backendDriver.isNotBlank()) add(peer.backendDriver)
                    if (peer.latencyMs > 0) add("${peer.latencyMs} ms")
                }.joinToString(" · ")
                Text(
                    text = link,
                    style = MaterialTheme.typography.labelSmall,
                    color = cs.onSurfaceVariant
                )
            }
        }
    }
}

@Composable
private fun EmptyNodes(onAutoDetect: () -> Unit) {
    val cs = MaterialTheme.colorScheme
    Surface(
        shape = RoundedCornerShape(16.dp),
        color = cs.surface,
        tonalElevation = 1.dp,
        modifier = Modifier
            .fillMaxWidth()
            .testTag("nodes_empty")
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(24.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(10.dp)
        ) {
            Icon(
                imageVector = Icons.Filled.Hub,
                contentDescription = null,
                tint = cs.onSurfaceVariant,
                modifier = Modifier.size(34.dp)
            )
            Text(
                text = "No nodes yet",
                style = MaterialTheme.typography.titleMedium,
                color = cs.onSurface
            )
            Text(
                text = "Auto-detect a desktop master on your LAN, or pair via QR, to build the cluster.",
                style = MaterialTheme.typography.bodySmall,
                color = cs.onSurfaceVariant,
                modifier = Modifier.padding(horizontal = 8.dp)
            )
            OutlinedButton(
                onClick = onAutoDetect,
                modifier = Modifier.testTag("nodes_empty_cta")
            ) { Text("Auto-detect master") }
        }
    }
}

@Composable
private fun OnlineDot(isOnline: Boolean) {
    val cs = MaterialTheme.colorScheme
    Box(
        modifier = Modifier
            .size(9.dp)
            .background(if (isOnline) cs.primary else cs.outline, CircleShape)
    )
}

@Composable
private fun MiniChip(label: String, highlighted: Boolean = false) {
    val cs = MaterialTheme.colorScheme
    Surface(
        shape = RoundedCornerShape(20.dp),
        color = if (highlighted) cs.primaryContainer else cs.surfaceContainer
    ) {
        Text(
            text = label,
            style = MaterialTheme.typography.labelSmall,
            color = if (highlighted) cs.onPrimaryContainer else cs.onSurfaceVariant,
            modifier = Modifier.padding(horizontal = 10.dp, vertical = 4.dp)
        )
    }
}