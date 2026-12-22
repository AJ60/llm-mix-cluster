package com.example.ui.silica

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.animateIntAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Add
import androidx.compose.material.icons.outlined.Computer
import androidx.compose.material.icons.outlined.DeleteOutline
import androidx.compose.material.icons.outlined.Hub
import androidx.compose.material.icons.outlined.QrCode2
import androidx.compose.material.icons.outlined.Radar
import androidx.compose.material.icons.outlined.Refresh
import androidx.compose.material.icons.outlined.Smartphone
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.minimumInteractiveComponentSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.example.R
import com.example.service.CacheAgeBucket
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.min
import kotlin.math.sin

@Composable
fun SilicaClusterScreen(
    uiState: SilicaUiState,
    onAutoDetect: () -> Unit,
    onOpenQrScan: () -> Unit,
    onOpenQrShare: () -> Unit,
    onOpenAddPeer: () -> Unit,
    onRefreshCluster: () -> Unit,
    onRemoveManualPeer: (String) -> Unit,
    onToggleTensorCache: (Boolean) -> Unit,
    onSetTensorCacheCapMb: (Int) -> Unit,
    onToggleTensorCacheAutoEvict: (Boolean) -> Unit,
    onToggleTensorCacheLowFlashAutoEvict: (Boolean) -> Unit,
    onSetTensorCacheLowFlashThresholdMb: (Int) -> Unit,
    onToggleTensorCacheMaxAgeAutoEvict: (Boolean) -> Unit,
    onSetTensorCacheMaxAgeHours: (Int) -> Unit,
    onTogglePinCachedModel: (String) -> Unit,
    onRunTensorCachePolicyNow: () -> Unit,
    onRefreshTensorCache: () -> Unit,
    onVerifyTensorCache: () -> Unit,
    onPurgeCorruptCache: () -> Unit,
    onEvictCachedModel: (String) -> Unit,
    onEvictCacheAgeBucket: (CacheAgeBucket) -> Unit,
    onTrimOldestCachedModel: () -> Unit,
    onClearUnpinnedCache: () -> Unit,
    onClearTensorCache: () -> Unit
) {
    val cs = MaterialTheme.colorScheme
    val tel = uiState.telemetry

    LazyColumn(
        modifier = Modifier
            .fillMaxSize()
            .testTag("cluster_screen_list"),
        contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 14.dp, bottom = 96.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp)
    ) {
        // 1. Star Cluster Topology Visualizer Card
        item {
            Surface(
                shape = MaterialTheme.shapes.large,
                color = cs.surfaceContainer,
                border = BorderStroke(1.dp, cs.outlineVariant),
                modifier = Modifier.fillMaxWidth()
            ) {
                Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        Column {
                            Text(
                                text = stringResource(R.string.cluster_topology_title),
                                style = MaterialTheme.typography.titleMedium,
                                color = cs.onSurface
                            )
                            Text(
                                text = if (uiState.masterHealth.reachable) {
                                    "Live 1-Hop Star Mesh • ${uiState.activeNodeCount} Active"
                                } else {
                                    "Local Node Ready • Scan LAN or QR to join Master"
                                },
                                style = MaterialTheme.typography.bodySmall,
                                color = if (uiState.masterHealth.reachable) cs.primary else cs.onSurfaceVariant
                            )
                        }
                        IconButton(
                            onClick = onRefreshCluster,
                            modifier = Modifier
                                .minimumInteractiveComponentSize()
                                .testTag("cluster_refresh_button")
                        ) {
                            if (uiState.isProbingMaster) {
                                CircularProgressIndicator(
                                    modifier = Modifier.size(18.dp),
                                    strokeWidth = 2.dp,
                                    color = cs.secondary
                                )
                            } else {
                                Icon(
                                    imageVector = Icons.Outlined.Refresh,
                                    contentDescription = stringResource(R.string.cluster_refresh),
                                    tint = cs.secondary
                                )
                            }
                        }
                    }

                    // Dynamic Canvas Topology Graph
                    StarTopologyCanvas(
                        peers = uiState.peers,
                        masterReachable = uiState.masterHealth.reachable,
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(172.dp)
                            .clip(MaterialTheme.shapes.medium)
                            .background(cs.surfaceContainerLowest)
                    )

                    // Pooled Cluster KPI Strip
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp)
                    ) {
                        ClusterMetricPill(
                            label = "NODES",
                            value = "${uiState.activeNodeCount}/${uiState.peers.size}",
                            accent = cs.primary,
                            modifier = Modifier.weight(1f)
                        )
                        ClusterMetricPill(
                            label = "SAFE POOL",
                            value = "${"%.1f".format(uiState.totalPoolRamGb)} GB",
                            accent = cs.secondary,
                            modifier = Modifier.weight(1f)
                        )
                        ClusterMetricPill(
                            label = "EST. SPEED",
                            value = if (uiState.aggregateTokPerSec > 0f) {
                                "${"%.1f".format(uiState.aggregateTokPerSec)} tok/s"
                            } else "--",
                            accent = cs.primary,
                            modifier = Modifier.weight(1f)
                        )
                    }
                }
            }
        }

        // 2. Discovery & Pairing Action Bar
        item {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp)
            ) {
                Button(
                    onClick = onAutoDetect,
                    enabled = !tel.isScanningMaster,
                    colors = ButtonDefaults.buttonColors(
                        containerColor = cs.primary,
                        contentColor = cs.onPrimary
                    ),
                    modifier = Modifier
                        .weight(1f)
                        .minimumInteractiveComponentSize()
                        .testTag("cluster_auto_detect_button")
                ) {
                    if (tel.isScanningMaster) {
                        CircularProgressIndicator(
                            modifier = Modifier.size(15.dp),
                            strokeWidth = 2.dp,
                            color = cs.onPrimary
                        )
                        Spacer(Modifier.width(6.dp))
                        Text(stringResource(R.string.cluster_scanning))
                    } else {
                        Icon(Icons.Outlined.Radar, contentDescription = null, modifier = Modifier.size(16.dp))
                        Spacer(Modifier.width(6.dp))
                        Text(stringResource(R.string.cluster_auto_detect))
                    }
                }

                OutlinedButton(
                    onClick = onOpenQrScan,
                    border = BorderStroke(1.dp, cs.secondary.copy(alpha = 0.55f)),
                    modifier = Modifier
                        .minimumInteractiveComponentSize()
                        .testTag("cluster_qr_pair_button")
                ) {
                    Icon(Icons.Outlined.QrCode2, contentDescription = null, modifier = Modifier.size(16.dp), tint = cs.secondary)
                    Spacer(Modifier.width(5.dp))
                    Text(stringResource(R.string.cluster_qr_pair), color = cs.secondary)
                }

                OutlinedButton(
                    onClick = onOpenAddPeer,
                    modifier = Modifier
                        .minimumInteractiveComponentSize()
                        .testTag("cluster_add_peer_button")
                ) {
                    Icon(Icons.Outlined.Add, contentDescription = stringResource(R.string.cluster_add_peer), modifier = Modifier.size(17.dp))
                }
            }
        }

        // 2a. Real-Time Network Latency & Throughput Telemetry Monitor
        item {
            SilicaNetworkTelemetryMonitor(
                peers = uiState.peers,
                engineRunning = uiState.clusterSnapshot?.engineRunning == true || uiState.isStreamingChat
            )
        }

        // 2b. Live Model Sharding & Layer Cache Breakdown
        item {
            SilicaLayerShardingCard(
                clusterSnapshot = uiState.clusterSnapshot,
                telemetry = tel,
                activeModelDisplayName = uiState.activeModelDisplayName,
                isStreamingChat = uiState.isStreamingChat,
                liveStreamingTokPerSec = uiState.liveStreamingTokPerSec,
                masterReachable = uiState.masterHealth.reachable
            )
        }

        // 2c. Real-Time Hardware Load Heatmap for Active Worker Nodes
        item {
            SilicaHardwareLoadHeatmap(
                peers = uiState.peers,
                engineRunning = uiState.clusterSnapshot?.engineRunning == true || uiState.isStreamingChat
            )
        }

        // 3. Active & Paired Node Shard Cards
        item {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically
            ) {
                Text(
                    text = stringResource(R.string.cluster_nodes_section),
                    style = MaterialTheme.typography.titleSmall,
                    color = cs.onSurface
                )
                Surface(
                    shape = RoundedCornerShape(8.dp),
                    color = cs.secondaryContainer.copy(alpha = 0.6f),
                    onClick = onOpenQrShare,
                    modifier = Modifier
                        .minimumInteractiveComponentSize()
                        .testTag("cluster_share_qr_button")
                ) {
                    Text(
                        text = "Share My QR",
                        style = MaterialTheme.typography.labelMedium,
                        color = cs.secondary,
                        modifier = Modifier.padding(horizontal = 10.dp, vertical = 6.dp)
                    )
                }
            }
        }

        items(uiState.peers, key = { it.id }) { peer ->
            ClusterPeerCard(
                peer = peer,
                totalPoolLayers = uiState.peers.sumOf { it.allocatedLayers }.coerceAtLeast(28),
                onDelete = if (peer.isManualSavedPeer) {
                    { onRemoveManualPeer(peer.address) }
                } else null
            )
        }

        if (uiState.peers.size <= 1) {
            item {
                Surface(
                    shape = MaterialTheme.shapes.medium,
                    color = cs.surfaceContainerLow,
                    border = BorderStroke(1.dp, cs.outlineVariant),
                    modifier = Modifier.fillMaxWidth()
                ) {
                    Row(
                        modifier = Modifier.padding(14.dp),
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        Icon(
                            imageVector = Icons.Outlined.Hub,
                            contentDescription = null,
                            tint = cs.secondary,
                            modifier = Modifier.size(24.dp)
                        )
                        Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                            Text(
                                text = stringResource(R.string.cluster_empty_peers),
                                style = MaterialTheme.typography.bodySmall,
                                color = cs.onSurfaceVariant
                            )
                            OutlinedButton(
                                onClick = onOpenQrShare,
                                contentPadding = PaddingValues(horizontal = 10.dp, vertical = 4.dp),
                                modifier = Modifier
                                    .minimumInteractiveComponentSize()
                                    .testTag("empty_show_qr_button")
                            ) {
                                Text("Show Node QR Code", style = MaterialTheme.typography.labelSmall)
                            }
                        }
                    }
                }
            }
        }

        // 4. Tensor Cache Dashboard (Storage Gauge, Per-Model Weights, Telemetry & LRU Policy)
        item {
            SilicaTensorCacheDashboard(
                cacheStats = uiState.cacheStats,
                cacheEnabled = uiState.config.tensorCacheEnabled,
                storageCapMb = uiState.config.tensorCacheCapMb,
                autoEvictEnabled = uiState.config.tensorCacheAutoEvictEnabled,
                lowFlashAutoEvictEnabled = uiState.config.tensorCacheLowFlashAutoEvictEnabled,
                lowFlashThresholdMb = uiState.config.tensorCacheLowFlashThresholdMb,
                maxAgeAutoEvictEnabled = uiState.config.tensorCacheMaxAgeAutoEvictEnabled,
                maxAgeHours = uiState.config.tensorCacheMaxAgeHours,
                isVerifying = uiState.isVerifyingCache,
                isRefreshing = uiState.isRefreshingCache,
                onToggleCache = onToggleTensorCache,
                onSetCapMb = onSetTensorCacheCapMb,
                onToggleAutoEvict = onToggleTensorCacheAutoEvict,
                onToggleLowFlashAutoEvict = onToggleTensorCacheLowFlashAutoEvict,
                onSetLowFlashThresholdMb = onSetTensorCacheLowFlashThresholdMb,
                onToggleMaxAgeAutoEvict = onToggleTensorCacheMaxAgeAutoEvict,
                onSetMaxAgeHours = onSetTensorCacheMaxAgeHours,
                onTogglePinModel = onTogglePinCachedModel,
                onRunPolicyNow = onRunTensorCachePolicyNow,
                onRefresh = onRefreshTensorCache,
                onVerifyIntegrity = onVerifyTensorCache,
                onPurgeCorrupt = onPurgeCorruptCache,
                onEvictModel = onEvictCachedModel,
                onEvictAgeBucket = onEvictCacheAgeBucket,
                onTrimOldest = onTrimOldestCachedModel,
                onClearUnpinned = onClearUnpinnedCache,
                onClearAll = onClearTensorCache
            )
        }
    }
}

