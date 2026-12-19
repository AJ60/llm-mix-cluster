package com.example.ui.silica.newui

import androidx.compose.material3.MaterialTheme
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import com.example.data.ChatMessageEntity
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** Smoke tests for the Phase 5b-3 chat screen (stateless, no ViewModel). */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class SilicaChatScreenTest {

    @get:Rule
    val compose = createComposeRule()

    private fun msg(
        id: Long,
        role: String,
        content: String,
        tokPerSec: Float = 0f,
        isError: Boolean = false,
    ) = ChatMessageEntity(
        id = id,
        sessionId = 1L,
        role = role,
        content = content,
        tokPerSec = tokPerSec,
        isError = isError
    )

    private fun setContent(
        messages: List<ChatMessageEntity>,
        connected: Boolean = true,
        isStreaming: Boolean = false,
    ) {
        compose.setContent {
            MaterialTheme {
                SilicaChatScreen(
                    messages = messages,
                    isStreaming = isStreaming,
                    streamingTokPerSec = 14.2f,
                    activeModelName = "Qwen2.5-7B-Instruct",
                    connected = connected,
                    webToolsEnabled = false,
                    onSendPrompt = { _, _ -> },
                    onStopStreaming = {},
                    onToggleWebTools = {},
                    onOpenSessions = {},
                    onNewSession = {},
                    onAutoDetect = {},
                )
            }
        }
    }

    @Test
    fun `not connected shows connect pane and auto-detect CTA`() {
        setContent(messages = emptyList(), connected = false)

        compose.onNodeWithTag("chat_not_connected").assertIsDisplayed()
        compose.onNodeWithTag("chat_cta_autodetect").assertIsDisplayed()
        compose.onAllNodesWithTag("chat_messages").assertCountEquals(0)
    }

    @Test
    fun `connected renders user and assistant bubbles with tok per second`() {
        setContent(
            listOf(
                msg(1, "user", "What is the cluster throughput?"),
                msg(2, "assistant", "About 12.5 tokens per second.", tokPerSec = 12.5f)
            )
        )

        compose.onNodeWithText("What is the cluster throughput?").assertIsDisplayed()
        compose.onNodeWithText("About 12.5 tokens per second.").assertIsDisplayed()
        compose.onNodeWithText("12.5 tok/s").assertIsDisplayed()
    }

    @Test
    fun `assistant think blocks render separated from the answer`() {
        // Built from pieces so the literal markers can never be stripped in transit.
        val openThink = "<" + "think" + ">"
        val closeThink = "<" + "/" + "think" + ">"
        setContent(
            listOf(
                msg(
                    1,
                    "assistant",
                    openThink + "some reasoning here" + closeThink + "Final answer text.",
                    tokPerSec = 9.0f
                )
            )
        )

        compose.onNodeWithText("Thinking: some reasoning here").assertIsDisplayed()
        compose.onNodeWithText("Final answer text.").assertIsDisplayed()
    }

    @Test
    fun `error assistant message renders error styling`() {
        setContent(
            listOf(msg(1, "assistant", "Master HTTP 503", isError = true))
        )

        compose.onNodeWithText("Error").assertIsDisplayed()
        compose.onNodeWithText("Master HTTP 503").assertIsDisplayed()
    }

    @Test
    fun `streaming state shows tok per second row and stop button`() {
        setContent(
            listOf(msg(1, "user", "hi")),
            connected = true,
            isStreaming = true
        )

        compose.onNodeWithTag("chat_streaming_tps").assertIsDisplayed()
        compose.onNodeWithTag("chat_stop").assertIsDisplayed()
        compose.onAllNodesWithTag("chat_send").assertCountEquals(0)
    }
}