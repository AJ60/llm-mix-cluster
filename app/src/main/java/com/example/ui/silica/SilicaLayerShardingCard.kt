package com.example.ui.silica

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.animateIntAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandHorizontally
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkHorizontally
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Hub
import androidx.compose.material.icons.outlined.Layers
import androidx.compose.material.icons.outlined.Memory
import androidx.compose.material.icons.outlined.ShowChart
import androidx.compose.material.icons.outlined.Speed
import androidx.compose.material.icons.outlined.Sync
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.example.R
import com.example.data.MasterClusterSnapshot
import com.example.service.ComputeBackend
import com.example.service.DeviceTelemetryState
import com.example.ui.theme.ClusterColors
import com.example.ui.theme.SilicaAmber
import com.example.ui.theme.SilicaCyan
import com.example.ui.theme.SilicaEmerald
import com.example.ui.theme.SilicaEmeraldBright
import kotlinx.coroutines.delay

internal data class TensorSplitSegment(
    val id: String,
    val label: String,
    val rangeLabel: String,
    val layers: Int,
    val allocatedMb: Long,
    val fraction: Float,
    val color: Color,
    val isMaster: Boolean
)

/**
 * Builds an ordered list of contiguous tensor-split segments across all active nodes in the
 * snapshot (falling back to Master + Local Phone when no multi-node snapshot is connected).
 */
internal fun computeTensorSplitSegments(
    clusterSnapshot: MasterClusterSnapshot?,
    telemetry: DeviceTelemetryState,
    masterReachable: Boolean
): Pair<Int, List<TensorSplitSegment>> {
    val nodes = clusterSnapshot?.nodes.orEmpty()
    val localWorkerId = telemetry.workerId.orEmpty()

    if (nodes.isNotEmpty()) {
        val sorted = nodes.sortedWith(
            compareByDescending<com.example.data.RemoteClusterNodeInfo> { it.isMaster }
                .thenBy { it.layerStart }
        )
        val rawLayersSum = sorted.sumOf { it.allocatedLayers.coerceAtLeast(0) }
        val totalLayers = rawLayersSum.coerceAtLeast(28)
        val denom = rawLayersSum.coerceAtLeast(1).toFloat()

        var workerColorIdx = 0
        val segments = sorted.mapNotNull { node ->
            val layers = if (!node.isMaster && node.id == localWorkerId && node.allocatedLayers <= 0) {
                telemetry.activeLayersAssigned.coerceAtLeast(0)
            } else {
                node.allocatedLayers.coerceAtLeast(0)
            }
            if (layers <= 0) return@mapNotNull null

            val isLocalPhone = !node.isMaster && localWorkerId.isNotBlank() && node.id == localWorkerId
            val color = when {
                node.isMaster -> SilicaCyan
                isLocalPhone -> SilicaEmerald
                else -> {
                    val palette = listOf(SilicaAmber, ClusterColors[4], ClusterColors[6], ClusterColors[9])
                    palette[workerColorIdx++ % palette.size]
                }
            }
            val range = if (node.allocatedLayers > 0) {
                "L${node.layerStart}–L${node.layerEnd}"
            } else if (telemetry.assignedLayerStart >= 0 && telemetry.assignedLayerEnd >= telemetry.assignedLayerStart) {
                "L${telemetry.assignedLayerStart}–L${telemetry.assignedLayerEnd}"
            } else {
                "L0–L${layers - 1}"
            }
            val label = when {
                node.isMaster -> "Master"
                isLocalPhone -> "Phone"
                else -> node.label.substringBefore(" ").take(10)
            }
            TensorSplitSegment(
                id = node.id,
                label = label,
                rangeLabel = range,
                layers = layers,
                allocatedMb = node.allocatedMb.coerceAtLeast(0L),
                fraction = (layers.toFloat() / denom).coerceIn(0f, 1f),
                color = color,
                isMaster = node.isMaster
            )
        }
        if (segments.isNotEmpty()) {
            return totalLayers to segments
        }
    }

    val masterLayers = if (masterReachable) 25 else 0
    val phoneLayers = telemetry.activeLayersAssigned.coerceAtLeast(0)
    val totalLayers = (masterLayers + phoneLayers).coerceAtLeast(28)
    val activeSum = (masterLayers + phoneLayers).coerceAtLeast(1).toFloat()

    val fallbackSegments = buildList {
        if (masterLayers > 0) {
            add(
                TensorSplitSegment(
                    id = "master_fallback",
                    label = "Master",
                    rangeLabel = "L0–L${masterLayers - 1}",
                    layers = masterLayers,
                    allocatedMb = 0L,
                    fraction = (masterLayers.toFloat() / activeSum).coerceIn(0f, 1f),
                    color = SilicaCyan,
                    isMaster = true
                )
            )
        }
        if (phoneLayers > 0) {
            val start = if (telemetry.assignedLayerStart >= 0) telemetry.assignedLayerStart else masterLayers
            val end = if (telemetry.assignedLayerEnd >= start) telemetry.assignedLayerEnd else start + phoneLayers - 1
            val phoneMb = telemetry.assignedRamMb.takeIf { it > 0L } ?: phoneLayers * 180L
            add(
                TensorSplitSegment(
                    id = "phone_fallback",
                    label = "Phone",
                    rangeLabel = "L$start–L$end",
                    layers = phoneLayers,
                    allocatedMb = phoneMb,
                    fraction = (phoneLayers.toFloat() / activeSum).coerceIn(0f, 1f),
                    color = SilicaEmerald,
                    isMaster = false
                )
            )
        }
    }
    return totalLayers to fallbackSegments
}

