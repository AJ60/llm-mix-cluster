package com.example.ui.silica

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.AutoDelete
import androidx.compose.material.icons.outlined.ExpandLess
import androidx.compose.material.icons.outlined.ExpandMore
import androidx.compose.material.icons.outlined.History
import androidx.compose.material.icons.outlined.PlayArrow
import androidx.compose.material.icons.outlined.Tune
import androidx.compose.material3.FilterChip
import androidx.compose.material3.FilterChipDefaults
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.minimumInteractiveComponentSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.example.R
import com.example.service.CacheEvictionEvent
import com.example.service.EvictionTrigger
import kotlin.math.roundToInt

private val CAP_PRESET_MB = listOf(512, 1024, 2048, 4096, 8192)

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun CacheBudgetAndPolicyCard(
    storageCapMb: Int,
    autoEvictEnabled: Boolean,
    cacheEnabled: Boolean,
    onSetCapMb: (Int) -> Unit,
    onToggleAutoEvict: (Boolean) -> Unit,
    onRunPolicyNow: () -> Unit
) {
    val cs = MaterialTheme.colorScheme
    var showCapControls by remember { mutableStateOf(false) }
    var sliderCapMb by remember(storageCapMb) { mutableFloatStateOf(storageCapMb.toFloat()) }

    LaunchedEffect(storageCapMb) {
        sliderCapMb = storageCapMb.toFloat()
    }

    Surface(
        shape = MaterialTheme.shapes.medium,
        color = cs.surfaceContainerLow,
        border = BorderStroke(1.dp, cs.outlineVariant.copy(alpha = 0.75f)),
        modifier = Modifier.fillMaxWidth()
    ) {
        Column(modifier = Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            // Storage Cap Budget Header + Expandable Slider
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    Icon(
                        imageVector = Icons.Outlined.Tune,
                        contentDescription = null,
                        tint = cs.secondary,
                        modifier = Modifier.size(16.dp)
                    )
                    Text(
                        text = stringResource(R.string.cluster_cache_cap_label),
                        style = MaterialTheme.typography.labelLarge,
                        color = cs.onSurface
                    )
                }
                TextButton(
                    onClick = { showCapControls = !showCapControls },
                    contentPadding = PaddingValues(horizontal = 8.dp, vertical = 2.dp),
                    modifier = Modifier
                        .minimumInteractiveComponentSize()
                        .testTag("tensor_cache_cap_toggle_button")
                ) {
                    Text(
                        text = if (showCapControls) "Done" else formatCacheCapMb(storageCapMb),
                        style = MaterialTheme.typography.labelMedium,
                        color = cs.secondary
                    )
                }
            }

            AnimatedVisibility(
                visible = showCapControls,
                enter = fadeIn() + expandVertically(),
                exit = fadeOut() + shrinkVertically()
            ) {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Slider(
                        value = sliderCapMb,
                        onValueChange = { raw ->
                            val snapped = ((raw / 256f).roundToInt() * 256).coerceIn(256, 8192)
                            sliderCapMb = snapped.toFloat()
                        },
                        onValueChangeFinished = {
                            onSetCapMb(sliderCapMb.roundToInt())
                        },
                        valueRange = 256f..8192f,
                        steps = 30,
                        colors = SliderDefaults.colors(
                            thumbColor = cs.primary,
                            activeTrackColor = cs.primary,
                            inactiveTrackColor = cs.surfaceContainerHigh
                        ),
                        modifier = Modifier
                            .fillMaxWidth()
                            .testTag("tensor_cache_cap_slider")
                    )
                    FlowRow(
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        verticalArrangement = Arrangement.spacedBy(4.dp)
                    ) {
                        CAP_PRESET_MB.forEach { preset ->
                            val selected = storageCapMb == preset
                            FilterChip(
                                selected = selected,
                                onClick = {
                                    sliderCapMb = preset.toFloat()
                                    onSetCapMb(preset)
                                },
                                label = {
                                    Text(
                                        text = formatCacheCapMb(preset),
                                        style = MaterialTheme.typography.labelSmall
                                    )
                                },
                                colors = FilterChipDefaults.filterChipColors(
                                    selectedContainerColor = cs.primaryContainer,
                                    selectedLabelColor = cs.onPrimaryContainer
                                ),
                                modifier = Modifier.testTag("tensor_cache_cap_preset_$preset")
                            )
                        }
                    }
                }
            }

            HorizontalDivider(color = cs.outlineVariant.copy(alpha = 0.55f))

            // Automated LRU Eviction Toggle Row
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
                    Icon(
                        imageVector = Icons.Outlined.AutoDelete,
                        contentDescription = null,
                        tint = if (autoEvictEnabled && cacheEnabled) cs.primary else cs.onSurfaceVariant,
                        modifier = Modifier.size(16.dp)
                    )
                    Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(1.dp)) {
                        Text(
                            text = stringResource(R.string.cluster_cache_auto_evict_label),
                            style = MaterialTheme.typography.labelLarge,
                            color = cs.onSurface
                        )
                        Text(
                            text = stringResource(R.string.cluster_cache_auto_evict_desc),
                            style = MaterialTheme.typography.labelSmall,
                            color = cs.onSurfaceVariant
                        )
                    }
                }

                Switch(
                    checked = autoEvictEnabled,
                    onCheckedChange = onToggleAutoEvict,
                    enabled = cacheEnabled,
                    colors = SwitchDefaults.colors(
                        checkedThumbColor = cs.onPrimary,
                        checkedTrackColor = cs.primary
                    ),
                    modifier = Modifier
                        .minimumInteractiveComponentSize()
                        .testTag("tensor_cache_auto_evict_switch")
                )
            }

            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically
            ) {
                Text(
                    text = "Active & pinned models stay shielded",
                    style = MaterialTheme.typography.labelSmall,
                    color = cs.onSurfaceVariant
                )
                TextButton(
                    onClick = onRunPolicyNow,
                    contentPadding = PaddingValues(horizontal = 8.dp, vertical = 2.dp),
                    modifier = Modifier
                        .minimumInteractiveComponentSize()
                        .testTag("run_cache_policy_button")
                ) {
                    Icon(
                        imageVector = Icons.Outlined.PlayArrow,
                        contentDescription = null,
                        tint = cs.secondary,
                        modifier = Modifier.size(15.dp)
                    )
                    Spacer(Modifier.width(3.dp))
                    Text(
                        text = stringResource(R.string.cluster_cache_run_policy),
                        style = MaterialTheme.typography.labelMedium,
                        color = cs.secondary
                    )
                }
            }
        }
    }
}

