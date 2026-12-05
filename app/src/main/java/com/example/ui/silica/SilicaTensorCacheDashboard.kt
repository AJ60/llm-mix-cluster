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
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.PushPin
import androidx.compose.material.icons.outlined.AutoDelete
import androidx.compose.material.icons.outlined.CheckCircle
import androidx.compose.material.icons.outlined.CleaningServices
import androidx.compose.material.icons.outlined.DeleteOutline
import androidx.compose.material.icons.outlined.DeleteSweep
import androidx.compose.material.icons.outlined.Memory
import androidx.compose.material.icons.outlined.PushPin
import androidx.compose.material.icons.outlined.Refresh
import androidx.compose.material.icons.outlined.Storage
import androidx.compose.material.icons.outlined.VerifiedUser
import androidx.compose.material.icons.outlined.WarningAmber
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.minimumInteractiveComponentSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.example.R
import com.example.service.CacheAgeBucket
import com.example.service.CacheAlertLevel
import com.example.service.CacheIntegrityReport
import com.example.service.CachedModelUsage
import com.example.service.TensorCacheStats
import com.example.ui.theme.ClusterColors
import kotlin.math.roundToInt

@Composable
fun SilicaTensorCacheDashboard(
    cacheStats: TensorCacheStats,
    cacheEnabled: Boolean,
    storageCapMb: Int,
    autoEvictEnabled: Boolean,
    lowFlashAutoEvictEnabled: Boolean,
    lowFlashThresholdMb: Int,
    maxAgeAutoEvictEnabled: Boolean,
    maxAgeHours: Int,
    isVerifying: Boolean,
    isRefreshing: Boolean,
    onToggleCache: (Boolean) -> Unit,
    onSetCapMb: (Int) -> Unit,
    onToggleAutoEvict: (Boolean) -> Unit,
    onToggleLowFlashAutoEvict: (Boolean) -> Unit,
    onSetLowFlashThresholdMb: (Int) -> Unit,
    onToggleMaxAgeAutoEvict: (Boolean) -> Unit,
    onSetMaxAgeHours: (Int) -> Unit,
    onTogglePinModel: (String) -> Unit,
    onRunPolicyNow: () -> Unit,
    onRefresh: () -> Unit,
    onVerifyIntegrity: () -> Unit,
    onPurgeCorrupt: () -> Unit,
    onEvictModel: (String) -> Unit,
    onEvictAgeBucket: (CacheAgeBucket) -> Unit,
    onTrimOldest: () -> Unit,
    onClearUnpinned: () -> Unit,
    onClearAll: () -> Unit,
    modifier: Modifier = Modifier
) {
    val cs = MaterialTheme.colorScheme
    var showClearDialog by remember { mutableStateOf(false) }
    var showClearUnpinnedDialog by remember { mutableStateOf(false) }

    val ringAccent = when {
        !cacheEnabled -> cs.onSurfaceVariant
        cacheStats.alertLevel == CacheAlertLevel.CRITICAL -> cs.error
        cacheStats.alertLevel == CacheAlertLevel.WARNING ||
            cacheStats.alertLevel == CacheAlertLevel.LOW_DEVICE_STORAGE -> cs.tertiary
        else -> cs.primary
    }

    Surface(
        shape = MaterialTheme.shapes.large,
        color = cs.surfaceContainer,
        border = BorderStroke(
            width = 1.dp,
            color = when (cacheStats.alertLevel) {
                CacheAlertLevel.CRITICAL -> cs.error.copy(alpha = 0.55f)
                CacheAlertLevel.WARNING, CacheAlertLevel.LOW_DEVICE_STORAGE -> cs.tertiary.copy(alpha = 0.5f)
                CacheAlertLevel.NORMAL -> cs.outlineVariant
            }
        ),
        modifier = modifier
            .fillMaxWidth()
            .testTag("tensor_cache_dashboard")
    ) {
        Column(
            modifier = Modifier.padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp)
        ) {
            // 1. Header Section: Title, Status, Refresh, Toggle & Clear All Cache Action
            val hasCachedContent = cacheStats.cachedBytes > 0L || cacheStats.layerCount > 0 || cacheStats.models.isNotEmpty()
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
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
                                .size(34.dp)
                                .clip(RoundedCornerShape(10.dp))
                                .background(ringAccent.copy(alpha = 0.14f)),
                            contentAlignment = Alignment.Center
                        ) {
                            Icon(
                                imageVector = Icons.Outlined.Storage,
                                contentDescription = stringResource(R.string.cluster_cache_title),
                                tint = ringAccent,
                                modifier = Modifier.size(19.dp)
                            )
                        }
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = stringResource(R.string.cluster_cache_title),
                                style = MaterialTheme.typography.titleMedium,
                                color = cs.onSurface,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis
                            )
                            Text(
                                text = cacheStats.statusLabel,
                                style = MaterialTheme.typography.labelSmall,
                                color = ringAccent,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis
                            )
                        }
                    }

                    Row(verticalAlignment = Alignment.CenterVertically) {
                        IconButton(
                            onClick = onRefresh,
                            enabled = !isRefreshing,
                            modifier = Modifier
                                .minimumInteractiveComponentSize()
                                .testTag("tensor_cache_refresh_button")
                        ) {
                            if (isRefreshing) {
                                CircularProgressIndicator(
                                    modifier = Modifier.size(18.dp),
                                    strokeWidth = 2.dp,
                                    color = cs.secondary
                                )
                            } else {
                                Icon(
                                    imageVector = Icons.Outlined.Refresh,
                                    contentDescription = stringResource(R.string.cluster_cache_refresh),
                                    tint = cs.secondary
                                )
                            }
                        }
                        Switch(
                            checked = cacheEnabled,
                            onCheckedChange = onToggleCache,
                            colors = SwitchDefaults.colors(
                                checkedThumbColor = cs.onPrimary,
                                checkedTrackColor = cs.primary
                            ),
                            modifier = Modifier
                                .minimumInteractiveComponentSize()
                                .testTag("tensor_cache_switch")
                        )
                    }
                }

                // Header Bulk Evacuation Bar: footprint summary + Clear All Cache button
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text(
                        text = if (hasCachedContent) {
                            "${cacheStats.modelCount} model(s) • ${cacheStats.layerCount} shard(s) • ${formatSizeMb(cacheStats.cachedMb)}"
                        } else {
                            "Flash cache empty"
                        },
                        style = MaterialTheme.typography.labelSmall,
                        color = cs.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f)
                    )
                    Spacer(Modifier.width(8.dp))
                    val clearEnabled = hasCachedContent && !isVerifying && !isRefreshing
                    val clearTint = if (clearEnabled) cs.error else cs.onSurfaceVariant.copy(alpha = 0.5f)
                    OutlinedButton(
                        onClick = { showClearDialog = true },
                        enabled = clearEnabled,
                        border = BorderStroke(
                            1.dp,
                            if (clearEnabled) cs.error.copy(alpha = 0.6f) else cs.outlineVariant
                        ),
                        contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                        modifier = Modifier
                            .minimumInteractiveComponentSize()
                            .testTag("header_clear_all_cache_button")
                    ) {
                        Icon(
                            imageVector = Icons.Outlined.DeleteSweep,
                            contentDescription = null,
                            tint = clearTint,
                            modifier = Modifier.size(16.dp)
                        )
                        Spacer(Modifier.width(6.dp))
                        Text(
                            text = stringResource(R.string.cluster_cache_clear_all_header),
                            style = MaterialTheme.typography.labelMedium,
                            color = clearTint,
                            maxLines = 1
                        )
                    }
                }
            }

            // 2. Primary Visualization: Storage Ring Gauge + Device Flash & Cap Readout
            Surface(
                shape = MaterialTheme.shapes.medium,
                color = cs.surfaceContainerLowest,
                border = BorderStroke(1.dp, cs.outlineVariant.copy(alpha = 0.65f)),
                modifier = Modifier.fillMaxWidth()
            ) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(14.dp),
                    horizontalArrangement = Arrangement.spacedBy(16.dp),
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    StorageRingGauge(
                        utilizationPct = cacheStats.capUtilizationPct,
                        accentColor = ringAccent,
                        isEnabled = cacheEnabled,
                        modifier = Modifier
                            .size(104.dp)
                            .testTag("tensor_cache_ring_gauge")
                    )

                    Column(
                        modifier = Modifier.weight(1f),
                        verticalArrangement = Arrangement.spacedBy(8.dp)
                    ) {
                        Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                            Text(
                                text = "CACHE FOOTPRINT",
                                style = MaterialTheme.typography.labelSmall,
                                color = cs.onSurfaceVariant
                            )
                            Text(
                                text = "${formatSizeMb(cacheStats.cachedMb)} / ${formatCacheCapMb(storageCapMb)}",
                                style = MaterialTheme.typography.titleSmall,
                                fontWeight = FontWeight.Bold,
                                color = cs.onSurface
                            )
                            val headroomMb = storageCapMb - cacheStats.cachedMb
                            Text(
                                text = if (headroomMb >= 0f) {
                                    "${formatSizeMb(headroomMb)} cap headroom"
                                } else {
                                    "Over budget by ${formatSizeMb(-headroomMb)}"
                                },
                                style = MaterialTheme.typography.labelSmall,
                                color = if (headroomMb >= 0f) cs.onSurfaceVariant else cs.error
                            )
                        }

                        // Real Device Storage Bar (StatFs)
                        val totalBytes = cacheStats.deviceTotalBytes
                        val availBytes = cacheStats.deviceAvailableBytes
                        val deviceUsedRatio = if (totalBytes > 0L) {
                            ((totalBytes - availBytes).toFloat() / totalBytes.toFloat()).coerceIn(0f, 1f)
                        } else 0f

                        Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.SpaceBetween
                            ) {
                                Text(
                                    text = "DEVICE FLASH",
                                    style = MaterialTheme.typography.labelSmall,
                                    color = cs.onSurfaceVariant
                                )
                                Text(
                                    text = if (totalBytes > 0L) {
                                        "${"%.1f".format(cacheStats.deviceAvailableGb)} / ${"%.0f".format(cacheStats.deviceTotalGb)} GB free"
                                    } else "Probing…",
                                    style = MaterialTheme.typography.labelSmall,
                                    color = if (cacheStats.alertLevel == CacheAlertLevel.LOW_DEVICE_STORAGE) {
                                        cs.tertiary
                                    } else cs.secondary
                                )
                            }
                            LinearProgressIndicator(
                                progress = { deviceUsedRatio },
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .height(5.dp)
                                    .clip(RoundedCornerShape(3.dp)),
                                color = if (cacheStats.alertLevel == CacheAlertLevel.LOW_DEVICE_STORAGE) {
                                    cs.tertiary
                                } else cs.secondary,
                                trackColor = cs.surfaceContainerHigh
                            )
                        }
                    }
                }
            }

            // 3. Conditional Quota / Low-Flash Alert Banner
            AnimatedVisibility(
                visible = cacheStats.alertLevel != CacheAlertLevel.NORMAL,
                enter = fadeIn() + expandVertically(),
                exit = fadeOut() + shrinkVertically()
            ) {
                CacheUsageAlertBanner(
                    alertLevel = cacheStats.alertLevel,
                    utilizationPct = cacheStats.capUtilizationPct,
                    deviceFreeGb = cacheStats.deviceAvailableGb,
                    hasModels = cacheStats.models.isNotEmpty(),
                    allRemainingProtected = cacheStats.allRemainingProtected,
                    onTrimOldest = onTrimOldest,
                    onClearAll = { showClearDialog = true }
                )
            }

            // 4. Four-Metric Efficiency & Storage Telemetry Strip
            BoxWithConstraints(modifier = Modifier.fillMaxWidth()) {
                val wide = maxWidth >= 420.dp
                val hitSub = if (cacheStats.hitCount + cacheStats.missCount > 0) {
                    "${cacheStats.hitCount} hits"
                } else "No lookups"
                val shardsSub = "${cacheStats.modelCount} model(s)"
                val freeLabel = if (cacheStats.deviceTotalBytes > 0L) {
                    "${"%.1f".format(cacheStats.deviceAvailableGb)} GB"
                } else "--"

                if (wide) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp)
                    ) {
                        CacheKpiTile("HIT RATE", "${cacheStats.hitRatePct}%", hitSub, cs.primary, Modifier.weight(1f))
                        CacheKpiTile("BW SAVED", formatSizeMb(cacheStats.bandwidthSavedMb), "Avoided Wi-Fi", cs.secondary, Modifier.weight(1f))
                        CacheKpiTile("SHARDS", "${cacheStats.layerCount}", shardsSub, cs.primary, Modifier.weight(1f))
                        CacheKpiTile("FREE FLASH", freeLabel, "On device", cs.secondary, Modifier.weight(1f))
                    }
                } else {
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(8.dp)
                        ) {
                            CacheKpiTile("HIT RATE", "${cacheStats.hitRatePct}%", hitSub, cs.primary, Modifier.weight(1f))
                            CacheKpiTile("BW SAVED", formatSizeMb(cacheStats.bandwidthSavedMb), "Avoided Wi-Fi", cs.secondary, Modifier.weight(1f))
                        }
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(8.dp)
                        ) {
                            CacheKpiTile("SHARDS", "${cacheStats.layerCount}", shardsSub, cs.primary, Modifier.weight(1f))
                            CacheKpiTile("FREE FLASH", freeLabel, "On device", cs.secondary, Modifier.weight(1f))
                        }
                    }
                }
            }

            // 4b. Recharts-Inspired Visual Usage Breakdown Chart (By Model / By Age)
            CacheUsageBreakdownChartCard(
                models = cacheStats.models,
                ageBuckets = cacheStats.ageBuckets,
                maxAgeAutoEvictEnabled = maxAgeAutoEvictEnabled,
                maxAgeHours = maxAgeHours,
                onEvictModel = onEvictModel,
                onTogglePinModel = onTogglePinModel,
                onEvictAgeBucket = onEvictAgeBucket
            )

            // 5. Segmented Per-Model Weight Allocation Bar & Breakdown
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text(
                        text = stringResource(R.string.cluster_cache_models_title),
                        style = MaterialTheme.typography.titleSmall,
                        color = cs.onSurface
                    )
                    Text(
                        text = if (cacheStats.models.isEmpty()) "0 cached" else "${cacheStats.models.size} model(s)",
                        style = MaterialTheme.typography.labelSmall,
                        color = cs.onSurfaceVariant
                    )
                }

                SegmentedModelWeightBar(
                    models = cacheStats.models,
                    storageCapMb = storageCapMb,
                    modifier = Modifier
                        .fillMaxWidth()
                        .testTag("tensor_cache_segmented_bar")
                )

                if (cacheStats.models.isEmpty()) {
                    Surface(
                        shape = MaterialTheme.shapes.medium,
                        color = cs.surfaceContainerLow,
                        border = BorderStroke(1.dp, cs.outlineVariant.copy(alpha = 0.7f)),
                        modifier = Modifier
                            .fillMaxWidth()
                            .testTag("tensor_cache_empty_state")
                    ) {
                        Row(
                            modifier = Modifier.padding(12.dp),
                            horizontalArrangement = Arrangement.spacedBy(10.dp),
                            verticalAlignment = Alignment.CenterVertically
                        ) {
                            Icon(
                                imageVector = Icons.Outlined.Memory,
                                contentDescription = null,
                                tint = cs.onSurfaceVariant,
                                modifier = Modifier.size(20.dp)
                            )
                            Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                                Text(
                                    text = stringResource(R.string.cluster_cache_empty_title),
                                    style = MaterialTheme.typography.labelLarge,
                                    color = cs.onSurface
                                )
                                Text(
                                    text = stringResource(R.string.cluster_cache_empty_body),
                                    style = MaterialTheme.typography.bodySmall,
                                    color = cs.onSurfaceVariant
                                )
                            }
                        }
                    }
                } else {
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        cacheStats.models.forEachIndexed { index, model ->
                            val swatch = ClusterColors[index % ClusterColors.size]
                            CachedModelUsageRow(
                                model = model,
                                accentColor = swatch,
                                onTogglePin = { onTogglePinModel(model.modelKey) },
                                onEvict = { onEvictModel(model.modelKey) }
                            )
                        }
                    }
                }
            }

            // 6. Storage Cap Budget & Automated LRU Eviction Settings
            CacheBudgetAndPolicyCard(
                storageCapMb = storageCapMb,
                autoEvictEnabled = autoEvictEnabled,
                lowFlashAutoEvictEnabled = lowFlashAutoEvictEnabled,
                lowFlashThresholdMb = lowFlashThresholdMb,
                maxAgeAutoEvictEnabled = maxAgeAutoEvictEnabled,
                maxAgeHours = maxAgeHours,
                cacheEnabled = cacheEnabled,
                onSetCapMb = onSetCapMb,
                onToggleAutoEvict = onToggleAutoEvict,
                onToggleLowFlashAutoEvict = onToggleLowFlashAutoEvict,
                onSetLowFlashThresholdMb = onSetLowFlashThresholdMb,
                onToggleMaxAgeAutoEvict = onToggleMaxAgeAutoEvict,
                onSetMaxAgeHours = onSetMaxAgeHours,
                onRunPolicyNow = onRunPolicyNow
            )

            // 7. Collapsible Recent Eviction Activity Log
            EvictionActivityLogCard(events = cacheStats.recentEvictions)

            // 8. Integrity Report Pill (when verification has run)
            AnimatedVisibility(
                visible = cacheStats.integrityReport != null,
                enter = fadeIn() + expandVertically(),
                exit = fadeOut() + shrinkVertically()
            ) {
                cacheStats.integrityReport?.let { report ->
                    IntegrityStatusCard(
                        report = report,
                        onPurgeCorrupt = onPurgeCorrupt
                    )
                }
            }

            // 9. Bottom Action Row: Verify Shards, Clear Unpinned & Clear All
            val hasUnpinned = cacheStats.unpinnedModels.isNotEmpty()
            val canClearUnpinned = hasUnpinned && !isVerifying && !isRefreshing

            BoxWithConstraints(modifier = Modifier.fillMaxWidth()) {
                val singleRow = maxWidth >= 460.dp
                if (singleRow) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp)
                    ) {
                        VerifyShardsButton(
                            isVerifying = isVerifying,
                            onVerifyIntegrity = onVerifyIntegrity,
                            modifier = Modifier.weight(1f)
                        )
                        ClearUnpinnedButton(
                            enabled = canClearUnpinned,
                            hasUnpinned = hasUnpinned,
                            onClick = { showClearUnpinnedDialog = true },
                            modifier = Modifier.weight(1f)
                        )
                        ClearAllButton(
                            hasCachedBytes = cacheStats.cachedBytes > 0L,
                            onClick = {
                                if (cacheStats.cachedBytes > 0L) showClearDialog = true else onClearAll()
                            },
                            modifier = Modifier.weight(0.9f)
                        )
                    }
                } else {
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        VerifyShardsButton(
                            isVerifying = isVerifying,
                            onVerifyIntegrity = onVerifyIntegrity,
                            modifier = Modifier.fillMaxWidth()
                        )
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(8.dp)
                        ) {
                            ClearUnpinnedButton(
                                enabled = canClearUnpinned,
                                hasUnpinned = hasUnpinned,
                                onClick = { showClearUnpinnedDialog = true },
                                modifier = Modifier.weight(1f)
                            )
                            ClearAllButton(
                                hasCachedBytes = cacheStats.cachedBytes > 0L,
                                onClick = {
                                    if (cacheStats.cachedBytes > 0L) showClearDialog = true else onClearAll()
                                },
                                modifier = Modifier.weight(1f)
                            )
                        }
                    }
                }
            }
        }
    }

    if (showClearUnpinnedDialog) {
        val unpinnedModelCount = cacheStats.unpinnedModels.size
        val unpinnedShardCount = cacheStats.unpinnedShardCount
        val reclaimableLabel = formatSizeMb(cacheStats.unpinnedMb)
        val protectedCount = cacheStats.protectedModelCount
        val protectedSummary = if (protectedCount > 0) {
            " Your $protectedCount protected model(s) (Active/Pinned) will remain untouched."
        } else {
            " Active and pinned models remain protected."
        }
        AlertDialog(
            onDismissRequest = { showClearUnpinnedDialog = false },
            title = { Text(stringResource(R.string.cluster_cache_clear_unpinned_confirm_title)) },
            text = {
                Text(
                    "Evict $unpinnedModelCount unpinned model(s) ($unpinnedShardCount shard(s)) to immediately recover $reclaimableLabel?$protectedSummary"
                )
            },
            confirmButton = {
                TextButton(
                    onClick = {
                        showClearUnpinnedDialog = false
                        onClearUnpinned()
                    },
                    modifier = Modifier.testTag("confirm_clear_unpinned_cache_button")
                ) {
                    Text(stringResource(R.string.cluster_cache_clear_unpinned), color = cs.tertiary)
                }
            },
            dismissButton = {
                TextButton(onClick = { showClearUnpinnedDialog = false }) {
                    Text(stringResource(R.string.btn_cancel))
                }
            }
        )
    }

    if (showClearDialog) {
        val clearBody = if (cacheStats.layerCount > 0 || cacheStats.modelCount > 0) {
            "Evacuate all ${cacheStats.modelCount} cached model(s) (${cacheStats.layerCount} shard(s), ${formatSizeMb(cacheStats.cachedMb)}) from local flash storage, including active and pinned models? Layers will re-stream on next model load."
        } else {
            stringResource(R.string.cluster_cache_clear_confirm_body)
        }
        AlertDialog(
            onDismissRequest = { showClearDialog = false },
            title = { Text(stringResource(R.string.cluster_cache_clear_confirm_title)) },
            text = { Text(clearBody) },
            confirmButton = {
                TextButton(
                    onClick = {
                        showClearDialog = false
                        onClearAll()
                    },
                    modifier = Modifier.testTag("confirm_clear_tensor_cache_button")
                ) {
                    Text(stringResource(R.string.cluster_cache_clear_all_header), color = cs.error)
                }
            },
            dismissButton = {
                TextButton(
                    onClick = { showClearDialog = false },
                    modifier = Modifier.testTag("cancel_clear_tensor_cache_button")
                ) {
                    Text(stringResource(R.string.btn_cancel))
                }
            }
        )
    }
}