internal fun splitSignatureFor(segments: List<TensorSplitSegment>): String =
    segments.joinToString("|") { "${it.id}:${it.rangeLabel}:${it.layers}" }

@Composable
fun SilicaLayerShardingCard(
    clusterSnapshot: MasterClusterSnapshot?,
    telemetry: DeviceTelemetryState,
    activeModelDisplayName: String,
    isStreamingChat: Boolean,
    liveStreamingTokPerSec: Float,
    masterReachable: Boolean,
    modifier: Modifier = Modifier
) {
    val cs = MaterialTheme.colorScheme

    val (totalLayers, segments) = remember(clusterSnapshot, telemetry.workerId, telemetry.activeLayersAssigned, telemetry.assignedLayerStart, telemetry.assignedLayerEnd, telemetry.assignedRamMb, masterReachable) {
        computeTensorSplitSegments(clusterSnapshot, telemetry, masterReachable)
    }

    val nodes = clusterSnapshot?.nodes.orEmpty()
    val masterNode = nodes.firstOrNull { it.isMaster }
    val localWorkerId = telemetry.workerId.orEmpty()
    val phoneNode = if (localWorkerId.isNotBlank()) {
        nodes.firstOrNull { !it.isMaster && it.id == localWorkerId }
    } else null

    val masterLayers = masterNode?.allocatedLayers ?: if (masterReachable) 25 else 0
    val masterRange = if (masterNode != null && masterNode.allocatedLayers > 0) {
        "L${masterNode.layerStart}–L${masterNode.layerEnd}"
    } else if (masterReachable) "L0–L24" else "Offline"

    val snapshotLayers = phoneNode?.allocatedLayers ?: 0
    val phoneLayers = if (snapshotLayers > 0) snapshotLayers else telemetry.activeLayersAssigned
    val phoneRange = if (phoneNode != null && snapshotLayers > 0) {
        "L${phoneNode.layerStart}–L${phoneNode.layerEnd}"
    } else if (phoneLayers > 0 && telemetry.assignedLayerStart >= 0 && telemetry.assignedLayerEnd >= telemetry.assignedLayerStart) {
        "L${telemetry.assignedLayerStart}–L${telemetry.assignedLayerEnd}"
    } else if (phoneLayers > 0) {
        val start = masterLayers
        "L$start–L${start + phoneLayers - 1}"
    } else {
        "Standby"
    }

    val rawMasterSharePct = ((masterLayers.toFloat() / totalLayers.coerceAtLeast(1).toFloat()) * 100f).toInt()
    val rawPhoneSharePct = ((phoneLayers.toFloat() / totalLayers.coerceAtLeast(1).toFloat()) * 100f).toInt()

    // Smooth numeric transitions when the auto-balancer recalculates layer weights
    val animatedMasterLayers by animateIntAsState(
        targetValue = masterLayers,
        animationSpec = spring(dampingRatio = Spring.DampingRatioNoBouncy, stiffness = Spring.StiffnessMediumLow),
        label = "master_layers_count"
    )
    val animatedPhoneLayers by animateIntAsState(
        targetValue = phoneLayers,
        animationSpec = spring(dampingRatio = Spring.DampingRatioNoBouncy, stiffness = Spring.StiffnessMediumLow),
        label = "phone_layers_count"
    )
    val animatedMasterSharePct by animateIntAsState(
        targetValue = rawMasterSharePct,
        animationSpec = tween(durationMillis = 420, easing = FastOutSlowInEasing),
        label = "master_share_pct"
    )
    val animatedPhoneSharePct by animateIntAsState(
        targetValue = rawPhoneSharePct,
        animationSpec = tween(durationMillis = 420, easing = FastOutSlowInEasing),
        label = "phone_share_pct"
    )

    // Detect split-boundary recalculations to trigger highlight glow + rebalancing badge
    val splitSignature = remember(segments) { splitSignatureFor(segments) }
    var lastSplitSignature by remember { mutableStateOf(splitSignature) }
    var isRebalancing by remember { mutableStateOf(false) }
    val boundaryFlash = remember { Animatable(0f) }

    LaunchedEffect(splitSignature) {
        if (splitSignature != lastSplitSignature) {
            val hadPrevious = lastSplitSignature.isNotEmpty()
            lastSplitSignature = splitSignature
            if (hadPrevious) {
                isRebalancing = true
                boundaryFlash.snapTo(1f)
                boundaryFlash.animateTo(
                    targetValue = 0f,
                    animationSpec = tween(durationMillis = 950, easing = FastOutSlowInEasing)
                )
                delay(650L)
                isRebalancing = false
            }
        }
    }

    // Cached RAM vs Safe Cap (honest 0 MB when 0L assigned)
    val phoneCachedMb = phoneNode?.allocatedMb?.takeIf { it > 0L }
        ?: telemetry.assignedRamMb.takeIf { it > 0L }
        ?: if (phoneLayers > 0) phoneLayers * 180L else 0L
    val phoneSafeCapMb = telemetry.safeCapMb.coerceAtLeast(800L)
    val cacheRatio = if (phoneCachedMb > 0L) (phoneCachedMb.toFloat() / phoneSafeCapMb.toFloat()).coerceIn(0.02f, 1f) else 0f
    val animatedCacheRatio by animateFloatAsState(
        targetValue = cacheRatio,
        animationSpec = spring(dampingRatio = Spring.DampingRatioNoBouncy, stiffness = Spring.StiffnessMediumLow),
        label = "ram_cache_ratio"
    )
    val animatedPhoneCachedMb by animateIntAsState(
        targetValue = phoneCachedMb.coerceIn(0L, Int.MAX_VALUE.toLong()).toInt(),
        animationSpec = tween(durationMillis = 420, easing = FastOutSlowInEasing),
        label = "phone_cached_mb"
    )
    val animatedHostMb by animateIntAsState(
        targetValue = (masterNode?.allocatedMb ?: 0L).coerceIn(0L, Int.MAX_VALUE.toLong()).toInt(),
        animationSpec = tween(durationMillis = 420, easing = FastOutSlowInEasing),
        label = "host_allocated_mb"
    )

    val animatedBorderColor by animateColorAsState(
        targetValue = if (isRebalancing) SilicaCyan.copy(alpha = 0.75f) else cs.outlineVariant,
        animationSpec = tween(durationMillis = 320),
        label = "sharding_card_border"
    )

    val pulseAlpha = if (isStreamingChat) {
        val pulse = rememberInfiniteTransition(label = "compute_pulse")
        val animated by pulse.animateFloat(
            initialValue = 0.35f,
            targetValue = 1f,
            animationSpec = infiniteRepeatable(
                animation = tween(650),
                repeatMode = RepeatMode.Reverse
            ),
            label = "pulse_alpha"
        )
        animated
    } else {
        1f
    }

    Surface(
        shape = MaterialTheme.shapes.large,
        color = cs.surfaceContainer,
        border = BorderStroke(if (isRebalancing) 1.5.dp else 1.dp, animatedBorderColor),
        modifier = modifier
            .fillMaxWidth()
            .testTag("layer_sharding_card")
    ) {
        Column(
            modifier = Modifier.padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp)
        ) {
            // Header: Model Name & Live Workload / Rebalancing Status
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
                            .background(cs.primary.copy(alpha = 0.15f)),
                        contentAlignment = Alignment.Center
                    ) {
                        Icon(
                            imageVector = Icons.Outlined.Layers,
                            contentDescription = null,
                            tint = cs.primary,
                            modifier = Modifier.size(18.dp)
                        )
                    }
                    Column(modifier = Modifier.weight(1f)) {
                        Text(
                            text = "Model Sharding & Layer Split",
                            style = MaterialTheme.typography.titleSmall,
                            color = cs.onSurface
                        )
                        Text(
                            text = "$activeModelDisplayName • $totalLayers Layers Total",
                            style = MaterialTheme.typography.labelSmall,
                            color = cs.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis
                        )
                    }
                }

                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp)
                ) {
                    AnimatedVisibility(
                        visible = isRebalancing,
                        enter = fadeIn(tween(180)) + expandHorizontally(),
                        exit = fadeOut(tween(300)) + shrinkHorizontally()
                    ) {
                        Row(
                            modifier = Modifier
                                .clip(RoundedCornerShape(20.dp))
                                .background(SilicaAmber.copy(alpha = 0.2f))
                                .padding(horizontal = 7.dp, vertical = 4.dp)
                                .testTag("rebalancing_badge"),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(4.dp)
                        ) {
                            Icon(
                                imageVector = Icons.Outlined.Sync,
                                contentDescription = stringResource(R.string.cluster_split_rebalancing),
                                tint = SilicaAmber,
                                modifier = Modifier.size(11.dp)
                            )
                            Text(
                                text = stringResource(R.string.cluster_split_rebalancing),
                                style = MaterialTheme.typography.labelSmall,
                                color = SilicaAmber,
                                fontWeight = FontWeight.Bold,
                                fontSize = 9.sp
                            )
                        }
                    }

                    val isWorking = isStreamingChat
                    val statusBg = if (isWorking) SilicaCyan.copy(alpha = 0.2f) else cs.primary.copy(alpha = 0.15f)
                    val statusText = if (isWorking) SilicaCyan else cs.primary
                    Row(
                        modifier = Modifier
                            .clip(RoundedCornerShape(20.dp))
                            .background(statusBg)
                            .padding(horizontal = 8.dp, vertical = 4.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(5.dp)
                    ) {
                        Box(
                            modifier = Modifier
                                .size(7.dp)
                                .alpha(if (isWorking) pulseAlpha else 1f)
                                .clip(CircleShape)
                                .background(statusText)
                        )
                        Text(
                            text = if (isWorking) "COMPUTING" else "STANDBY",
                            style = MaterialTheme.typography.labelSmall,
                            color = statusText,
                            fontWeight = FontWeight.Bold,
                            fontSize = 10.sp
                        )
                    }
                }
            }

            // 1. Multi-Segment Smoothly Animated Tensor Split Bar with Node Labels
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Row(
                        modifier = Modifier.weight(1f),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(4.dp)
                    ) {
                        Box(modifier = Modifier.size(8.dp).clip(CircleShape).background(SilicaCyan))
                        AnimatedContent(
                            targetState = "Master: $masterRange (${animatedMasterLayers}L · $animatedMasterSharePct%)",
                            transitionSpec = {
                                (slideInVertically { it / 2 } + fadeIn(tween(220))) togetherWith
                                    (slideOutVertically { -it / 2 } + fadeOut(tween(180)))
                            },
                            label = "master_range_anim"
                        ) { label ->
                            Text(
                                text = label,
                                style = MaterialTheme.typography.labelSmall,
                                color = SilicaCyan,
                                fontSize = 11.sp,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis
                            )
                        }
                    }
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(4.dp)
                    ) {
                        Box(modifier = Modifier.size(8.dp).clip(CircleShape).background(SilicaEmerald))
                        AnimatedContent(
                            targetState = "Phone: $phoneRange (${animatedPhoneLayers}L · $animatedPhoneSharePct%)",
                            transitionSpec = {
                                (slideInVertically { it / 2 } + fadeIn(tween(220))) togetherWith
                                    (slideOutVertically { -it / 2 } + fadeOut(tween(180)))
                            },
                            label = "phone_range_anim"
                        ) { label ->
                            Text(
                                text = label,
                                style = MaterialTheme.typography.labelSmall,
                                color = SilicaEmeraldBright,
                                fontSize = 11.sp,
                                fontWeight = FontWeight.SemiBold,
                                maxLines = 1
                            )
                        }
                    }
                }

                // Spring-animated contiguous tensor split bar (supports 1..N nodes cleanly)
                AnimatedTensorSplitBar(
                    segments = segments,
                    boundaryFlash = boundaryFlash.value,
                    trackColor = cs.surfaceContainerHigh,
                    dividerColor = cs.surface,
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(14.dp)
                        .testTag("tensor_split_bar")
                )

                // Extra worker legend strip when 3+ nodes share the model
                if (segments.size > 2) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        segments.drop(2).take(3).forEach { seg ->
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(4.dp)
                            ) {
                                Box(modifier = Modifier.size(7.dp).clip(CircleShape).background(seg.color))
                                Text(
                                    text = "${seg.label}: ${seg.rangeLabel} (${seg.layers}L)",
                                    style = MaterialTheme.typography.labelSmall,
                                    color = cs.onSurfaceVariant,
                                    fontSize = 10.sp,
                                    maxLines = 1
                                )
                            }
                        }
                    }
                }

                // Mini layer badge pill strip
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    Text(
                        text = "Host: $animatedHostMb MB",
                        style = MaterialTheme.typography.labelSmall,
                        fontFamily = FontFamily.Monospace,
                        color = cs.onSurfaceVariant,
                        fontSize = 10.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f)
                    )
                    Text(
                        text = "Worker: $animatedPhoneCachedMb MB ($phoneRange)",
                        style = MaterialTheme.typography.labelSmall,
                        fontFamily = FontFamily.Monospace,
                        color = SilicaEmeraldBright,
                        fontSize = 10.sp,
                        fontWeight = FontWeight.Medium,
                        maxLines = 1,
                        textAlign = TextAlign.End
                    )
                }
            }

            // 2. Local RAM Cache Residency & Workload Stats
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(8.dp))
                    .background(cs.surfaceContainerHigh.copy(alpha = 0.5f))
                    .padding(10.dp),
                verticalArrangement = Arrangement.spacedBy(6.dp)
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text(
                        text = "RAM Residency (${animatedPhoneLayers}L Active)",
                        style = MaterialTheme.typography.bodySmall,
                        color = cs.onSurfaceVariant,
                        fontSize = 11.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f)
                    )
                    Text(
                        text = "$animatedPhoneCachedMb / $phoneSafeCapMb MB (${(animatedCacheRatio * 100).toInt()}%)",
                        style = MaterialTheme.typography.labelSmall,
                        fontFamily = FontFamily.Monospace,
                        color = if (animatedCacheRatio < 0.7f) SilicaEmeraldBright else cs.tertiary,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1
                    )
                }
                LinearProgressIndicator(
                    progress = { animatedCacheRatio },
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(5.dp)
                        .clip(RoundedCornerShape(3.dp))
                        .testTag("ram_residency_bar"),
                    color = SilicaEmerald,
                    trackColor = cs.surfaceContainerHighest
                )
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    val vmSwapWarn = telemetry.workerVmSwapMb >= 32L
                    Text(
                        text = "MemAvail ${telemetry.availableRamMb} MB • SwapFree ${telemetry.swapFreeMb} MB • Child VmSwap ${telemetry.workerVmSwapMb} MB",
                        style = MaterialTheme.typography.labelSmall,
                        fontSize = 10.sp,
                        color = if (vmSwapWarn) cs.error else cs.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f)
                    )
                    if (telemetry.recentLmkKill) {
                        Text(
                            text = "LMK -${telemetry.lmkBackoffStepCount * 5}%",
                            style = MaterialTheme.typography.labelSmall,
                            fontSize = 10.sp,
                            fontWeight = FontWeight.SemiBold,
                            color = cs.error
                        )
                    }
                }
            }

            // 3. Real-time Node Activity & Compute Workload Graph
            ComputeActivityGraph(
                isStreaming = isStreamingChat,
                tokPerSec = liveStreamingTokPerSec
            )

            // 4. Telemetry Tiles: Live Speed, Link Transport & Worker Workload
            val isUsbLink = telemetry.workerState.name.contains("USB", ignoreCase = true)
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp)
            ) {
                LayerStatTile(
                    title = "SPEED",
                    value = if (liveStreamingTokPerSec > 0f) "${"%.1f".format(liveStreamingTokPerSec)} tok/s" else "Ready",
                    sub = when {
                        telemetry.servedBackend == ComputeBackend.VULKAN_FP16 -> "Vulkan 1.2+ GPU"
                        telemetry.hasDotProd -> "ARMv8.2 DotProd"
                        else -> "ARM NEON"
                    },
                    icon = Icons.Outlined.Speed,
                    tint = SilicaEmeraldBright,
                    modifier = Modifier.weight(1f)
                )
                LayerStatTile(
                    title = "TRANSPORT",
                    value = if (isUsbLink) "USB Tunnel" else "Wi-Fi LAN",
                    sub = if (masterReachable) "Synced" else "Local Only",
                    icon = Icons.Outlined.Hub,
                    tint = SilicaCyan,
                    modifier = Modifier.weight(1f)
                )
                LayerStatTile(
                    title = "WORKLOAD",
                    value = "${animatedPhoneLayers}L Sharded",
                    sub = "$animatedPhoneCachedMb MB active",
                    icon = Icons.Outlined.Memory,
                    tint = cs.primary,
                    modifier = Modifier.weight(1f)
                )
            }
        }
    }
}

