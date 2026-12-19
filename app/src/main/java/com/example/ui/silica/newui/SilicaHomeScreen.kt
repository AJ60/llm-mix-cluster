package com.example.ui.silica.newui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.example.service.WorkerRunState
import com.example.service.connect.MasterLinkKind
import com.example.service.connect.PairingRequirement
import com.example.ui.silica.ConnectionUiState

/**
 * Connection-driven Home of the new shell (Phase 5). Fully stateless — every value and
 * callback arrives from the caller — so each [ConnectionUiState] rendering is smoke-testable
 * with `createComposeRule` and no ViewModel.
 */
@Composable
fun SilicaHomeScreen(
    connection: ConnectionUiState,
    workerState: WorkerRunState,
    activeNodes: Int,
    onAutoDetect: () -> Unit,
    onScanQr: () -> Unit,
    onOpenManualEndpoint: () -> Unit,
    onToggleShare: (Boolean) -> Unit,
    onOpenNodes: () -> Unit,
    onOpenChat: () -> Unit,
    onOpenSettings: () -> Unit,
    onReconnect: () -> Unit,
    modifier: Modifier = Modifier
) {
    Column(
        modifier = modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(horizontal = 16.dp, vertical = 14.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp)
    ) {
        ConnectionCard(connection = connection, workerState = workerState, activeNodes = activeNodes)
        PrimaryActions(
            connection = connection,
            onAutoDetect = onAutoDetect,
            onScanQr = onScanQr,
            onOpenManualEndpoint = onOpenManualEndpoint,
            onToggleShare = onToggleShare,
            onReconnect = onReconnect
        )
        QuickAccessRow(
            onOpenNodes = onOpenNodes,
            onOpenChat = onOpenChat,
            onOpenSettings = onOpenSettings
        )
    }
}

@Composable
private fun ConnectionCard(
    connection: ConnectionUiState,
    workerState: WorkerRunState,
    activeNodes: Int,
) {
    val cs = MaterialTheme.colorScheme
    Surface(
        shape = RoundedCornerShape(18.dp),
        color = cs.surface,
        tonalElevation = 1.dp,
        modifier = Modifier
            .fillMaxWidth()
            .testTag("home_connection_card")
    ) {
        Column(
            modifier = Modifier.padding(18.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp)
        ) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                StatusDot(color = statusColor(connection))
                Text(
                    text = statusLabel(connection),
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.Bold,
                    color = cs.onSurface,
                    modifier = Modifier.testTag("home_status_label")
                )
            }

            when (connection) {
                is ConnectionUiState.Connected -> {
                    Text(
                        text = connection.masterHostPort,
                        style = MaterialTheme.typography.bodyLarge,
                        color = cs.onSurface
                    )
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        LinkChip(label = linkLabel(connection.linkKind))
                        if (connection.verified) MiniChip(label = "Verified")
                        if (connection.sharing) MiniChip(label = "Sharing", highlighted = true)
                    }
                }

                is ConnectionUiState.PairingRequired -> {
                    Text(
                        text = connection.masterHostPort,
                        style = MaterialTheme.typography.bodyLarge,
                        color = cs.onSurface
                    )
                    Text(
                        text = when (connection.requirement) {
                            PairingRequirement.TOKEN_REQUIRED ->
                                "This master requires a valid API token before it can be used."
                            PairingRequirement.SECURE_SECRET_REQUIRED ->
                                "Sharing over Wi-Fi needs a secure cluster secret — pair via the desktop QR."
                        },
                        style = MaterialTheme.typography.bodyMedium,
                        color = cs.onSurfaceVariant
                    )
                }

                is ConnectionUiState.Degraded -> {
                    Text(
                        text = connection.masterHostPort,
                        style = MaterialTheme.typography.bodyLarge,
                        color = cs.onSurface
                    )
                    Text(
                        text = connection.reason,
                        style = MaterialTheme.typography.bodyMedium,
                        color = cs.onSurfaceVariant
                    )
                }

                is ConnectionUiState.Failed -> Text(
                    text = connection.message,
                    style = MaterialTheme.typography.bodyMedium,
                    color = cs.onSurfaceVariant
                )

                is ConnectionUiState.Idle -> if (!connection.searching) Text(
                    text = "Pair with a desktop master via QR, or auto-detect one on your LAN.",
                    style = MaterialTheme.typography.bodyMedium,
                    color = cs.onSurfaceVariant
                )
            }

            Spacer(Modifier.height(2.dp))
            Text(
                text = "Worker: ${workerState.badge} · $activeNodes node(s)",
                style = MaterialTheme.typography.labelMedium,
                color = cs.onSurfaceVariant
            )
        }
    }
}