@Composable
private fun VerifyShardsButton(
    isVerifying: Boolean,
    onVerifyIntegrity: () -> Unit,
    modifier: Modifier = Modifier
) {
    val cs = MaterialTheme.colorScheme
    OutlinedButton(
        onClick = onVerifyIntegrity,
        enabled = !isVerifying,
        border = BorderStroke(1.dp, cs.secondary.copy(alpha = 0.55f)),
        contentPadding = PaddingValues(horizontal = 12.dp, vertical = 8.dp),
        modifier = modifier
            .minimumInteractiveComponentSize()
            .testTag("verify_tensor_cache_button")
    ) {
        if (isVerifying) {
            CircularProgressIndicator(
                modifier = Modifier.size(15.dp),
                strokeWidth = 2.dp,
                color = cs.secondary
            )
            Spacer(Modifier.width(6.dp))
            Text(stringResource(R.string.cluster_cache_verifying), color = cs.secondary, maxLines = 1, overflow = TextOverflow.Ellipsis)
        } else {
            Icon(
                imageVector = Icons.Outlined.VerifiedUser,
                contentDescription = null,
                tint = cs.secondary,
                modifier = Modifier.size(16.dp)
            )
            Spacer(Modifier.width(6.dp))
            Text(stringResource(R.string.cluster_cache_verify), color = cs.secondary, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
    }
}

@Composable
private fun ClearUnpinnedButton(
    enabled: Boolean,
    hasUnpinned: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier
) {
    val cs = MaterialTheme.colorScheme
    val tint = if (enabled && hasUnpinned) cs.tertiary else cs.onSurfaceVariant.copy(alpha = 0.55f)
    OutlinedButton(
        onClick = onClick,
        enabled = enabled,
        border = BorderStroke(
            1.dp,
            if (enabled && hasUnpinned) cs.tertiary.copy(alpha = 0.55f) else cs.outlineVariant
        ),
        contentPadding = PaddingValues(horizontal = 10.dp, vertical = 8.dp),
        modifier = modifier
            .minimumInteractiveComponentSize()
            .testTag("clear_unpinned_cache_button")
    ) {
        Icon(
            imageVector = Icons.Outlined.CleaningServices,
            contentDescription = null,
            tint = tint,
            modifier = Modifier.size(16.dp)
        )
        Spacer(Modifier.width(5.dp))
        Text(
            text = stringResource(R.string.cluster_cache_clear_unpinned),
            color = tint,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis
        )
    }
}

@Composable
private fun ClearAllButton(
    hasCachedBytes: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier
) {
    val cs = MaterialTheme.colorScheme
    OutlinedButton(
        onClick = onClick,
        border = BorderStroke(
            1.dp,
            if (hasCachedBytes) cs.error.copy(alpha = 0.55f) else cs.outline
        ),
        contentPadding = PaddingValues(horizontal = 10.dp, vertical = 8.dp),
        modifier = modifier
            .minimumInteractiveComponentSize()
            .testTag("clear_tensor_cache_button")
    ) {
        Icon(
            imageVector = Icons.Outlined.DeleteOutline,
            contentDescription = null,
            tint = if (hasCachedBytes) cs.error else cs.onSurfaceVariant,
            modifier = Modifier.size(16.dp)
        )
        Spacer(Modifier.width(5.dp))
        Text(
            text = stringResource(R.string.cluster_cache_clear),
            color = if (hasCachedBytes) cs.error else cs.onSurfaceVariant,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis
        )
    }
}

@Composable
private fun StorageRingGauge(
    utilizationPct: Float,
    accentColor: Color,
    isEnabled: Boolean,
    modifier: Modifier = Modifier
) {
    val cs = MaterialTheme.colorScheme
    val clampedProgress = (utilizationPct / 100f).coerceIn(0f, 1f)
    val animatedProgress by animateFloatAsState(
        targetValue = clampedProgress,
        animationSpec = spring(stiffness = Spring.StiffnessLow),
        label = "ring_sweep"
    )
    val trackColor = cs.surfaceContainerHigh

    Box(modifier = modifier, contentAlignment = Alignment.Center) {
        Canvas(modifier = Modifier.fillMaxSize()) {
            val strokePx = 10.dp.toPx()
            val inset = strokePx / 2f + 2.dp.toPx()
            val arcSize = Size(size.width - inset * 2f, size.height - inset * 2f)
            val topLeft = Offset(inset, inset)

            drawArc(
                color = accentColor.copy(alpha = if (isEnabled) 0.12f else 0.05f),
                startAngle = -90f,
                sweepAngle = 360f,
                useCenter = false,
                topLeft = topLeft,
                size = arcSize,
                style = Stroke(width = strokePx + 5.dp.toPx(), cap = StrokeCap.Round)
            )
            drawArc(
                color = trackColor,
                startAngle = -90f,
                sweepAngle = 360f,
                useCenter = false,
                topLeft = topLeft,
                size = arcSize,
                style = Stroke(width = strokePx, cap = StrokeCap.Round)
            )
            if (animatedProgress > 0.002f) {
                drawArc(
                    color = accentColor,
                    startAngle = -90f,
                    sweepAngle = animatedProgress * 360f,
                    useCenter = false,
                    topLeft = topLeft,
                    size = arcSize,
                    style = Stroke(width = strokePx, cap = StrokeCap.Round)
                )
            }
        }

        Column(horizontalAlignment = Alignment.CenterHorizontally) {
            Text(
                text = if (utilizationPct > 100f) ">100%" else "${utilizationPct.roundToInt()}%",
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.Bold,
                color = accentColor
            )
            Text(
                text = if (isEnabled) "OF CAP" else "PAUSED",
                style = MaterialTheme.typography.labelSmall,
                color = cs.onSurfaceVariant
            )
        }
    }
}

@Composable
private fun SegmentedModelWeightBar(
    models: List<CachedModelUsage>,
    storageCapMb: Int,
    modifier: Modifier = Modifier
) {
    val cs = MaterialTheme.colorScheme
    val capMb = storageCapMb.coerceAtLeast(256).toFloat()
    val totalCachedMb = models.sumOf { it.sizeMb.toDouble() }.toFloat()
    val denominator = maxOf(capMb, totalCachedMb).coerceAtLeast(1f)
    val remainingRatio = ((denominator - totalCachedMb) / denominator).coerceIn(0f, 1f)

    Row(
        modifier = modifier
            .height(10.dp)
            .clip(RoundedCornerShape(5.dp))
            .background(cs.surfaceContainerHigh)
    ) {
        models.forEachIndexed { index, model ->
            val segWeight = (model.sizeMb / denominator).coerceAtLeast(0.02f)
            if (index > 0) {
                Spacer(
                    modifier = Modifier
                        .width(2.dp)
                        .fillMaxHeight()
                        .background(cs.surfaceContainer)
                )
            }
            Box(
                modifier = Modifier
                    .weight(segWeight)
                    .fillMaxHeight()
                    .background(ClusterColors[index % ClusterColors.size])
            )
        }
        if (remainingRatio > 0.01f) {
            if (models.isNotEmpty()) {
                Spacer(
                    modifier = Modifier
                        .width(2.dp)
                        .fillMaxHeight()
                        .background(cs.surfaceContainer)
                )
            }
            Spacer(modifier = Modifier.weight(remainingRatio))
        }
    }
}

@Composable
private fun CachedModelUsageRow(
    model: CachedModelUsage,
    accentColor: Color,
    onTogglePin: () -> Unit,
    onEvict: () -> Unit
) {
    val cs = MaterialTheme.colorScheme
    Surface(
        shape = MaterialTheme.shapes.small,
        color = cs.surfaceContainerLow,
        border = BorderStroke(
            width = 1.dp,
            color = when {
                model.hasCorruptShards -> cs.error.copy(alpha = 0.45f)
                model.isActiveModel -> cs.primary.copy(alpha = 0.45f)
                model.isPinned -> cs.secondary.copy(alpha = 0.45f)
                else -> cs.outlineVariant.copy(alpha = 0.7f)
            }
        ),
        modifier = Modifier
            .fillMaxWidth()
            .testTag("cached_model_row_${model.modelKey}")
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(start = 12.dp, end = 2.dp, top = 8.dp, bottom = 8.dp),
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
                        .background(accentColor)
                )
                Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp)
                    ) {
                        Text(
                            text = model.displayName,
                            style = MaterialTheme.typography.titleSmall,
                            color = cs.onSurface,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f, fill = false)
                        )
                        if (model.isActiveModel) {
                            ProtectionTag(
                                text = "ACTIVE",
                                containerColor = cs.primaryContainer,
                                contentColor = cs.onPrimaryContainer
                            )
                        } else if (model.isPinned) {
                            ProtectionTag(
                                text = "PINNED",
                                containerColor = cs.secondaryContainer,
                                contentColor = cs.onSecondaryContainer
                            )
                        }
                    }
                    val recency = if (model.isActiveModel) "Active" else formatRelativeTime(model.lastAccessedMs)
                    Text(
                        text = "${model.layerSpanLabel} • ${model.shardCount} shard(s) • $recency" +
                            if (model.hasCorruptShards) " • Issue" else "",
                        style = MaterialTheme.typography.labelSmall,
                        color = if (model.hasCorruptShards) cs.error else cs.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                }
            }

            Row(verticalAlignment = Alignment.CenterVertically) {
                Column(horizontalAlignment = Alignment.End) {
                    Text(
                        text = formatSizeMb(model.sizeMb),
                        style = MaterialTheme.typography.labelMedium,
                        fontWeight = FontWeight.Bold,
                        color = accentColor
                    )
                    Text(
                        text = "${model.sharePct.roundToInt()}%",
                        style = MaterialTheme.typography.labelSmall,
                        color = cs.onSurfaceVariant
                    )
                }
                IconButton(
                    onClick = onTogglePin,
                    modifier = Modifier
                        .minimumInteractiveComponentSize()
                        .testTag("pin_model_${model.modelKey}")
                ) {
                    Icon(
                        imageVector = if (model.isPinned) Icons.Filled.PushPin else Icons.Outlined.PushPin,
                        contentDescription = stringResource(
                            if (model.isPinned) R.string.cluster_cache_unpin_model else R.string.cluster_cache_pin_model
                        ),
                        tint = if (model.isPinned) cs.secondary else cs.onSurfaceVariant,
                        modifier = Modifier.size(17.dp)
                    )
                }
                IconButton(
                    onClick = onEvict,
                    modifier = Modifier
                        .minimumInteractiveComponentSize()
                        .testTag("evict_model_${model.modelKey}")
                ) {
                    Icon(
                        imageVector = Icons.Outlined.DeleteOutline,
                        contentDescription = stringResource(R.string.cluster_cache_evict_model),
                        tint = cs.onSurfaceVariant,
                        modifier = Modifier.size(18.dp)
                    )
                }
            }
        }
    }
}