@Composable
private fun StarTopologyCanvas(
    peers: List<ClusterPeerUi>,
    masterReachable: Boolean,
    modifier: Modifier = Modifier
) {
    val cs = MaterialTheme.colorScheme
    val hasActiveRemotePeer = peers.any { it.isOnline && !it.isMaster }
    val phase = if (hasActiveRemotePeer) {
        val transition = rememberInfiniteTransition(label = "topology_pulse")
        val animated by transition.animateFloat(
            initialValue = 0f,
            targetValue = 1f,
            animationSpec = infiniteRepeatable(tween(2400, easing = LinearEasing), RepeatMode.Restart),
            label = "packet_phase"
        )
        animated
    } else {
        0f
    }

    Canvas(modifier = modifier) {
        val center = Offset(size.width / 2f, size.height / 2f)
        val orbitRadius = min(size.width, size.height) * 0.34f

        // Subtle obsidian radial radar rings
        drawCircle(
            brush = Brush.radialGradient(
                colors = listOf(cs.secondary.copy(alpha = 0.14f), cs.surfaceContainerLowest.copy(alpha = 0f)),
                center = center,
                radius = orbitRadius * 1.45f
            ),
            radius = orbitRadius * 1.45f,
            center = center
        )
        drawCircle(
            color = cs.outlineVariant.copy(alpha = 0.55f),
            radius = orbitRadius,
            center = center,
            style = Stroke(
                width = 1.5f,
                pathEffect = PathEffect.dashPathEffect(floatArrayOf(8f, 8f))
            )
        )

        val hubColor = if (masterReachable || peers.any { it.isOnline }) cs.primary else cs.onSurfaceVariant
        val satellites = peers.ifEmpty { emptyList() }
        val count = satellites.size.coerceAtLeast(1)

        satellites.forEachIndexed { index, peer ->
            val angle = (2.0 * PI * index / count) - (PI / 2.0)
            val nodePos = Offset(
                x = center.x + (orbitRadius * cos(angle)).toFloat(),
                y = center.y + (orbitRadius * sin(angle)).toFloat()
            )
            val linkColor = when {
                peer.isOnline && peer.isMaster -> cs.primary
                peer.isOnline -> cs.secondary
                else -> cs.outline
            }

            // Connection spoke
            drawLine(
                color = linkColor.copy(alpha = if (peer.isOnline) 0.7f else 0.35f),
                start = center,
                end = nodePos,
                strokeWidth = if (peer.isOnline) 3f else 1.5f
            )

            // Animated data packet traveling along active spoke
            if (peer.isOnline) {
                val t = (phase + index * 0.23f) % 1f
                val packet = Offset(
                    x = center.x + (nodePos.x - center.x) * t,
                    y = center.y + (nodePos.y - center.y) * t
                )
                drawCircle(color = cs.secondary, radius = 4.5f, center = packet)
            }

            // Outer node halo + core
            drawCircle(color = linkColor.copy(alpha = 0.22f), radius = 18f, center = nodePos)
            drawCircle(color = cs.surfaceContainer, radius = 12f, center = nodePos)
            drawCircle(color = linkColor, radius = 12f, center = nodePos, style = Stroke(width = 2.5f))
            drawCircle(color = linkColor, radius = 4.5f, center = nodePos)
        }

        // Central Star Hub
        drawCircle(color = hubColor.copy(alpha = 0.2f), radius = 28f, center = center)
        drawCircle(color = cs.surfaceContainer, radius = 19f, center = center)
        drawCircle(color = hubColor, radius = 19f, center = center, style = Stroke(width = 3f))
        drawCircle(color = hubColor, radius = 7f, center = center)
    }
}

