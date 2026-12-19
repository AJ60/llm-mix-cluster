package com.example.ui.silica.newui

import androidx.compose.material3.MaterialTheme
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextReplacement
import com.example.data.SilicaEngineConfig
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference

/** Smoke tests for the Phase 5b-4 Settings screen and Onboarding overlay. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34], qualifiers = "w1000dp-h2000dp")
class SilicaSettingsOnboardingTest {

    @get:Rule
    val compose = createComposeRule()

    // ---- Settings ----

    private fun settingsContent(
        config: SilicaEngineConfig = SilicaEngineConfig(),
        isDebugBuild: Boolean = false,
        onForget: () -> Unit = {},
        onSetOverride: (Boolean) -> Unit = {},
        onSaveInference: (Float, String) -> Unit = { _, _ -> },
    ) {
        compose.setContent {
            MaterialTheme {
                SilicaSettingsScreen(
                    config = config,
                    isDebugBuild = isDebugBuild,
                    onOpenEndpoint = {},
                    onShowPairingQr = {},
                    onForgetMaster = onForget,
                    onSaveInference = onSaveInference,
                    onToggleTheme = {},
                    onSetNewUiOverride = onSetOverride,
                )
            }
        }
    }

    @Test
    fun `settings renders master actions and hides dev toggle in release`() {
        settingsContent(isDebugBuild = false)

        compose.onNodeWithTag("settings_endpoint").assertIsDisplayed()
        compose.onNodeWithTag("settings_pairing_qr").assertIsDisplayed()
        compose.onNodeWithTag("settings_forget").assertIsDisplayed()
        // Dev toggle hidden in release builds.
        assertTrue(
            compose.onAllNodesWithTag("settings_new_ui_override").fetchSemanticsNodes().isEmpty()
        )
    }

    @Test
    fun `debug build shows the new ui override toggle`() {
        settingsContent(config = SilicaEngineConfig(newUiOverride = true), isDebugBuild = true)

        compose.onNodeWithTag("settings_new_ui_override").assertIsDisplayed()
    }

    @Test
    fun `forget master fires callback on open`() {
        val forgotten = AtomicBoolean(false)
        settingsContent(isDebugBuild = false, onForget = { forgotten.set(true) })

        compose.onNodeWithTag("settings_forget").performClick()

        assertTrue(forgotten.get())
    }

    @Test
    fun `inference apply fires with edited prompt`() {
        val savedPrompt = AtomicReference<String?>(null)
        settingsContent(
            config = SilicaEngineConfig(systemPrompt = "base"),
            isDebugBuild = false,
            onSaveInference = { _, prompt -> savedPrompt.set(prompt) }
        )

        // The Apply button only renders once the draft is dirty — replace the prompt.
        compose.onNodeWithTag("settings_system_prompt").performTextReplacement("custom prompt")
        compose.waitForIdle()
        compose.onNodeWithTag("settings_inference_apply").assertIsDisplayed()
        compose.onNodeWithTag("settings_inference_apply").performClick()
        compose.waitForIdle()

        assertTrue(
            "saved prompt was '${savedPrompt.get()}'",
            savedPrompt.get() == "custom prompt"
        )
    }

    // ---- Onboarding ----

    private fun onboardingContent(onDismiss: () -> Unit = {}) {
        compose.setContent {
            MaterialTheme {
                SilicaOnboardingOverlay(
                    onScanQr = {},
                    onAutoDetect = {},
                    onOpenManualEndpoint = {},
                    onDismiss = onDismiss,
                )
            }
        }
    }

    @Test
    fun `onboarding shows all three connect paths and skip`() {
        onboardingContent()

        compose.onNodeWithTag("onboarding_scan_qr").assertIsDisplayed()
        compose.onNodeWithTag("onboarding_auto_detect").assertIsDisplayed()
        compose.onNodeWithTag("onboarding_manual_endpoint").assertIsDisplayed()
        compose.onNodeWithTag("onboarding_skip").assertIsDisplayed()
    }

    @Test
    fun `onboarding skip fires dismiss`() {
        val dismissed = AtomicBoolean(false)
        onboardingContent(onDismiss = { dismissed.set(true) })

        compose.onNodeWithTag("onboarding_skip").performClick()

        assertTrue(dismissed.get())
    }
}