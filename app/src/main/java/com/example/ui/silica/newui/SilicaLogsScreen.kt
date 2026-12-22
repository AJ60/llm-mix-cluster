package com.example.ui.silica.newui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.ContentCopy
import androidx.compose.material.icons.outlined.DeleteOutline
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.example.ui.silica.TerminalLogFilter

/**
 * Logs / diagnostics screen for the new connection-driven shell.
 *
 * Ports the legacy Command-screen terminal — color-coded severity, All/Net/Guard/RPC
 * filters, copy, clear, and follow-the-tail auto-scroll — so the shipped new UI is no
 * longer missing observability. The caller supplies the raw [com.example.service.RpcService]
 * event logs; filtering is done here so the screen stays self-contained.
 */
@Composable
fun SilicaLogsScreen(
    logs: List<String>,
    logFilter: TerminalLogFilter,
    onSelectLogFilter: (TerminalLogFilter) -> Unit,
    onClearLogs: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val cs = MaterialTheme.colorScheme
    val context = LocalContext.current
    val filteredLogs = remember(logs, logFilter) { filterLogs(logs, logFilter) }
    val listState = rememberLazyListState()

    // RpcService.appendLog prepends newest entries at index 0, so follow the head.
    LaunchedEffect(filteredLogs.size, filteredLogs.firstOrNull()) {
        if (filteredLogs.isNotEmpty()) {
            listState.animateScrollToItem(0)
        }
    }

    Column(
        modifier = modifier
            .fillMaxSize()
            .padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = "Logs",
                style = MaterialTheme.typography.titleLarge,
                color = cs.onSurface,
            )
            Row(horizontalArrangement = Arrangement.spacedBy(2.dp)) {
                IconButton(
                    onClick = {
                        val clipboard =
                            context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                        clipboard?.setPrimaryClip(
                            ClipData.newPlainText("Silica Logs", filteredLogs.joinToString("\n")),
                        )
                    },
                    modifier = Modifier.testTag("logs_copy_button"),
                ) {
                    Icon(
                        imageVector = Icons.Outlined.ContentCopy,
                        contentDescription = "Copy logs",
                        tint = cs.onSurfaceVariant,
                        modifier = Modifier.size(18.dp),
                    )
                }
                IconButton(
                    onClick = onClearLogs,
                    modifier = Modifier.testTag("logs_clear_button"),
                ) {
                    Icon(
                        imageVector = Icons.Outlined.DeleteOutline,
                        contentDescription = "Clear logs",
                        tint = cs.onSurfaceVariant,
                        modifier = Modifier.size(18.dp),
                    )
                }
            }
        }

        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            TerminalLogFilter.entries.forEach { filter ->
                FilterChip(
                    selected = logFilter == filter,
                    onClick = { onSelectLogFilter(filter) },
                    label = { Text(filter.label, style = MaterialTheme.typography.labelSmall) },
                    modifier = Modifier.testTag("logs_filter_${filter.name.lowercase()}"),
                )
            }
        }

        HorizontalDivider(color = cs.outlineVariant.copy(alpha = 0.6f))

        if (filteredLogs.isEmpty()) {
            Text(
                text = "No logs yet.",
                fontFamily = FontFamily.Monospace,
                fontSize = 11.sp,
                lineHeight = 16.sp,
                color = cs.onSurfaceVariant,
            )
        } else {
            LazyColumn(
                state = listState,
                modifier = Modifier.fillMaxSize(),
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                itemsIndexed(
                    items = filteredLogs,
                    key = { index, line -> "$index:${line.hashCode()}" }
                ) { _, line ->
                    val lineColor = when {
                        line.contains("CRITICAL", ignoreCase = true) ||
                            line.contains("Rejected", ignoreCase = true) ||
                            line.contains("unreachable", ignoreCase = true) -> cs.error
                        line.contains("AUTO-PAUSED", ignoreCase = true) ||
                            line.contains("fallback", ignoreCase = true) -> cs.tertiary
                        line.contains("OK", ignoreCase = true) ||
                            line.contains("Auto-Detected", ignoreCase = true) ||
                            line.contains("synced", ignoreCase = true) ||
                            line.contains("Verified", ignoreCase = true) -> cs.primary
                        else -> cs.onSurface.copy(alpha = 0.85f)
                    }
                    Text(
                        text = line,
                        fontFamily = FontFamily.Monospace,
                        fontSize = 11.sp,
                        lineHeight = 15.sp,
                        color = lineColor,
                    )
                }
            }
        }
    }
}

/** Pure filter mirroring the legacy Command-screen terminal categories. */
internal fun filterLogs(logs: List<String>, filter: TerminalLogFilter): List<String> =
    when (filter) {
        TerminalLogFilter.ALL -> logs
        TerminalLogFilter.NETWORK -> logs.filter {
            it.contains("Master", ignoreCase = true) ||
                it.contains("UDP", ignoreCase = true) ||
                it.contains("QR", ignoreCase = true) ||
                it.contains("Wi-Fi", ignoreCase = true) ||
                it.contains("USB", ignoreCase = true) ||
                it.contains("handshake", ignoreCase = true) ||
                it.contains("peer", ignoreCase = true)
        }
        TerminalLogFilter.GUARD -> logs.filter {
            it.contains("RAM", ignoreCase = true) ||
                it.contains("LMKD", ignoreCase = true) ||
                it.contains("[lmk-backoff]", ignoreCase = true) ||
                it.contains("Thermal", ignoreCase = true) ||
                it.contains("Calibrated", ignoreCase = true) ||
                it.contains("Vulkan", ignoreCase = true) ||
                it.contains("PAUSED", ignoreCase = true)
        }
        TerminalLogFilter.RPC -> logs.filter {
            it.contains("[rpc]", ignoreCase = true) ||
                it.contains("[supervisor]", ignoreCase = true) ||
                it.contains("[lmk-backoff]", ignoreCase = true) ||
                it.contains("[vulkan-guard]", ignoreCase = true) ||
                it.contains("[oom-latch]", ignoreCase = true) ||
                it.contains("[load-balancer]", ignoreCase = true) ||
                it.contains("[mem-watchdog]", ignoreCase = true) ||
                it.contains("ggml_", ignoreCase = true) ||
                it.contains("llama-server", ignoreCase = true) ||
                it.contains("Vulkan", ignoreCase = true) ||
                it.contains("NEON", ignoreCase = true)
        }
    }