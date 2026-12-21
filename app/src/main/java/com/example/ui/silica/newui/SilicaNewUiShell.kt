package com.example.ui.silica.newui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.ChatBubble
import androidx.compose.material.icons.filled.Home
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material.icons.automirrored.filled.List
import androidx.compose.material.icons.filled.Hub
import androidx.compose.material.icons.outlined.ChatBubbleOutline
import androidx.compose.material.icons.outlined.Home
import androidx.compose.material.icons.outlined.Settings
import androidx.compose.material.icons.outlined.Hub
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.example.BuildConfig
import com.example.ui.silica.ConnectionUiState
import com.example.ui.silica.SilicaViewModel
import com.example.ui.silica.rememberEngineNotificationGate

/** Tabs of the new connection-driven shell. */
internal enum class NewUiTab { HOME, NODES, CHAT, LOGS, SETTINGS }

/**
 * Phase 5 connection-driven shell. Rendered by [com.example.ui.silica.SilicaAppScreen]
 * when `useNewUi` is active; the legacy tab UI remains the shipped default until the
 * Phase 6 flag flip.
 *
 * Nodes/Chat are rebuilt screens (Phase 5b-2/5b-3); Settings is the 5b-4 screen with
 * a debug-only new-UI override. All shell actions route through the coordinator-backed
 * service actions from Phases 2-3.
 */
@Composable
fun SilicaNewUiShell(viewModel: SilicaViewModel) {
    val uiState by viewModel.uiState.collectAsStateWithLifecycle()
    val connection by viewModel.connectionUi.collectAsStateWithLifecycle()
    var tab by rememberSaveable { mutableStateOf(NewUiTab.HOME) }

    // Notification gate (decision B): share-on requests POST_NOTIFICATIONS first,
    // identical to the legacy Command-screen flow.
    val gatedShare = rememberEngineNotificationGate(onToggleEngine = viewModel::toggleNodeEngine)

    BackHandler(enabled = tab != NewUiTab.HOME) { tab = NewUiTab.HOME }

    val showOnboarding = !uiState.config.onboardingCompleted &&
        connection !is ConnectionUiState.Connected

    Scaffold(
        containerColor = MaterialTheme.colorScheme.background.copy(alpha = 0f),
        bottomBar = { NewUiBottomNav(selected = tab, onSelect = { tab = it }) }
    ) { innerPadding ->
        Box(
            modifier = Modifier
                .fillMaxSize()
                .padding(innerPadding)
                .windowInsetsPadding(WindowInsets.statusBars)
        ) {
            when (tab) {
                NewUiTab.HOME -> SilicaHomeScreen(
                    connection = connection,
                    workerState = uiState.telemetry.workerState,
                    activeNodes = uiState.activeNodeCount,
                    onAutoDetect = viewModel::autoDetectCluster,
                    onScanQr = { viewModel.openQrDialog(0) },
                    onOpenManualEndpoint = viewModel::openModelEndpointSheet,
                    onToggleShare = gatedShare,
                    onOpenNodes = { tab = NewUiTab.NODES },
                    onOpenChat = { tab = NewUiTab.CHAT },
                    onOpenSettings = { tab = NewUiTab.SETTINGS },
                    onReconnect = viewModel::requestReconnect,
                    modifier = Modifier.fillMaxSize()
                )
                NewUiTab.NODES -> SilicaNodesScreen(
                    activeModelName = uiState.activeModelDisplayName,
                    engineRunning = uiState.clusterSnapshot?.engineRunning == true,
                    fitVerdict = uiState.clusterSnapshot?.fitVerdict ?: "Unknown",
                    totalSafePoolMb = uiState.clusterSnapshot?.totalSafePoolMb ?: 0L,
                    estimatedClusterTokPerSec = uiState.clusterSnapshot?.estimatedClusterTokPerSec ?: 0f,
                    nodes = uiState.peers,
                    isRefreshing = uiState.isProbingMaster,
                    onRefresh = { viewModel.syncWithMaster() },
                    onAddPeer = viewModel::openAddPeerDialog,
                    onOpenQrShare = { viewModel.openQrDialog(1) },
                    onAutoDetect = viewModel::autoDetectCluster,
                    modifier = Modifier.fillMaxSize()
                )
                NewUiTab.CHAT -> SilicaChatScreen(
                    messages = uiState.displayMessages,
                    isStreaming = uiState.isStreamingChat,
                    streamingTokPerSec = uiState.liveStreamingTokPerSec,
                    activeModelName = uiState.activeModelDisplayName,
                    connected = connection is ConnectionUiState.Connected ||
                        connection is ConnectionUiState.Degraded,
                    webToolsEnabled = uiState.config.webToolsEnabled,
                    onSendPrompt = { prompt, imageDataUrl ->
                        viewModel.sendChatMessage(prompt, imageDataUrl)
                    },
                    onStopStreaming = viewModel::stopChatStream,
                    onToggleWebTools = viewModel::setWebToolsEnabled,
                    onOpenSessions = viewModel::openSessionsDialog,
                    onNewSession = viewModel::createNewChatSession,
                    onAutoDetect = viewModel::autoDetectCluster,
                    modifier = Modifier.fillMaxSize()
                )
                NewUiTab.LOGS -> SilicaLogsScreen(
                    logs = uiState.telemetry.eventLogs,
                    logFilter = uiState.logFilter,
                    onSelectLogFilter = viewModel::setLogFilter,
                    onClearLogs = viewModel::clearTerminalLogs,
                    modifier = Modifier.fillMaxSize()
                )
                NewUiTab.SETTINGS -> SilicaSettingsScreen(
                    config = uiState.config,
                    isDebugBuild = BuildConfig.DEBUG,
                    onOpenEndpoint = viewModel::openModelEndpointSheet,
                    onShowPairingQr = { viewModel.openQrDialog(1) },
                    onForgetMaster = viewModel::forgetMaster,
                    onSaveInference = { temperature, systemPrompt ->
                        viewModel.saveMasterEndpointSettings(
                            baseUrl = uiState.config.masterBaseUrl,
                            secret = uiState.config.clusterSecret,
                            temperature = temperature,
                            systemPrompt = systemPrompt
                        )
                    },
                    onToggleTheme = viewModel::setDarkTheme,
                    onSetNewUiOverride = viewModel::setNewUiOverride,
                    modifier = Modifier.fillMaxSize()
                )
            }

            if (showOnboarding) {
                SilicaOnboardingOverlay(
                    onScanQr = {
                        viewModel.dismissOnboarding()
                        viewModel.openQrDialog(0)
                    },
                    onAutoDetect = {
                        viewModel.dismissOnboarding()
                        viewModel.autoDetectCluster()
                    },
                    onOpenManualEndpoint = {
                        viewModel.dismissOnboarding()
                        viewModel.openModelEndpointSheet()
                    },
                    onDismiss = viewModel::dismissOnboarding,
                    modifier = Modifier.fillMaxSize()
                )
            }
        }
    }
}

