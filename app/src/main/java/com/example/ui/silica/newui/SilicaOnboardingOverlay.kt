package com.example.ui.silica.newui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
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

/**
 * First-run onboarding overlay for the new shell (Phase 5b-4): QR-first connect,
 * auto-detect, or a manual endpoint. Shown while onboarding is incomplete and no
 * master is connected; dismissed via [onDismiss] (persisted `onboardingCompleted`).
 */
@Composable
fun SilicaOnboardingOverlay(
    onScanQr: () -> Unit,
    onAutoDetect: () -> Unit,
    onOpenManualEndpoint: () -> Unit,
    onDismiss: () -> Unit,
    modifier: Modifier = Modifier
) {
    val cs = MaterialTheme.colorScheme
    Surface(
        color = cs.background.copy(alpha = 0.96f),
        modifier = modifier
            .fillMaxSize()
            .testTag("onboarding_overlay")
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(24.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(14.dp)
        ) {
            Spacer(Modifier.fillMaxWidth().padding(top = 32.dp))
            Text(
                text = "Welcome to Silica Cluster",
                style = MaterialTheme.typography.headlineSmall,
                fontWeight = FontWeight.Bold,
                color = cs.onSurface
            )
            Text(
                text = "Turn this phone into a compute node for your desktop's " +
                    "LLM cluster, or chat through it anywhere.",
                style = MaterialTheme.typography.bodyMedium,
                color = cs.onSurfaceVariant,
                modifier = Modifier.padding(horizontal = 8.dp)
            )

            Surface(
                shape = RoundedCornerShape(16.dp),
                color = cs.surface,
                tonalElevation = 2.dp,
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(top = 8.dp)
            ) {
                Column(
                    modifier = Modifier.padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(10.dp)
                ) {
                    Text(
                        text = "Connect to a master",
                        style = MaterialTheme.typography.titleSmall,
                        color = cs.onSurface
                    )
                    Button(
                        onClick = onScanQr,
                        modifier = Modifier
                            .fillMaxWidth()
                            .testTag("onboarding_scan_qr")
                    ) { Text("Scan desktop QR") }
                    OutlinedButton(
                        onClick = onAutoDetect,
                        modifier = Modifier
                            .fillMaxWidth()
                            .testTag("onboarding_auto_detect")
                    ) { Text("Auto-detect on LAN") }
                    TextButton(
                        onClick = onOpenManualEndpoint,
                        modifier = Modifier
                            .fillMaxWidth()
                            .testTag("onboarding_manual_endpoint")
                    ) { Text("Enter endpoint manually") }
                }
            }

            Spacer(Modifier.fillMaxWidth().weight(1f))
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.End
            ) {
                TextButton(onClick = onDismiss, modifier = Modifier.testTag("onboarding_skip")) {
                    Text("Skip for now", color = Color.Unspecified)
                }
            }
        }
    }
}