@Composable
private fun ProtectionTag(
    text: String,
    containerColor: Color,
    contentColor: Color
) {
    Surface(
        shape = RoundedCornerShape(5.dp),
        color = containerColor
    ) {
        Text(
            text = text,
            style = MaterialTheme.typography.labelSmall,
            color = contentColor,
            fontWeight = FontWeight.Bold,
            modifier = Modifier.padding(horizontal = 5.dp, vertical = 1.dp)
        )
    }
}

@Composable
private fun CacheUsageAlertBanner(
    alertLevel: CacheAlertLevel,
    utilizationPct: Float,
    deviceFreeGb: Float,
    hasModels: Boolean,
    allRemainingProtected: Boolean,
    onTrimOldest: () -> Unit,
    onClearAll: () -> Unit
) {
    val cs = MaterialTheme.colorScheme
    val isCritical = alertLevel == CacheAlertLevel.CRITICAL
    val containerColor = if (isCritical) cs.errorContainer.copy(alpha = 0.55f) else cs.tertiaryContainer.copy(alpha = 0.55f)
    val contentColor = if (isCritical) cs.onErrorContainer else cs.onTertiaryContainer
    val borderColor = if (isCritical) cs.error.copy(alpha = 0.55f) else cs.tertiary.copy(alpha = 0.55f)

    val message = when {
        allRemainingProtected && alertLevel != CacheAlertLevel.NORMAL ->
            "Cache is over threshold, but all remaining models are protected (Active/Pinned). Unpin a model or raise the cap."
        alertLevel == CacheAlertLevel.CRITICAL ->
            "Cache is at ${utilizationPct.roundToInt()}% of cap. Trim oldest model weights or raise the budget."
        alertLevel == CacheAlertLevel.LOW_DEVICE_STORAGE ->
            "Device flash is low (${"%.2f".format(deviceFreeGb)} GB free). Evict unused model weights."
        alertLevel == CacheAlertLevel.WARNING ->
            "Cache reached ${utilizationPct.roundToInt()}% of storage cap."
        else -> ""
    }

    Surface(
        shape = MaterialTheme.shapes.small,
        color = containerColor,
        border = BorderStroke(1.dp, borderColor),
        modifier = Modifier
            .fillMaxWidth()
            .testTag("tensor_cache_alert_banner")
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 12.dp, vertical = 10.dp),
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            Icon(
                imageVector = Icons.Outlined.WarningAmber,
                contentDescription = null,
                tint = contentColor,
                modifier = Modifier.size(18.dp)
            )
            Text(
                text = message,
                style = MaterialTheme.typography.bodySmall,
                color = contentColor,
                modifier = Modifier.weight(1f)
            )
            if (hasModels) {
                TextButton(
                    onClick = onTrimOldest,
                    contentPadding = PaddingValues(horizontal = 8.dp, vertical = 2.dp),
                    modifier = Modifier
                        .minimumInteractiveComponentSize()
                        .testTag("tensor_cache_trim_oldest_button")
                ) {
                    Icon(
                        imageVector = Icons.Outlined.AutoDelete,
                        contentDescription = null,
                        tint = contentColor,
                        modifier = Modifier.size(15.dp)
                    )
                    Spacer(Modifier.width(4.dp))
                    Text(
                        text = stringResource(R.string.cluster_cache_trim_oldest),
                        style = MaterialTheme.typography.labelMedium,
                        color = contentColor
                    )
                }
            } else {
                TextButton(
                    onClick = onClearAll,
                    contentPadding = PaddingValues(horizontal = 8.dp, vertical = 2.dp),
                    modifier = Modifier.minimumInteractiveComponentSize()
                ) {
                    Text(
                        text = stringResource(R.string.cluster_cache_clear),
                        style = MaterialTheme.typography.labelMedium,
                        color = contentColor
                    )
                }
            }
        }
    }
}