@Composable
private fun NewUiBottomNav(selected: NewUiTab, onSelect: (NewUiTab) -> Unit) {
    val cs = MaterialTheme.colorScheme
    NavigationBar(containerColor = cs.surface, tonalElevation = 0.dp) {
        NewUiTab.entries.forEach { entry ->
            val isSelected = selected == entry
            NavigationBarItem(
                selected = isSelected,
                onClick = { onSelect(entry) },
                icon = { Icon(imageVector = navIcon(entry, isSelected), contentDescription = navLabel(entry)) },
                label = { Text(navLabel(entry)) },
                colors = androidx.compose.material3.NavigationBarItemDefaults.colors(
                    selectedIconColor = cs.primary,
                    selectedTextColor = cs.primary,
                    indicatorColor = cs.primaryContainer,
                    unselectedIconColor = cs.onSurfaceVariant,
                    unselectedTextColor = cs.onSurfaceVariant
                ),
                modifier = Modifier.testTag("newui_nav_${entry.name.lowercase()}")
            )
        }
    }
}

private fun navIcon(tab: NewUiTab, selected: Boolean) = when (tab) {
    NewUiTab.HOME -> if (selected) Icons.Filled.Home else Icons.Outlined.Home
    NewUiTab.NODES -> if (selected) Icons.Filled.Hub else Icons.Outlined.Hub
    NewUiTab.CHAT -> if (selected) Icons.Filled.ChatBubble else Icons.Outlined.ChatBubbleOutline
    NewUiTab.LOGS -> Icons.AutoMirrored.Filled.List
    NewUiTab.SETTINGS -> if (selected) Icons.Filled.Settings else Icons.Outlined.Settings
}

private fun navLabel(tab: NewUiTab): String = when (tab) {
    NewUiTab.HOME -> "Home"
    NewUiTab.NODES -> "Nodes"
    NewUiTab.CHAT -> "Chat"
    NewUiTab.LOGS -> "Logs"
    NewUiTab.SETTINGS -> "Settings"
}
