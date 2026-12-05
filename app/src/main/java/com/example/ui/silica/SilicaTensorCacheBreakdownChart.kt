package com.example.ui.silica

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.BarChart
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material.icons.outlined.DeleteOutline
import androidx.compose.material.icons.outlined.Lock
import androidx.compose.material.icons.outlined.PushPin
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.minimumInteractiveComponentSize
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
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.example.R
import com.example.service.CacheAgeBucket
import com.example.service.CacheAgeBucketUsage
import com.example.service.CachedModelUsage
import com.example.ui.theme.ClusterColors
import kotlin.math.roundToInt

private enum class BreakdownChartMode {
    BY_MODEL,
    BY_AGE
}

private data class BreakdownBarEntry(
    val id: String,
    val rowTestTag: String,
    val title: String,
    val subtitle: String,
    val bytes: Long,
    val sizeMb: Float,
    val sharePct: Float,
    val shardCount: Int,
    val accent: Color,
    val badgeText: String?,
    val detailLine: String,
    val canQuickEvict: Boolean,
    val canUnpin: Boolean,
    val quickEvictLabel: String,
    val protectionNote: String?,
    val modelKey: String? = null,
    val ageBucket: CacheAgeBucket? = null
)

/**
 * Recharts-inspired horizontal ranked bar chart breaking down cached tensor storage
 * by Model Type (ranked largest first) or by Shard Age bucket (<24h, 1-3d, 3-7d, >7d),
 * complete with dashed Cartesian gridlines, scaled X-axis MB ticks, active cursor band,
 * and an interactive floating tooltip card with Quick Evict controls.
 */
