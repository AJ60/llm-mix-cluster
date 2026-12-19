package com.example.ui.silica.newui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Delete
import androidx.compose.material.icons.outlined.QrCode2
import androidx.compose.material.icons.outlined.Tune
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Slider
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.example.data.SilicaEngineConfig

/**
 * Settings for the new shell (Phase 5b-4). Master connection actions, inference knobs,
 * theme, and the debug-only new-UI override. Logs/diagnostics/role/calibration stay in
 * the legacy UI (decision D). Stateless apart from local drafts.
 */
@Composable
fun SilicaSettingsScreen(
    config: SilicaEngineConfig,
    isDebugBuild: Boolean,
    onOpenEndpoint: () -> Unit,
    onShowPairingQr: () -> Unit,
    onForgetMaster: () -> Unit,
    onSaveInference: (temperature: Float, systemPrompt: String) -> Unit,
    onToggleTheme: (Boolean) -> Unit,
    onSetNewUiOverride: (Boolean) -> Unit,
    modifier: Modifier = Modifier
) {
    val cs = MaterialTheme.colorScheme
    var temperature by rememberSaveable(config.temperature) {
        mutableFloatStateOf(config.temperature)
    }
    var systemPrompt by rememberSaveable(config.systemPrompt) {
        mutableStateOf(config.systemPrompt)
    }
    val inferenceDirty = temperature != config.temperature || systemPrompt != config.systemPrompt

    Column(
        modifier = modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(horizontal = 16.dp, vertical = 14.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp)
    ) {
        Text(
            text = "Settings",
            style = MaterialTheme.typography.titleLarge,
            fontWeight = FontWeight.Bold,
            color = cs.onSurface
        )

        SettingsCard(title = "Master connection") {
            SettingsAction(
                label = "Endpoint, token & secret",
                subtitle = config.masterBaseUrl,
                icon = { Icon(Icons.Outlined.Tune, contentDescription = null, tint = cs.primary) },
                onClick = onOpenEndpoint,
                tag = "settings_endpoint"
            )
            SettingsAction(
                label = "Show pairing QR",
                subtitle = "Let the desktop scan this phone",
                icon = { Icon(Icons.Outlined.QrCode2, contentDescription = null, tint = cs.primary) },
                onClick = onShowPairingQr,
                tag = "settings_pairing_qr"
            )
            SettingsAction(
                label = "Forget master",
                subtitle = "Clears pairing and stops a shared worker",
                icon = { Icon(Icons.Outlined.Delete, contentDescription = null, tint = cs.error) },
                onClick = onForgetMaster,
                tag = "settings_forget"
            )
        }

        SettingsCard(title = "Inference") {
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Text(
                    text = "Temperature · ${"%.2f".format(temperature)}",
                    style = MaterialTheme.typography.bodyMedium,
                    color = cs.onSurface
                )
                Slider(
                    value = temperature,
                    onValueChange = { temperature = it },
                    onValueChangeFinished = {
                        onSaveInference(temperature, systemPrompt)
                    },
                    valueRange = 0f..1.5f,
                    modifier = Modifier
                        .fillMaxWidth()
                        .testTag("settings_temperature")
                )
                OutlinedTextField(
                    value = systemPrompt,
                    onValueChange = { systemPrompt = it },
                    label = { Text("System prompt") },
                    modifier = Modifier
                        .fillMaxWidth()
                        .testTag("settings_system_prompt"),
                    minLines = 2,
                    maxLines = 5,
                    shape = RoundedCornerShape(12.dp)
                )
                if (inferenceDirty) {
                    TextButton(
                        onClick = { onSaveInference(temperature, systemPrompt) },
                        modifier = Modifier.testTag("settings_inference_apply")
                    ) { Text("Apply inference settings") }
                }
            }
        }

        SettingsCard(title = "App") {
            ToggleRow(
                label = "Dark theme",
                checked = config.darkTheme,
                onCheckedChange = onToggleTheme,
                tag = "settings_dark_theme"
            )
            if (isDebugBuild) {
                ToggleRow(
                    label = "New UI shell (dev override)",
                    checked = config.newUiOverride,
                    onCheckedChange = onSetNewUiOverride,
                    tag = "settings_new_ui_override"
                )
            }
        }
    }
}

@Composable
private fun SettingsCard(title: String, content: @Composable () -> Unit) {
    val cs = MaterialTheme.colorScheme
    Surface(
        shape = RoundedCornerShape(14.dp),
        color = cs.surface,
        tonalElevation = 1.dp,
        modifier = Modifier.fillMaxWidth()
    ) {
        Column(
            modifier = Modifier.padding(14.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp)
        ) {
            Text(
                text = title,
                style = MaterialTheme.typography.labelLarge,
                color = cs.onSurfaceVariant
            )
            content()
        }
    }
}

@Composable
private fun SettingsAction(
    label: String,
    subtitle: String,
    icon: @Composable () -> Unit,
    onClick: () -> Unit,
    tag: String,
) {
    val cs = MaterialTheme.colorScheme
    Surface(
        shape = RoundedCornerShape(12.dp),
        color = cs.surfaceContainer,
        modifier = Modifier.fillMaxWidth()
    ) {
        Row(
            modifier = Modifier
                .padding(10.dp)
                .fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp)
        ) {
            icon()
            Column(modifier = Modifier.weight(1f)) {
                Text(label, style = MaterialTheme.typography.bodyLarge, color = cs.onSurface)
                Text(
                    subtitle,
                    style = MaterialTheme.typography.labelSmall,
                    color = cs.onSurfaceVariant
                )
            }
            OutlinedButton(onClick = onClick, modifier = Modifier.testTag(tag)) { Text("Open") }
        }
    }
}

@Composable
private fun ToggleRow(
    label: String,
    checked: Boolean,
    onCheckedChange: (Boolean) -> Unit,
    tag: String,
) {
    val cs = MaterialTheme.colorScheme
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .testTag(tag),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically
    ) {
        Text(label, style = MaterialTheme.typography.bodyLarge, color = cs.onSurface)
        Switch(checked = checked, onCheckedChange = onCheckedChange)
    }
}