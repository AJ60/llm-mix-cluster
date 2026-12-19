package com.example

import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import com.example.ui.silica.forceLegacyUiForTest
import org.junit.After
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * Real MainActivity launch and cross-tab navigation smoke test verifying that
 * SilicaClusterTheme, Room, DataStore, ViewModel wiring, and Cluster Tensor Cache Dashboard
 * initialize and respond end-to-end without crashes. Exercises the legacy 3-tab shell
 * (retained behind `-PsilicaNewUi=false`), forced via the test seam.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class MainActivityEndToEndTest {

    init {
        // The compose rule creates the activity (and its ViewModel, which computes
        // the useNewUi initial value) before @Before methods run, so force the legacy
        // shell at instance-creation time instead.
        forceLegacyUiForTest = true
    }

    @get:Rule
    val activityRule = createAndroidComposeRule<MainActivity>()

    @After
    fun resetShellForcing() {
        forceLegacyUiForTest = false
    }

    @Test
    fun mainActivityLaunchesAndNavigatesAcrossCommandClusterAndChatTabs() {
        activityRule.waitForIdle()

        // Switch to Cluster tab and scroll to Tensor Cache Dashboard
        activityRule.onNodeWithTag("nav_bar_silica_cluster").performClick()
        activityRule.waitForIdle()
        activityRule.waitUntil(5_000L) {
            activityRule.onAllNodesWithTag("cluster_screen_list").fetchSemanticsNodes().isNotEmpty()
        }
        activityRule.onNodeWithTag("cluster_screen_list")
            .performScrollToNode(hasTestTag("tensor_cache_dashboard"))
        activityRule.waitForIdle()
        activityRule.onNodeWithTag("tensor_cache_dashboard").assertExists()

        // Switch to Chat tab and back to Command tab cleanly
        activityRule.onNodeWithTag("nav_bar_silica_chat").performClick()
        activityRule.waitForIdle()
        activityRule.onNodeWithTag("nav_bar_silica_command").performClick()
        activityRule.waitForIdle()
    }
}