@Composable
internal fun CacheUsageBreakdownChartCard(
    models: List<CachedModelUsage>,
    ageBuckets: List<CacheAgeBucketUsage>,
    maxAgeAutoEvictEnabled: Boolean,
    maxAgeHours: Int,
    onEvictModel: (String) -> Unit,
    onTogglePinModel: (String) -> Unit,
    onEvictAgeBucket: (CacheAgeBucket) -> Unit,
    modifier: Modifier = Modifier
) {
    val cs = MaterialTheme.colorScheme
    var mode by remember { mutableStateOf(BreakdownChartMode.BY_MODEL) }
    var selectedId by remember { mutableStateOf<String?>(null) }

    val entries: List<BreakdownBarEntry> = when (mode) {
        BreakdownChartMode.BY_MODEL -> models
            .sortedByDescending { it.bytes }
            .mapIndexed { idx, m ->
                val accent = ClusterColors[idx % ClusterColors.size]
                val badge = when {
                    m.isActiveModel -> "ACTIVE"
                    m.isPinned -> "PINNED"
                    else -> m.modelTypeLabel
                }
                val recency = if (m.isActiveModel) "Active now" else formatRelativeTime(m.lastAccessedMs)
                val protectionNote = when {
                    m.isActiveModel -> "Active model is shielded from quick eviction."
                    m.isPinned -> "Pinned model is shielded — unpin to allow quick eviction."
                    else -> null
                }
                BreakdownBarEntry(
                    id = "model:${m.modelKey}",
                    rowTestTag = "breakdown_bar_model_${m.modelKey}",
                    title = m.displayName,
                    subtitle = m.modelTypeLabel,
                    bytes = m.bytes,
                    sizeMb = m.sizeMb,
                    sharePct = m.sharePct,
                    shardCount = m.shardCount,
                    accent = accent,
                    badgeText = badge,
                    detailLine = "${m.layerSpanLabel} • ${m.shardCount} shard(s) • $recency",
                    canQuickEvict = !m.isActiveModel && !m.isPinned,
                    canUnpin = !m.isActiveModel && m.isPinned,
                    quickEvictLabel = "Quick Evict (${formatSizeMb(m.sizeMb)})",
                    protectionNote = protectionNote,
                    modelKey = m.modelKey
                )
            }

        BreakdownChartMode.BY_AGE -> ageBuckets.map { bucketUsage ->
            val accent = when (bucketUsage.bucket) {
                CacheAgeBucket.UNDER_24H -> cs.primary
                CacheAgeBucket.DAYS_1_TO_3 -> cs.secondary
                CacheAgeBucket.DAYS_3_TO_7 -> cs.tertiary
                CacheAgeBucket.OVER_7D -> cs.error
            }
            val exceedsAgePolicy = maxAgeAutoEvictEnabled && bucketUsage.bucket.minAgeHours >= maxAgeHours
            val badge = when {
                bucketUsage.shardCount == 0 -> null
                exceedsAgePolicy -> "PAST ${formatCacheAgeHours(maxAgeHours)}"
                bucketUsage.protectedShardCount > 0 && bucketUsage.evictableShardCount == 0 -> "PROTECTED"
                else -> "${bucketUsage.shardCount} SHARDS"
            }
            val modelsSummary = if (bucketUsage.modelNames.isEmpty()) {
                "No shards in this age window"
            } else {
                val listed = bucketUsage.modelNames.take(3).joinToString(", ")
                val extra = bucketUsage.modelNames.size - 3
                if (extra > 0) "Models: $listed +$extra" else "Models: $listed"
            }
            val protectionNote = when {
                bucketUsage.shardCount == 0 -> "No cached shards in this age bucket."
                bucketUsage.evictableShardCount == 0 && bucketUsage.protectedShardCount > 0 ->
                    "All ${bucketUsage.protectedShardCount} shard(s) in this bucket belong to Active/Pinned models."
                bucketUsage.protectedShardCount > 0 ->
                    "${bucketUsage.protectedShardCount} protected shard(s) (Active/Pinned) will remain untouched."
                else -> null
            }
            BreakdownBarEntry(
                id = "age:${bucketUsage.bucket.name}",
                rowTestTag = "breakdown_bar_age_${bucketUsage.bucket.name.lowercase()}",
                title = bucketUsage.bucket.label,
                subtitle = bucketUsage.bucket.description,
                bytes = bucketUsage.bytes,
                sizeMb = bucketUsage.sizeMb,
                sharePct = bucketUsage.sharePct,
                shardCount = bucketUsage.shardCount,
                accent = accent,
                badgeText = badge,
                detailLine = modelsSummary,
                canQuickEvict = bucketUsage.evictableShardCount > 0,
                canUnpin = false,
                quickEvictLabel = "Quick Evict ${bucketUsage.evictableShardCount} Shard(s) (${formatSizeMb(bucketUsage.evictableMb)})",
                protectionNote = protectionNote,
                ageBucket = bucketUsage.bucket
            )
        }
    }

    val hasAnyShards = models.isNotEmpty() || ageBuckets.any { it.shardCount > 0 }
    val selectedEntry = entries.firstOrNull { it.id == selectedId }

    // Clear stale selection if the tapped model/bucket disappears or empties after eviction
    LaunchedEffect(entries, selectedId) {
        if (selectedId != null && entries.none { it.id == selectedId && it.bytes > 0L }) {
            selectedId = null
        }
    }

    Surface(
        shape = MaterialTheme.shapes.medium,
        color = cs.surfaceContainerLow,
        border = BorderStroke(1.dp, cs.outlineVariant.copy(alpha = 0.75f)),
        modifier = modifier
            .fillMaxWidth()
            .testTag("tensor_cache_breakdown_chart")
    ) {
        Column(
            modifier = Modifier.padding(12.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp)
        ) {
            // Header + Mode Toggle (By Model | By Age)
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically
            ) {
                Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(1.dp)) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp)
                    ) {
                        Icon(
                            imageVector = Icons.Outlined.BarChart,
                            contentDescription = null,
                            tint = cs.secondary,
                            modifier = Modifier.size(16.dp)
                        )
                        Text(
                            text = stringResource(R.string.cluster_cache_breakdown_title).uppercase(),
                            style = MaterialTheme.typography.labelSmall,
                            color = cs.secondary,
                            fontWeight = FontWeight.Bold
                        )
                    }
                    Text(
                        text = stringResource(R.string.cluster_cache_breakdown_hint),
                        style = MaterialTheme.typography.labelSmall,
                        color = cs.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                }

                Spacer(Modifier.width(8.dp))

                BreakdownModeToggle(
                    mode = mode,
                    onSelectMode = { next ->
                        if (mode != next) {
                            mode = next
                            selectedId = null
                        }
                    }
                )
            }

            if (!hasAnyShards) {
                BreakdownChartEmptyState()
            } else {
                val maxMb = entries.maxOfOrNull { it.sizeMb }?.coerceAtLeast(0.01f) ?: 1f

                // Recharts-inspired Plot Well with Dashed Cartesian Gridlines & Horizontal Bars
                Surface(
                    shape = MaterialTheme.shapes.small,
                    color = cs.surfaceContainerLowest,
                    border = BorderStroke(1.dp, cs.outlineVariant.copy(alpha = 0.6f)),
                    modifier = Modifier.fillMaxWidth()
                ) {
                    Column(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 10.dp, vertical = 10.dp),
                        verticalArrangement = Arrangement.spacedBy(4.dp)
                    ) {
                        Box(modifier = Modifier.fillMaxWidth()) {
                            // Dashed Cartesian vertical gridlines + left/bottom axis strokes
                            val gridColor = cs.outlineVariant.copy(alpha = 0.45f)
                            val axisColor = cs.outlineVariant.copy(alpha = 0.8f)
                            Canvas(modifier = Modifier.matchParentSize()) {
                                val dash = PathEffect.dashPathEffect(floatArrayOf(6f, 6f), 0f)
                                val fractions = listOf(0.25f, 0.5f, 0.75f, 1f)
                                for (f in fractions) {
                                    val x = size.width * f
                                    drawLine(
                                        color = gridColor,
                                        start = Offset(x, 0f),
                                        end = Offset(x, size.height),
                                        strokeWidth = 1f,
                                        pathEffect = dash
                                    )
                                }
                                drawLine(
                                    color = axisColor,
                                    start = Offset(0f, 0f),
                                    end = Offset(0f, size.height),
                                    strokeWidth = 1.5f
                                )
                                drawLine(
                                    color = axisColor,
                                    start = Offset(0f, size.height),
                                    end = Offset(size.width, size.height),
                                    strokeWidth = 1.5f
                                )
                            }

                            Column(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(vertical = 4.dp),
                                verticalArrangement = Arrangement.spacedBy(4.dp)
                            ) {
                                entries.forEach { entry ->
                                    val isSelected = selectedEntry?.id == entry.id
                                    val isDimmed = selectedEntry != null && !isSelected
                                    HorizontalRankedBarRow(
                                        entry = entry,
                                        maxScaleMb = maxMb,
                                        isSelected = isSelected,
                                        isDimmed = isDimmed,
                                        onClick = {
                                            if (entry.bytes > 0L) {
                                                selectedId = if (selectedId == entry.id) null else entry.id
                                            }
                                        }
                                    )
                                }
                            }
                        }

                        // Scaled X-Axis MB Ticks
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(top = 2.dp),
                            horizontalArrangement = Arrangement.SpaceBetween
                        ) {
                            Text(
                                text = "0 MB",
                                style = MaterialTheme.typography.labelSmall,
                                color = cs.onSurfaceVariant
                            )
                            Text(
                                text = formatSizeMb(maxMb / 2f),
                                style = MaterialTheme.typography.labelSmall,
                                color = cs.onSurfaceVariant
                            )
                            Text(
                                text = formatSizeMb(maxMb),
                                style = MaterialTheme.typography.labelSmall,
                                color = cs.onSurfaceVariant
                            )
                        }
                    }
                }

                // Recharts-inspired Floating Interactive Tooltip Card
                AnimatedVisibility(
                    visible = selectedEntry != null,
                    enter = fadeIn() + expandVertically(),
                    exit = fadeOut() + shrinkVertically()
                ) {
                    selectedEntry?.let { active ->
                        BreakdownTooltipCard(
                            entry = active,
                            onDismiss = { selectedId = null },
                            onQuickEvict = {
                                selectedId = null
                                active.modelKey?.let(onEvictModel)
                                active.ageBucket?.let(onEvictAgeBucket)
                            },
                            onUnpin = {
                                active.modelKey?.let(onTogglePinModel)
                            }
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun BreakdownModeToggle(
    mode: BreakdownChartMode,
    onSelectMode: (BreakdownChartMode) -> Unit
) {
    val cs = MaterialTheme.colorScheme
    Surface(
        shape = RoundedCornerShape(10.dp),
        color = cs.surfaceContainerLowest,
        border = BorderStroke(1.dp, cs.outlineVariant.copy(alpha = 0.7f))
    ) {
        Row(
            modifier = Modifier.padding(2.dp),
            horizontalArrangement = Arrangement.spacedBy(2.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            ModePillButton(
                label = stringResource(R.string.cluster_cache_breakdown_by_model),
                selected = mode == BreakdownChartMode.BY_MODEL,
                onClick = { onSelectMode(BreakdownChartMode.BY_MODEL) },
                modifier = Modifier.testTag("breakdown_mode_model")
            )
            ModePillButton(
                label = stringResource(R.string.cluster_cache_breakdown_by_age),
                selected = mode == BreakdownChartMode.BY_AGE,
                onClick = { onSelectMode(BreakdownChartMode.BY_AGE) },
                modifier = Modifier.testTag("breakdown_mode_age")
            )
        }
    }
}

@Composable
private fun ModePillButton(
    label: String,
    selected: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier
) {
    val cs = MaterialTheme.colorScheme
    Surface(
        shape = RoundedCornerShape(8.dp),
        color = if (selected) cs.secondaryContainer else Color.Transparent,
        onClick = onClick,
        modifier = modifier.minimumInteractiveComponentSize()
    ) {
        Box(
            modifier = Modifier.padding(horizontal = 10.dp, vertical = 6.dp),
            contentAlignment = Alignment.Center
        ) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelSmall,
                fontWeight = if (selected) FontWeight.Bold else FontWeight.Medium,
                color = if (selected) cs.onSecondaryContainer else cs.onSurfaceVariant,
                maxLines = 1
            )
        }
    }
}

@Composable
private fun HorizontalRankedBarRow(
    entry: BreakdownBarEntry,
    maxScaleMb: Float,
    isSelected: Boolean,
    isDimmed: Boolean,
    onClick: () -> Unit
) {
    val cs = MaterialTheme.colorScheme
    val rawFraction = if (entry.bytes > 0L && maxScaleMb > 0f) {
        (entry.sizeMb / maxScaleMb).coerceIn(0.03f, 1f)
    } else 0f
    val animatedFraction by animateFloatAsState(
        targetValue = rawFraction,
        animationSpec = spring(stiffness = Spring.StiffnessMediumLow),
        label = "breakdown_bar_width"
    )

    val rowBg = if (isSelected) entry.accent.copy(alpha = 0.14f) else Color.Transparent
    val rowAlpha = when {
        entry.bytes == 0L -> 0.45f
        isDimmed -> 0.6f
        else -> 1f
    }

    Row(
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 48.dp)
            .clip(RoundedCornerShape(8.dp))
            .background(rowBg)
            .clickable(enabled = entry.bytes > 0L, onClick = onClick)
            .padding(horizontal = 8.dp, vertical = 6.dp)
            .alpha(rowAlpha)
            .testTag(entry.rowTestTag),
        verticalAlignment = Alignment.CenterVertically
    ) {
        Column(
            modifier = Modifier.fillMaxWidth(),
            verticalArrangement = Arrangement.spacedBy(5.dp)
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    modifier = Modifier.weight(1f)
                ) {
                    Box(
                        modifier = Modifier
                            .size(8.dp)
                            .clip(CircleShape)
                            .background(entry.accent)
                    )
                    Text(
                        text = entry.title,
                        style = MaterialTheme.typography.labelMedium,
                        fontWeight = if (isSelected) FontWeight.Bold else FontWeight.SemiBold,
                        color = cs.onSurface,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f, fill = false)
                    )
                    entry.badgeText?.let { badge ->
                        Surface(
                            shape = RoundedCornerShape(4.dp),
                            color = entry.accent.copy(alpha = 0.16f)
                        ) {
                            Text(
                                text = badge,
                                style = MaterialTheme.typography.labelSmall,
                                color = entry.accent,
                                maxLines = 1,
                                modifier = Modifier.padding(horizontal = 5.dp, vertical = 1.dp)
                            )
                        }
                    }
                }

                Spacer(Modifier.width(8.dp))

                Text(
                    text = if (entry.bytes > 0L) {
                        "${formatSizeMb(entry.sizeMb)} (${entry.sharePct.roundToInt()}%)"
                    } else "0 MB",
                    style = MaterialTheme.typography.labelSmall,
                    fontWeight = FontWeight.Bold,
                    color = if (entry.bytes > 0L) entry.accent else cs.onSurfaceVariant,
                    maxLines = 1
                )
            }

            // Horizontal Bar Track + Animated Gradient Fill
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(10.dp)
                    .clip(RoundedCornerShape(5.dp))
                    .background(cs.surfaceContainerHigh.copy(alpha = 0.7f))
            ) {
                if (animatedFraction > 0.005f) {
                    Box(
                        modifier = Modifier
                            .fillMaxWidth(animatedFraction)
                            .fillMaxHeight()
                            .clip(RoundedCornerShape(topEnd = 5.dp, bottomEnd = 5.dp))
                            .background(
                                Brush.horizontalGradient(
                                    colors = listOf(
                                        entry.accent.copy(alpha = 0.72f),
                                        entry.accent
                                    )
                                )
                            )
                    )
                }
            }
        }
    }
}