@Composable
private fun IntegrityStatusCard(
    report: CacheIntegrityReport,
    onPurgeCorrupt: () -> Unit
) {
    val cs = MaterialTheme.colorScheme
    val accent = if (report.hasIssues) cs.tertiary else cs.primary
    val container = if (report.hasIssues) cs.tertiaryContainer.copy(alpha = 0.4f) else cs.primaryContainer.copy(alpha = 0.35f)

    Surface(
        shape = MaterialTheme.shapes.small,
        color = container,
        border = BorderStroke(1.dp, accent.copy(alpha = 0.45f)),
        modifier = Modifier
            .fillMaxWidth()
            .testTag("tensor_cache_integrity_card")
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 12.dp, vertical = 9.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            Icon(
                imageVector = if (report.hasIssues) Icons.Outlined.WarningAmber else Icons.Outlined.CheckCircle,
                contentDescription = null,
                tint = accent,
                modifier = Modifier.size(17.dp)
            )
            Text(
                text = report.summary,
                style = MaterialTheme.typography.labelSmall,
                color = cs.onSurface,
                modifier = Modifier.weight(1f)
            )
            if (report.hasIssues) {
                TextButton(
                    onClick = onPurgeCorrupt,
                    contentPadding = PaddingValues(horizontal = 8.dp, vertical = 2.dp),
                    modifier = Modifier
                        .minimumInteractiveComponentSize()
                        .testTag("purge_corrupt_cache_button")
                ) {
                    Icon(
                        imageVector = Icons.Outlined.CleaningServices,
                        contentDescription = null,
                        tint = accent,
                        modifier = Modifier.size(14.dp)
                    )
                    Spacer(Modifier.width(4.dp))
                    Text(
                        text = stringResource(R.string.cluster_cache_purge_corrupt),
                        style = MaterialTheme.typography.labelSmall,
                        color = accent
                    )
                }
            }
        }
    }
}

@Composable
private fun CacheKpiTile(
    label: String,
    value: String,
    subtitle: String,
    accent: Color,
    modifier: Modifier = Modifier
) {
    val cs = MaterialTheme.colorScheme
    Surface(
        shape = MaterialTheme.shapes.small,
        color = cs.surfaceContainerLow,
        border = BorderStroke(1.dp, cs.outlineVariant.copy(alpha = 0.75f)),
        modifier = modifier
    ) {
        Column(
            modifier = Modifier.padding(horizontal = 10.dp, vertical = 8.dp),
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
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.Bold,
                color = accent,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )
            Text(
                text = subtitle,
                style = MaterialTheme.typography.labelSmall,
                color = cs.onSurfaceVariant,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )
        }
    }
}

internal fun formatSizeMb(mb: Float): String {
    return when {
        mb >= 1024f -> "${"%.2f".format(mb / 1024f)} GB"
        mb >= 10f -> "${"%.1f".format(mb)} MB"
        mb > 0f -> "${"%.2f".format(mb)} MB"
        else -> "0.0 MB"
    }
}