@Composable
private fun ClusterPeerCard(
    peer: ClusterPeerUi,
    totalPoolLayers: Int,
    onDelete: (() -> Unit)?
) {
    val cs = MaterialTheme.colorScheme
    val accent = when {
        !peer.isOnline -> cs.onSurfaceVariant
        peer.isMaster -> cs.primary
        else -> cs.secondary
    }
    val shardFraction = (peer.allocatedLayers.toFloat() / totalPoolLayers.coerceAtLeast(1).toFloat())
        .coerceIn(0f, 1f)
    val animatedShardFraction by animateFloatAsState(
        targetValue = if (peer.isOnline && peer.allocatedLayers > 0) shardFraction.coerceAtLeast(0.08f) else 0f,
        animationSpec = spring(dampingRatio = Spring.DampingRatioLowBouncy, stiffness = Spring.StiffnessMediumLow),
        label = "peer_shard_fraction_${peer.id}"
    )
    val animatedMb by animateIntAsState(
        targetValue = peer.allocatedMb.coerceIn(0L, Int.MAX_VALUE.toLong()).toInt(),
        animationSpec = tween(durationMillis = 420),
        label = "peer_allocated_mb_${peer.id}"
    )
    var lastLayers by remember(peer.id) { mutableIntStateOf(peer.allocatedLayers) }
    var shifting by remember(peer.id) { mutableStateOf(false) }
    LaunchedEffect(peer.allocatedLayers) {
        if (peer.allocatedLayers != lastLayers) {
            lastLayers = peer.allocatedLayers
            shifting = true
            kotlinx.coroutines.delay(900L)
            shifting = false
        }
    }
    val borderColor by animateColorAsState(
        targetValue = when {
            shifting -> accent
            peer.isOnline -> accent.copy(alpha = 0.4f)
            else -> cs.outlineVariant
        },
        animationSpec = tween(durationMillis = 280),
        label = "peer_border_${peer.id}"
    )

    Surface(
        shape = MaterialTheme.shapes.medium,
        color = cs.surfaceContainer,
        border = BorderStroke(if (shifting) 1.5.dp else 1.dp, borderColor),
        modifier = Modifier
            .fillMaxWidth()
            .testTag("peer_card_${peer.id}")
    ) {
        Column(modifier = Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    modifier = Modifier.weight(1f)
                ) {
                    Box(
                        modifier = Modifier
                            .size(36.dp)
                            .clip(RoundedCornerShape(10.dp))
                            .background(accent.copy(alpha = 0.14f)),
                        contentAlignment = Alignment.Center
                    ) {
                        Icon(
                            imageVector = if (peer.isLocalDevice) Icons.Outlined.Smartphone else Icons.Outlined.Computer,
                            contentDescription = peer.label,
                            tint = accent,
                            modifier = Modifier.size(19.dp)
                        )
                    }
                    Column(modifier = Modifier.weight(1f)) {
                        Text(
                            text = peer.label,
                            style = MaterialTheme.typography.titleSmall,
                            color = cs.onSurface,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis
                        )
                        Text(
                            text = "${peer.roleLabel} • ${peer.address}",
                            style = MaterialTheme.typography.labelSmall,
                            color = cs.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis
                        )
                    }
                }

                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    Surface(
                        shape = RoundedCornerShape(6.dp),
                        color = accent.copy(alpha = 0.14f)
                    ) {
                        Text(
                            text = if (peer.isOnline) {
                                if (peer.latencyMs > 0L) "${peer.latencyMs}ms" else "ONLINE"
                            } else "OFFLINE",
                            style = MaterialTheme.typography.labelSmall,
                            color = accent,
                            modifier = Modifier.padding(horizontal = 7.dp, vertical = 3.dp)
                        )
                    }
                    if (onDelete != null) {
                        IconButton(
                            onClick = onDelete,
                            modifier = Modifier.testTag("delete_peer_${peer.address}")
                        ) {
                            Icon(
                                imageVector = Icons.Outlined.DeleteOutline,
                                contentDescription = stringResource(R.string.btn_delete),
                                tint = cs.onSurfaceVariant,
                                modifier = Modifier.size(18.dp)
                            )
                        }
                    }
                }
            }

            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween
            ) {
                AnimatedContent(
                    targetState = "${peer.backendDriver} • ${peer.layerRangeLabel}",
                    transitionSpec = {
                        (slideInVertically { it / 2 } + fadeIn(tween(200))) togetherWith
                            (slideOutVertically { -it / 2 } + fadeOut(tween(160)))
                    },
                    label = "peer_range_${peer.id}"
                ) { rangeText ->
                    Text(
                        text = rangeText,
                        style = MaterialTheme.typography.labelSmall,
                        color = cs.onSurfaceVariant
                    )
                }
                Text(
                    text = "$animatedMb MB" + if (peer.estimatedTokPerSec > 0f) {
                        " • ~${"%.1f".format(peer.estimatedTokPerSec)} tok/s"
                    } else "",
                    style = MaterialTheme.typography.labelSmall,
                    color = accent
                )
            }

            LinearProgressIndicator(
                progress = { animatedShardFraction },
                modifier = Modifier
                    .fillMaxWidth()
                    .height(5.dp)
                    .clip(RoundedCornerShape(3.dp)),
                color = accent,
                trackColor = cs.surfaceContainerHigh
            )
        }
    }
}

@Composable
private fun ClusterMetricPill(
    label: String,
    value: String,
    accent: androidx.compose.ui.graphics.Color,
    modifier: Modifier = Modifier
) {
    val cs = MaterialTheme.colorScheme
    Surface(
        shape = MaterialTheme.shapes.small,
        color = cs.surfaceContainerLow,
        border = BorderStroke(1.dp, cs.outlineVariant),
        modifier = modifier
    ) {
        Column(modifier = Modifier.padding(horizontal = 10.dp, vertical = 8.dp)) {
            Text(text = label, style = MaterialTheme.typography.labelSmall, color = cs.onSurfaceVariant)
            Spacer(Modifier.height(2.dp))
            Text(
                text = value,
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.Bold,
                color = accent,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )
        }
    }
}
