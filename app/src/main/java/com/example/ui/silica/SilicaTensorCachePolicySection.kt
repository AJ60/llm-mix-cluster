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
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.AutoDelete
import androidx.compose.material.icons.outlined.PlayArrow
import androidx.compose.material.icons.outlined.Schedule
import androidx.compose.material.icons.outlined.SdStorage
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
import androidx.compose.ui.unit.dp
import com.example.R
import kotlin.math.roundToInt

private val CAP_PRESET_MB = listOf(512, 1024, 2048, 4096, 8192)
private val LOW_FLASH_PRESET_MB = listOf(250, 500, 1024, 2048)
private val MAX_AGE_PRESET_HOURS = listOf(24, 72, 168, 336, 720)

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun CacheBudgetAndPolicyCard(
    storageCapMb: Int,
    autoEvictEnabled: Boolean,
    lowFlashAutoEvictEnabled: Boolean,
    lowFlashThresholdMb: Int,
    maxAgeAutoEvictEnabled: Boolean,
    maxAgeHours: Int,
    cacheEnabled: Boolean,
    onSetCapMb: (Int) -> Unit,
    onToggleAutoEvict: (Boolean) -> Unit,
    onToggleLowFlashAutoEvict: (Boolean) -> Unit,
    onSetLowFlashThresholdMb: (Int) -> Unit,
    onToggleMaxAgeAutoEvict: (Boolean) -> Unit,
    onSetMaxAgeHours: (Int) -> Unit,
    onRunPolicyNow: () -> Unit
) {
    val cs = MaterialTheme.colorScheme
    var showCapControls by remember { mutableStateOf(false) }
    var sliderCapMb by remember(storageCapMb) { mutableFloatStateOf(storageCapMb.toFloat()) }

    LaunchedEffect(storageCapMb) {
        sliderCapMb = storageCapMb.toFloat()
    }

    val rulesInteractive = cacheEnabled && autoEvictEnabled

    Surface(
        shape = MaterialTheme.shapes.medium,
        color = cs.surfaceContainerLow,
        border = BorderStroke(1.dp, cs.outlineVariant.copy(alpha = 0.75f)),
        modifier = Modifier
            .fillMaxWidth()
            .testTag("tensor_cache_settings_section")
    ) {
        Column(modifier = Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Text(
                text = stringResource(R.string.cluster_cache_settings_title).uppercase(),
                style = MaterialTheme.typography.labelSmall,
                color = cs.secondary
            )

            // 1. Storage Cap Budget Header + Expandable Slider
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
                            FilterChip(
                                selected = storageCapMb == preset,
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

            // 2. Master Automated LRU Eviction Toggle Row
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
                        tint = if (rulesInteractive) cs.primary else cs.onSurfaceVariant,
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

            // 3. Auto-Evict Trigger Rules (Low Storage Threshold + Max Cache Age Limit)
            AnimatedVisibility(
                visible = autoEvictEnabled,
                enter = fadeIn() + expandVertically(),
                exit = fadeOut() + shrinkVertically()
            ) {
                Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    HorizontalDivider(color = cs.outlineVariant.copy(alpha = 0.45f))

                    // 3a. Low Device Storage Threshold Rule
                    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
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
                                    imageVector = Icons.Outlined.SdStorage,
                                    contentDescription = null,
                                    tint = if (rulesInteractive && lowFlashAutoEvictEnabled) cs.tertiary else cs.onSurfaceVariant,
                                    modifier = Modifier.size(16.dp)
                                )
                                Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(1.dp)) {
                                    Text(
                                        text = stringResource(R.string.cluster_cache_low_flash_label),
                                        style = MaterialTheme.typography.labelLarge,
                                        color = cs.onSurface
                                    )
                                    Text(
                                        text = if (lowFlashAutoEvictEnabled) {
                                            "Auto-evict when free flash < ${formatCacheCapMb(lowFlashThresholdMb)}"
                                        } else {
                                            stringResource(R.string.cluster_cache_low_flash_desc)
                                        },
                                        style = MaterialTheme.typography.labelSmall,
                                        color = cs.onSurfaceVariant
                                    )
                                }
                            }
                            Switch(
                                checked = lowFlashAutoEvictEnabled,
                                onCheckedChange = onToggleLowFlashAutoEvict,
                                enabled = rulesInteractive,
                                colors = SwitchDefaults.colors(
                                    checkedThumbColor = cs.onTertiary,
                                    checkedTrackColor = cs.tertiary
                                ),
                                modifier = Modifier
                                    .minimumInteractiveComponentSize()
                                    .testTag("tensor_cache_low_flash_switch")
                            )
                        }

                        AnimatedVisibility(
                            visible = lowFlashAutoEvictEnabled,
                            enter = fadeIn() + expandVertically(),
                            exit = fadeOut() + shrinkVertically()
                        ) {
                            FlowRow(
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                                verticalArrangement = Arrangement.spacedBy(4.dp)
                            ) {
                                LOW_FLASH_PRESET_MB.forEach { presetMb ->
                                    FilterChip(
                                        selected = lowFlashThresholdMb == presetMb,
                                        enabled = rulesInteractive,
                                        onClick = { onSetLowFlashThresholdMb(presetMb) },
                                        label = {
                                            Text(
                                                text = "< ${formatCacheCapMb(presetMb)}",
                                                style = MaterialTheme.typography.labelSmall
                                            )
                                        },
                                        colors = FilterChipDefaults.filterChipColors(
                                            selectedContainerColor = cs.tertiaryContainer,
                                            selectedLabelColor = cs.onTertiaryContainer
                                        ),
                                        modifier = Modifier.testTag("tensor_cache_low_flash_preset_$presetMb")
                                    )
                                }
                            }
                        }
                    }

                    HorizontalDivider(color = cs.outlineVariant.copy(alpha = 0.45f))

                    // 3b. Max Cache Age Limit Rule
                    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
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
                                    imageVector = Icons.Outlined.Schedule,
                                    contentDescription = null,
                                    tint = if (rulesInteractive && maxAgeAutoEvictEnabled) cs.secondary else cs.onSurfaceVariant,
                                    modifier = Modifier.size(16.dp)
                                )
                                Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(1.dp)) {
                                    Text(
                                        text = stringResource(R.string.cluster_cache_max_age_label),
                                        style = MaterialTheme.typography.labelLarge,
                                        color = cs.onSurface
                                    )
                                    Text(
                                        text = if (maxAgeAutoEvictEnabled) {
                                            "Auto-evict shards unused for > ${formatCacheAgeHours(maxAgeHours)}"
                                        } else {
                                            stringResource(R.string.cluster_cache_max_age_desc)
                                        },
                                        style = MaterialTheme.typography.labelSmall,
                                        color = cs.onSurfaceVariant
                                    )
                                }
                            }
                            Switch(
                                checked = maxAgeAutoEvictEnabled,
                                onCheckedChange = onToggleMaxAgeAutoEvict,
                                enabled = rulesInteractive,
                                colors = SwitchDefaults.colors(
                                    checkedThumbColor = cs.onSecondary,
                                    checkedTrackColor = cs.secondary
                                ),
                                modifier = Modifier
                                    .minimumInteractiveComponentSize()
                                    .testTag("tensor_cache_max_age_switch")
                            )
                        }

                        AnimatedVisibility(
                            visible = maxAgeAutoEvictEnabled,
                            enter = fadeIn() + expandVertically(),
                            exit = fadeOut() + shrinkVertically()
                        ) {
                            FlowRow(
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                                verticalArrangement = Arrangement.spacedBy(4.dp)
                            ) {
                                MAX_AGE_PRESET_HOURS.forEach { presetHours ->
                                    FilterChip(
                                        selected = maxAgeHours == presetHours,
                                        enabled = rulesInteractive,
                                        onClick = { onSetMaxAgeHours(presetHours) },
                                        label = {
                                            Text(
                                                text = formatCacheAgeHours(presetHours),
                                                style = MaterialTheme.typography.labelSmall
                                            )
                                        },
                                        colors = FilterChipDefaults.filterChipColors(
                                            selectedContainerColor = cs.secondaryContainer,
                                            selectedLabelColor = cs.onSecondaryContainer
                                        ),
                                        modifier = Modifier.testTag("tensor_cache_max_age_preset_$presetHours")
                                    )
                                }
                            }
                        }
                    }
                }
            }

            HorizontalDivider(color = cs.outlineVariant.copy(alpha = 0.45f))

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

internal fun formatCacheCapMb(capMb: Int): String {
    return if (capMb >= 1024 && capMb % 1024 == 0) {
        "${capMb / 1024} GB"
    } else if (capMb >= 1024) {
        "${"%.1f".format(capMb / 1024f)} GB"
    } else {
        "$capMb MB"
    }
}

internal fun formatCacheAgeHours(hours: Int): String {
    return when {
        hours >= 24 && hours % 24 == 0 -> "${hours / 24}d"
        else -> "${hours}h"
    }
}
