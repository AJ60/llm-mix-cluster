package com.example.ui.silica.newui

import androidx.compose.material3.MaterialTheme
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import com.example.service.WorkerRunState
import com.example.service.connect.MasterLinkKind
import com.example.service.connect.PairingRequirement
import com.example.ui.silica.ConnectionUiState
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * Smoke tests for the Phase 5 Home screen: each [ConnectionUiState] must render its
 * correct CTA set. The screen is stateless, so no ViewModel is involved.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class SilicaHomeScreenTest {

    @get:Rule
    val compose = createComposeRule()

    private fun connected(sharing: Boolean) = ConnectionUiState.Connected(
        masterHostPort = "192.168.1.7:3000",
        linkKind = MasterLinkKind.LAN,
        sharing = sharing,
        verified = true,
    )

    private fun setContent(connection: ConnectionUiState) {
        compose.setContent {
            MaterialTheme {
                SilicaHomeScreen(
                    connection = connection,
                    workerState = WorkerRunState.STOPPED,
                    activeNodes = 2,
                    onAutoDetect = {},
                    onScanQr = {},
                    onOpenManualEndpoint = {},
                    onToggleShare = {},
                    onOpenNodes = {},
                    onOpenChat = {},
                    onOpenSettings = {},
                    onReconnect = {},
                )
            }
        }
    }

    @Test
    fun `idle not connected shows connect CTAs`() {
        setContent(ConnectionUiState.Idle(searching = false))

        compose.onNodeWithTag("home_cta_auto_detect").assertIsDisplayed()
        compose.onNodeWithTag("home_cta_scan_qr").assertIsDisplayed()
        compose.onNodeWithTag("home_cta_manual_endpoint").assertIsDisplayed()
        compose.onNodeWithTag("home_status_label").assertTextEquals("Not connected")
    }

    @Test
    fun `idle searching shows progress and hides connect CTAs`() {
        setContent(ConnectionUiState.Idle(searching = true))

        compose.onNodeWithTag("home_searching").assertIsDisplayed()
        compose.onAllNodesWithTag("home_cta_auto_detect").assertCountEquals(0)
        compose.onAllNodesWithTag("home_cta_scan_qr").assertCountEquals(0)
    }

    @Test
    fun `connected chat only offers share-on`() {
        setContent(connected(sharing = false))

        compose.onNodeWithTag("home_cta_share").assertIsDisplayed()
        compose.onNodeWithText("Share this phone").assertIsDisplayed()
        compose.onNodeWithTag("home_status_label").assertTextEquals("Connected")
    }

    @Test
    fun `connected sharing offers stop sharing`() {
        setContent(connected(sharing = true))

        compose.onNodeWithTag("home_cta_share").assertIsDisplayed()
        compose.onNodeWithText("Stop sharing this phone").assertIsDisplayed()
        compose.onNodeWithTag("home_status_label").assertTextEquals("Connected · Sharing")
    }

    @Test
    fun `token required shows token CTA only`() {
        setContent(
            ConnectionUiState.PairingRequired("192.168.1.9:3000", PairingRequirement.TOKEN_REQUIRED)
        )

        compose.onNodeWithTag("home_cta_token").assertIsDisplayed()
        compose.onAllNodesWithTag("home_cta_pair_qr").assertCountEquals(0)
        compose.onNodeWithTag("home_status_label").assertTextEquals("API token required")
    }

    @Test
    fun `secure secret required shows pair QR CTA`() {
        setContent(
            ConnectionUiState.PairingRequired(
                "192.168.1.9:3000",
                PairingRequirement.SECURE_SECRET_REQUIRED
            )
        )

        compose.onNodeWithTag("home_cta_pair_qr").assertIsDisplayed()
        compose.onAllNodesWithTag("home_cta_token").assertCountEquals(0)
    }

    @Test
    fun `degraded shows reconnect CTA with reason`() {
        setContent(ConnectionUiState.Degraded("192.168.1.7:3000", "worker crashed"))

        compose.onNodeWithTag("home_cta_reconnect").assertIsDisplayed()
        compose.onNodeWithText("worker crashed").assertIsDisplayed()
    }

    @Test
    fun `failed shows retry and scan qr`() {
        setContent(ConnectionUiState.Failed("No master found"))

        compose.onNodeWithTag("home_cta_retry").assertIsDisplayed()
        compose.onNodeWithTag("home_cta_scan_qr").assertIsDisplayed()
    }
}