/**
 * Custom Canvas contiguous split bar that animates each node's fractional width with spring physics
 * and illuminates recalculated tensor split boundaries on rebalance.
 */
@Composable
private fun AnimatedTensorSplitBar(
    segments: List<TensorSplitSegment>,
    boundaryFlash: Float,
    trackColor: Color,
    dividerColor: Color,
    modifier: Modifier = Modifier
) {
    val barDesc = stringResource(R.string.cluster_split_bar_desc)
    val animSpec = spring<Float>(
        dampingRatio = Spring.DampingRatioLowBouncy,
        stiffness = Spring.StiffnessMediumLow
    )
    // Track normalized cumulative fractions across recompositions without crashing on 0f weights
    val animatedFractions = segments.map { seg ->
        val animated by animateFloatAsState(
            targetValue = seg.fraction.coerceIn(0f, 1f),
            animationSpec = animSpec,
            label = "split_frac_${seg.id}"
        )
        animated
    }

    Canvas(
        modifier = modifier
            .clip(RoundedCornerShape(7.dp))
            .semantics { contentDescription = barDesc }
    ) {
        val w = size.width
        val h = size.height
        if (w <= 0f || h <= 0f) return@Canvas

        // Background track
        drawRoundRect(
            color = trackColor,
            topLeft = Offset.Zero,
            size = Size(w, h),
            cornerRadius = CornerRadius(h * 0.5f, h * 0.5f)
        )

        if (segments.isEmpty()) return@Canvas

        val totalAnim = animatedFractions.sum().coerceAtLeast(0.0001f)
        val gapPx = 2.dp.toPx()
        var cursorX = 0f

        segments.forEachIndexed { idx, seg ->
            val segW = if (idx == segments.lastIndex) {
                (w - cursorX).coerceAtLeast(0f)
            } else {
                ((animatedFractions[idx] / totalAnim) * w).coerceAtLeast(0f)
            }
            if (segW > 0.5f) {
                val drawW = (segW - if (idx < segments.lastIndex) gapPx else 0f).coerceAtLeast(0f)
                drawRect(
                    brush = Brush.verticalGradient(
                        colors = listOf(seg.color, seg.color.copy(alpha = 0.82f))
                    ),
                    topLeft = Offset(cursorX, 0f),
                    size = Size(drawW, h)
                )

                // Draw crisp glowing boundary indicator when split recalculates
                if (idx < segments.lastIndex) {
                    val seamX = (cursorX + drawW + gapPx * 0.5f).coerceIn(0f, w)
                    drawRect(
                        color = dividerColor,
                        topLeft = Offset(cursorX + drawW, 0f),
                        size = Size(gapPx, h)
                    )
                    if (boundaryFlash > 0.02f) {
                        drawRect(
                            color = Color.White.copy(alpha = 0.55f * boundaryFlash),
                            topLeft = Offset((seamX - 3.dp.toPx()).coerceAtLeast(0f), 0f),
                            size = Size(6.dp.toPx(), h)
                        )
                    }
                }
            }
            cursorX += segW
        }
    }
}