@Composable
internal fun EvictionActivityLogCard(
    events: List<CacheEvictionEvent>
) {
    val cs = MaterialTheme.colorScheme
    var expanded by remember { mutableStateOf(false) }

    Surface(
        shape = MaterialTheme.shapes.medium,
        color = cs.surfaceContainerLow,
        border = BorderStroke(1.dp, cs.outlineVariant.copy(alpha = 0.75f)),
        modifier = Modifier
            .fillMaxWidth()
            .testTag("tensor_cache_eviction_log_card")
    ) {
        Column(modifier = Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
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
                    Icon(
                        imageVector = Icons.Outlined.History,
                        contentDescription = null,
                        tint = cs.secondary,
                        modifier = Modifier.size(16.dp)
                    )
                    Column(modifier = Modifier.weight(1f)) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(6.dp)
                        ) {
                            Text(
                                text = stringResource(R.string.cluster_cache_eviction_log_title),
                                style = MaterialTheme.typography.labelLarge,
                                color = cs.onSurface
                            )
                            Surface(
                                shape = RoundedCornerShape(6.dp),
                                color = cs.surfaceContainerHigh
                            ) {
                                Text(
                                    text = "${events.size}",
                                    style = MaterialTheme.typography.labelSmall,
                                    color = cs.onSurfaceVariant,
                                    modifier = Modifier.padding(horizontal = 6.dp, vertical = 1.dp)
                                )
                            }
                        }
                        Text(
                            text = events.firstOrNull()?.summary
                                ?: stringResource(R.string.cluster_cache_eviction_log_empty),
                            style = MaterialTheme.typography.labelSmall,
                            color = cs.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis
                        )
                    }
                }

                if (events.isNotEmpty()) {
                    TextButton(
                        onClick = { expanded = !expanded },
                        contentPadding = PaddingValues(horizontal = 6.dp, vertical = 2.dp),
                        modifier = Modifier
                            .minimumInteractiveComponentSize()
                            .testTag("toggle_eviction_log_button")
                    ) {
                        Text(
                            text = if (expanded) "Hide" else "Log",
                            style = MaterialTheme.typography.labelSmall,
                            color = cs.secondary
                        )
                        Icon(
                            imageVector = if (expanded) Icons.Outlined.ExpandLess else Icons.Outlined.ExpandMore,
                            contentDescription = null,
                            tint = cs.secondary,
                            modifier = Modifier.size(16.dp)
                        )
                    }
                }
            }

            AnimatedVisibility(
                visible = expanded && events.isNotEmpty(),
                enter = fadeIn() + expandVertically(),
                exit = fadeOut() + shrinkVertically()
            ) {
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    HorizontalDivider(color = cs.outlineVariant.copy(alpha = 0.5f))
                    events.take(8).forEach { event ->
                        EvictionEventRow(event = event)
                    }
                }
            }
        }
    }
}