@Composable
private fun BreakdownTooltipCard(
    entry: BreakdownBarEntry,
    onDismiss: () -> Unit,
    onQuickEvict: () -> Unit,
    onUnpin: () -> Unit
) {
    val cs = MaterialTheme.colorScheme
    Surface(
        shape = MaterialTheme.shapes.small,
        color = cs.surfaceContainerHigh,
        border = BorderStroke(1.dp, entry.accent.copy(alpha = 0.6f)),
        tonalElevation = 4.dp,
        modifier = Modifier
            .fillMaxWidth()
            .testTag("breakdown_tooltip_card")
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
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier.weight(1f)
                ) {
                    Box(
                        modifier = Modifier
                            .size(10.dp)
                            .clip(CircleShape)
                            .background(entry.accent)
                    )
                    Column(modifier = Modifier.weight(1f)) {
                        Text(
                            text = entry.title,
                            style = MaterialTheme.typography.titleSmall,
                            fontWeight = FontWeight.Bold,
                            color = cs.onSurface,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis
                        )
                        Text(
                            text = entry.subtitle,
                            style = MaterialTheme.typography.labelSmall,
                            color = cs.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis
                        )
                    }
                }
                IconButton(
                    onClick = onDismiss,
                    modifier = Modifier
                        .minimumInteractiveComponentSize()
                        .testTag("breakdown_tooltip_close_button")
                ) {
                    Icon(
                        imageVector = Icons.Outlined.Close,
                        contentDescription = stringResource(R.string.btn_close),
                        tint = cs.onSurfaceVariant,
                        modifier = Modifier.size(18.dp)
                    )
                }
            }

            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp)
            ) {
                TooltipMetricChip("SIZE", formatSizeMb(entry.sizeMb), entry.accent, Modifier.weight(1f))
                TooltipMetricChip("SHARE", "${entry.sharePct.roundToInt()}%", cs.secondary, Modifier.weight(1f))
                TooltipMetricChip("SHARDS", "${entry.shardCount}", cs.onSurface, Modifier.weight(1f))
            }

            Text(
                text = entry.detailLine,
                style = MaterialTheme.typography.bodySmall,
                color = cs.onSurfaceVariant,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis
            )

            entry.protectionNote?.let { note ->
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp)
                ) {
                    Icon(
                        imageVector = Icons.Outlined.Lock,
                        contentDescription = null,
                        tint = cs.tertiary,
                        modifier = Modifier.size(14.dp)
                    )
                    Text(
                        text = note,
                        style = MaterialTheme.typography.labelSmall,
                        color = cs.tertiary
                    )
                }
            }

            HorizontalDivider(color = cs.outlineVariant.copy(alpha = 0.5f))

            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.End,
                verticalAlignment = Alignment.CenterVertically
            ) {
                if (entry.canUnpin) {
                    OutlinedButton(
                        onClick = onUnpin,
                        contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                        modifier = Modifier
                            .minimumInteractiveComponentSize()
                            .testTag("breakdown_tooltip_unpin_button")
                    ) {
                        Icon(
                            imageVector = Icons.Outlined.PushPin,
                            contentDescription = null,
                            tint = cs.secondary,
                            modifier = Modifier.size(15.dp)
                        )
                        Spacer(Modifier.width(5.dp))
                        Text(
                            text = stringResource(R.string.cluster_cache_unpin_model),
                            style = MaterialTheme.typography.labelMedium,
                            color = cs.secondary
                        )
                    }
                }
                if (entry.canQuickEvict) {
                    FilledTonalButton(
                        onClick = onQuickEvict,
                        colors = ButtonDefaults.filledTonalButtonColors(
                            containerColor = cs.errorContainer.copy(alpha = 0.75f),
                            contentColor = cs.onErrorContainer
                        ),
                        contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                        modifier = Modifier
                            .minimumInteractiveComponentSize()
                            .testTag("breakdown_tooltip_evict_button")
                    ) {
                        Icon(
                            imageVector = Icons.Outlined.DeleteOutline,
                            contentDescription = null,
                            modifier = Modifier.size(16.dp)
                        )
                        Spacer(Modifier.width(5.dp))
                        Text(
                            text = entry.quickEvictLabel,
                            style = MaterialTheme.typography.labelMedium,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun TooltipMetricChip(
    label: String,
    value: String,
    accent: Color,
    modifier: Modifier = Modifier
) {
    val cs = MaterialTheme.colorScheme
    Surface(
        shape = RoundedCornerShape(8.dp),
        color = cs.surfaceContainerLowest,
        border = BorderStroke(1.dp, cs.outlineVariant.copy(alpha = 0.55f)),
        modifier = modifier
    ) {
        Column(
            modifier = Modifier.padding(horizontal = 8.dp, vertical = 6.dp),
            verticalArrangement = Arrangement.spacedBy(1.dp)
        ) {
            Text(text = label, style = MaterialTheme.typography.labelSmall, color = cs.onSurfaceVariant)
            Text(
                text = value,
                style = MaterialTheme.typography.labelLarge,
                fontWeight = FontWeight.Bold,
                color = accent,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )
        }
    }
}

@Composable
private fun BreakdownChartEmptyState() {
    val cs = MaterialTheme.colorScheme
    Surface(
        shape = MaterialTheme.shapes.small,
        color = cs.surfaceContainerLowest,
        border = BorderStroke(1.dp, cs.outlineVariant.copy(alpha = 0.6f)),
        modifier = Modifier
            .fillMaxWidth()
            .testTag("breakdown_empty_state")
    ) {
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(84.dp)
                .padding(12.dp),
            contentAlignment = Alignment.Center
        ) {
            val gridColor = cs.outlineVariant.copy(alpha = 0.35f)
            Canvas(modifier = Modifier.fillMaxSize()) {
                val dash = PathEffect.dashPathEffect(floatArrayOf(6f, 6f), 0f)
                listOf(0.25f, 0.5f, 0.75f).forEach { f ->
                    drawLine(
                        color = gridColor,
                        start = Offset(size.width * f, 0f),
                        end = Offset(size.width * f, size.height),
                        strokeWidth = 1f,
                        pathEffect = dash
                    )
                }
            }
            Text(
                text = stringResource(R.string.cluster_cache_breakdown_empty),
                style = MaterialTheme.typography.bodySmall,
                color = cs.onSurfaceVariant
            )
        }
    }
}