@Composable
private fun ComputeActivityGraph(
    isStreaming: Boolean,
    tokPerSec: Float
) {
    val cs = MaterialTheme.colorScheme
    val waveOffset = if (isStreaming) {
        val pulse = rememberInfiniteTransition(label = "graph_pulse")
        val animated by pulse.animateFloat(
            initialValue = 0.2f,
            targetValue = 1f,
            animationSpec = infiniteRepeatable(
                animation = tween(450),
                repeatMode = RepeatMode.Reverse
            ),
            label = "wave_offset"
        )
        animated
    } else {
        0.2f
    }

    Surface(
        shape = RoundedCornerShape(8.dp),
        color = cs.surfaceContainerHigh.copy(alpha = 0.4f),
        border = BorderStroke(1.dp, cs.outlineVariant.copy(alpha = 0.4f)),
        modifier = Modifier.fillMaxWidth()
    ) {
        Column(
            modifier = Modifier.padding(10.dp),
            verticalArrangement = Arrangement.spacedBy(6.dp)
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(4.dp)
                ) {
                    Icon(
                        imageVector = Icons.Outlined.ShowChart,
                        contentDescription = null,
                        tint = if (isStreaming) SilicaCyan else cs.onSurfaceVariant,
                        modifier = Modifier.size(13.dp)
                    )
                    Text(
                        text = "Live Compute Activity & Workload",
                        style = MaterialTheme.typography.labelSmall,
                        color = cs.onSurfaceVariant,
                        fontSize = 10.sp
                    )
                }
                Text(
                    text = if (isStreaming) "${"%.1f".format(tokPerSec)} tok/s · Active Step" else "Standby · Ready for inference",
                    style = MaterialTheme.typography.labelSmall,
                    color = if (isStreaming) SilicaCyan else cs.onSurfaceVariant,
                    fontWeight = FontWeight.SemiBold,
                    fontSize = 10.sp
                )
            }

            // Real-time Activity Waveform / Equalizer bars
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(24.dp),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.Bottom
            ) {
                val barCount = 18
                for (i in 0 until barCount) {
                    val baseHeight = if (isStreaming) {
                        val factor = ((i + 1) * 7 % 10) / 10f
                        (0.25f + factor * 0.75f * waveOffset).coerceIn(0.15f, 1f)
                    } else {
                        0.12f
                    }
                    val barColor = if (isStreaming) {
                        if (i >= barCount - 3) SilicaEmerald else SilicaCyan
                    } else {
                        cs.outlineVariant
                    }
                    Box(
                        modifier = Modifier
                            .weight(1f)
                            .padding(horizontal = 1.dp)
                            .height((24 * baseHeight).dp)
                            .clip(RoundedCornerShape(2.dp))
                            .background(barColor)
                    )
                }
            }
        }
    }
}

@Composable
private fun LayerStatTile(
    title: String,
    value: String,
    sub: String,
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    tint: Color,
    modifier: Modifier = Modifier
) {
    val cs = MaterialTheme.colorScheme
    Surface(
        shape = RoundedCornerShape(8.dp),
        color = cs.surfaceContainerHigh.copy(alpha = 0.5f),
        border = BorderStroke(1.dp, cs.outlineVariant.copy(alpha = 0.4f)),
        modifier = modifier
    ) {
        Column(
            modifier = Modifier.padding(8.dp),
            verticalArrangement = Arrangement.spacedBy(2.dp)
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(4.dp)
            ) {
                Icon(imageVector = icon, contentDescription = null, tint = tint, modifier = Modifier.size(12.dp))
                Text(text = title, style = MaterialTheme.typography.labelSmall, color = cs.onSurfaceVariant, fontSize = 9.sp)
            }
            Text(text = value, style = MaterialTheme.typography.labelMedium, color = cs.onSurface, fontWeight = FontWeight.Bold)
            Text(text = sub, style = MaterialTheme.typography.labelSmall, color = cs.onSurfaceVariant, fontSize = 9.sp, maxLines = 1)
        }
    }
}