@Composable
private fun EvictionEventRow(event: CacheEvictionEvent) {
    val cs = MaterialTheme.colorScheme
    val triggerTint = when (event.trigger) {
        EvictionTrigger.LOW_FLASH -> cs.tertiary
        EvictionTrigger.CLEAR_UNPINNED -> cs.tertiary
        EvictionTrigger.CAP_CHANGED -> cs.secondary
        EvictionTrigger.SHARD_WRITE -> cs.primary
        EvictionTrigger.PERIODIC_CHECK -> cs.secondary
        EvictionTrigger.MANUAL_POLICY -> cs.primary
    }

    Surface(
        shape = MaterialTheme.shapes.extraSmall,
        color = cs.surfaceContainerLowest,
        border = BorderStroke(1.dp, cs.outlineVariant.copy(alpha = 0.55f)),
        modifier = Modifier.fillMaxWidth()
    ) {
        Column(
            modifier = Modifier.padding(horizontal = 10.dp, vertical = 7.dp),
            verticalArrangement = Arrangement.spacedBy(3.dp)
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically
            ) {
                Surface(
                    shape = RoundedCornerShape(5.dp),
                    color = triggerTint.copy(alpha = 0.14f)
                ) {
                    Text(
                        text = event.trigger.label,
                        style = MaterialTheme.typography.labelSmall,
                        color = triggerTint,
                        fontWeight = FontWeight.Medium,
                        modifier = Modifier.padding(horizontal = 6.dp, vertical = 2.dp)
                    )
                }
                Text(
                    text = formatRelativeTime(event.timestampMs),
                    style = MaterialTheme.typography.labelSmall,
                    color = cs.onSurfaceVariant
                )
            }
            Text(
                text = event.summary,
                style = MaterialTheme.typography.bodySmall,
                color = cs.onSurface
            )
            if (event.affectedModels.isNotEmpty()) {
                Text(
                    text = "Models: ${event.affectedModels.joinToString(", ")}",
                    style = MaterialTheme.typography.labelSmall,
                    color = cs.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
            }
        }
    }
}

internal fun formatCacheCapMb(capMb: Int): String {
    return if (capMb >= 1024 && capMb % 1024 == 0) {
        "${capMb / 1024} GB"
    } else if (capMb >= 1024) {
        "${"%.1f".format(capMb / 1024f)} GB"
    } else {
        "$capMb MB"
    }
}

internal fun formatRelativeTime(timestampMs: Long): String {
    if (timestampMs <= 0L) return "recently"
    val deltaSec = ((System.currentTimeMillis() - timestampMs) / 1000L).coerceAtLeast(0L)
    return when {
        deltaSec < 45L -> "just now"
        deltaSec < 3600L -> "${deltaSec / 60L}m ago"
        deltaSec < 86_400L -> "${deltaSec / 3600L}h ago"
        else -> "${deltaSec / 86_400L}d ago"
    }
}