@Composable
private fun PrimaryActions(
    connection: ConnectionUiState,
    onAutoDetect: () -> Unit,
    onScanQr: () -> Unit,
    onOpenManualEndpoint: () -> Unit,
    onToggleShare: (Boolean) -> Unit,
    onReconnect: () -> Unit,
) {
    when (connection) {
        is ConnectionUiState.Idle -> if (connection.searching) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .testTag("home_searching"),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                verticalAlignment = Alignment.CenterVertically
            ) {
                CircularProgressIndicator(modifier = Modifier.size(22.dp), strokeWidth = 2.dp)
                Text("Searching for a master…", style = MaterialTheme.typography.bodyMedium)
            }
        } else {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Button(
                    onClick = onAutoDetect,
                    modifier = Modifier
                        .fillMaxWidth()
                        .testTag("home_cta_auto_detect")
                ) { Text("Auto-detect master") }
                OutlinedButton(
                    onClick = onScanQr,
                    modifier = Modifier
                        .fillMaxWidth()
                        .testTag("home_cta_scan_qr")
                ) { Text("Scan desktop QR") }
                TextButton(
                    onClick = onOpenManualEndpoint,
                    modifier = Modifier
                        .fillMaxWidth()
                        .testTag("home_cta_manual_endpoint")
                ) { Text("Enter endpoint manually") }
            }
        }

        is ConnectionUiState.Connected -> Button(
            onClick = { onToggleShare(!connection.sharing) },
            modifier = Modifier
                .fillMaxWidth()
                .testTag("home_cta_share")
        ) { Text(if (connection.sharing) "Stop sharing this phone" else "Share this phone") }

        is ConnectionUiState.PairingRequired -> when (connection.requirement) {
            PairingRequirement.TOKEN_REQUIRED -> Button(
                onClick = onOpenManualEndpoint,
                modifier = Modifier
                    .fillMaxWidth()
                    .testTag("home_cta_token")
            ) { Text("Enter API token") }

            PairingRequirement.SECURE_SECRET_REQUIRED -> Button(
                onClick = onScanQr,
                modifier = Modifier
                    .fillMaxWidth()
                    .testTag("home_cta_pair_qr")
            ) { Text("Pair via desktop QR") }
        }

        is ConnectionUiState.Degraded -> Button(
            onClick = onReconnect,
            modifier = Modifier
                .fillMaxWidth()
                .testTag("home_cta_reconnect")
        ) { Text("Reconnect worker") }

        is ConnectionUiState.Failed -> Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Button(
                onClick = onAutoDetect,
                modifier = Modifier
                    .fillMaxWidth()
                    .testTag("home_cta_retry")
            ) { Text("Retry") }
            OutlinedButton(
                onClick = onScanQr,
                modifier = Modifier
                    .fillMaxWidth()
                    .testTag("home_cta_scan_qr")
            ) { Text("Scan desktop QR") }
        }
    }
}

@Composable
private fun QuickAccessRow(
    onOpenNodes: () -> Unit,
    onOpenChat: () -> Unit,
    onOpenSettings: () -> Unit,
) {
    val cs = MaterialTheme.colorScheme
    Surface(shape = RoundedCornerShape(14.dp), color = cs.surface, tonalElevation = 1.dp) {
        Column(modifier = Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(
                text = "Cluster",
                style = MaterialTheme.typography.labelLarge,
                color = cs.onSurfaceVariant
            )
            OutlinedButton(
                onClick = onOpenNodes,
                modifier = Modifier
                    .fillMaxWidth()
                    .testTag("home_quick_nodes")
            ) { Text("Nodes & shards") }
            OutlinedButton(
                onClick = onOpenChat,
                modifier = Modifier
                    .fillMaxWidth()
                    .testTag("home_quick_chat")
            ) { Text("Chat") }
            OutlinedButton(
                onClick = onOpenSettings,
                modifier = Modifier
                    .fillMaxWidth()
                    .testTag("home_quick_settings")
            ) { Text("Settings") }
        }
    }
}

@Composable
private fun StatusDot(color: Color) {
    androidx.compose.foundation.layout.Box(
        modifier = Modifier
            .size(10.dp)
            .background(color, CircleShape)
    )
}

@Composable
private fun LinkChip(label: String) {
    MiniChip(label = label)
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

private fun statusLabel(connection: ConnectionUiState): String = when (connection) {
    is ConnectionUiState.Idle -> if (connection.searching) "Searching…" else "Not connected"
    is ConnectionUiState.Connected -> if (connection.sharing) "Connected · Sharing" else "Connected"
    is ConnectionUiState.PairingRequired -> when (connection.requirement) {
        PairingRequirement.TOKEN_REQUIRED -> "API token required"
        PairingRequirement.SECURE_SECRET_REQUIRED -> "Secure pairing required"
    }
    is ConnectionUiState.Degraded -> "Worker offline"
    is ConnectionUiState.Failed -> "Connection failed"
}

@Composable
private fun statusColor(connection: ConnectionUiState): Color {
    val cs = MaterialTheme.colorScheme
    return when (connection) {
        is ConnectionUiState.Idle -> if (connection.searching) cs.primary else cs.outline
        is ConnectionUiState.Connected -> if (connection.sharing) cs.primary else cs.tertiary
        is ConnectionUiState.PairingRequired -> cs.error
        is ConnectionUiState.Degraded -> cs.error
        is ConnectionUiState.Failed -> cs.error
    }
}

private fun linkLabel(linkKind: MasterLinkKind): String = when (linkKind) {
    MasterLinkKind.USB_LOOPBACK -> "USB"
    MasterLinkKind.USB_TETHER -> "USB tether"
    MasterLinkKind.LAN -> "Wi-Fi"
}