package com.example.ui.silica.newui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.net.Uri
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.Send
import androidx.compose.material.icons.outlined.AddComment
import androidx.compose.material.icons.outlined.AddPhotoAlternate
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material.icons.outlined.ContentCopy
import androidx.compose.material.icons.outlined.Forum
import androidx.compose.material.icons.outlined.Language
import androidx.compose.material.icons.outlined.Stop
import androidx.compose.material3.FilterChip
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.example.data.ChatMessageEntity
import com.example.ui.silica.encodeImageUriToDataUrl
import com.example.ui.silica.splitThinkBlocks

/**
 * Chat for the new shell (Phase 5b-3): sessions, messages with live streaming tail,
 * composer with image attach and web tools. Presentation only — all chat logic lives in
 * the ViewModel. Stateless apart from composer drafts, so the rendering is smoke-testable.
 */
@Composable
fun SilicaChatScreen(
    messages: List<ChatMessageEntity>,
    isStreaming: Boolean,
    streamingTokPerSec: Float,
    activeModelName: String,
    connected: Boolean,
    webToolsEnabled: Boolean,
    onSendPrompt: (String, String?) -> Unit,
    onStopStreaming: () -> Unit,
    onToggleWebTools: (Boolean) -> Unit,
    onOpenSessions: () -> Unit,
    onNewSession: () -> Unit,
    onAutoDetect: () -> Unit,
    modifier: Modifier = Modifier
) {
    val cs = MaterialTheme.colorScheme
    val context = LocalContext.current
    var promptText by rememberSaveable { mutableStateOf("") }
    var attachedImageDataUrl by rememberSaveable { mutableStateOf<String?>(null) }
    var attachedImageName by rememberSaveable { mutableStateOf<String?>(null) }
    val listState = rememberLazyListState()

    val imagePickerLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.PickVisualMedia()
    ) { uri: Uri? ->
        if (uri != null) {
            val encoded = encodeImageUriToDataUrl(context, uri)
            if (encoded != null) {
                attachedImageDataUrl = encoded
                attachedImageName = uri.lastPathSegment?.substringAfterLast('/') ?: "image.jpg"
            }
        }
    }

    // Keep the newest message and growing streaming tail visible.
    LaunchedEffect(messages.size, messages.lastOrNull()?.content?.length, isStreaming) {
        if (messages.isNotEmpty()) listState.animateScrollToItem(messages.lastIndex)
    }

    Column(
        modifier = modifier
            .fillMaxSize()
            .imePadding()
            .padding(horizontal = 12.dp, vertical = 10.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp)
    ) {
        ChatHeader(
            activeModelName = activeModelName,
            webToolsEnabled = webToolsEnabled,
            onToggleWebTools = onToggleWebTools,
            onOpenSessions = onOpenSessions,
            onNewSession = onNewSession
        )

        when {
            !connected -> NotConnectedPane(
                onAutoDetect = onAutoDetect,
                modifier = Modifier
                    .weight(1f)
                    .fillMaxWidth()
                    .testTag("chat_not_connected")
            )
            else -> LazyColumn(
                state = listState,
                modifier = Modifier
                    .weight(1f)
                    .fillMaxWidth()
                    .testTag("chat_messages"),
                verticalArrangement = Arrangement.spacedBy(8.dp)
            ) {
                items(messages, key = { it.id }) { message ->
                    MessageBubble(message = message)
                }
            }
        }

        if (isStreaming) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .testTag("chat_streaming_tps"),
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalAlignment = Alignment.CenterVertically
            ) {
                Box(
                    modifier = Modifier
                        .size(8.dp)
                        .background(cs.primary, CircleShape)
                )
                Text(
                    "Streaming · ${"%.1f".format(streamingTokPerSec)} tok/s",
                    style = MaterialTheme.typography.labelMedium,
                    color = cs.onSurfaceVariant
                )
            }
        }

        ChatComposer(
            promptText = promptText,
            onPromptTextChange = { promptText = it },
            attachedImageDataUrl = attachedImageDataUrl,
            attachedImageName = attachedImageName,
            onAttachImage = {
                imagePickerLauncher.launch(
                    PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly)
                )
            },
            onClearAttachment = {
                attachedImageDataUrl = null
                attachedImageName = null
            },
            isStreaming = isStreaming,
            canSend = connected,
            onSend = {
                val outgoing = promptText.trim()
                if (outgoing.isNotEmpty() || attachedImageDataUrl != null) {
                    onSendPrompt(outgoing, attachedImageDataUrl)
                    promptText = ""
                    attachedImageDataUrl = null
                    attachedImageName = null
                }
            },
            onStop = onStopStreaming
        )
    }
}

@Composable
private fun ChatHeader(
    activeModelName: String,
    webToolsEnabled: Boolean,
    onToggleWebTools: (Boolean) -> Unit,
    onOpenSessions: () -> Unit,
    onNewSession: () -> Unit,
) {
    val cs = MaterialTheme.colorScheme
    Surface(
        shape = RoundedCornerShape(14.dp),
        color = cs.surface,
        tonalElevation = 1.dp,
        modifier = Modifier.fillMaxWidth()
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 12.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp)
        ) {
            Column(modifier = Modifier.weight(1f)) {
                Text(
                    text = "Chat",
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.Bold,
                    color = cs.onSurface
                )
                Text(
                    text = activeModelName,
                    style = MaterialTheme.typography.labelSmall,
                    color = cs.onSurfaceVariant
                )
            }
            FilterChip(
                selected = webToolsEnabled,
                onClick = { onToggleWebTools(!webToolsEnabled) },
                label = { Text("Web", style = MaterialTheme.typography.labelSmall) },
                leadingIcon = {
                    Icon(
                        imageVector = Icons.Outlined.Language,
                        contentDescription = null,
                        modifier = Modifier.size(16.dp)
                    )
                },
                modifier = Modifier.testTag("chat_web_tools")
            )
            IconButton(onClick = onOpenSessions, modifier = Modifier.testTag("chat_sessions")) {
                Icon(Icons.Outlined.Forum, contentDescription = "Sessions", tint = cs.onSurfaceVariant)
            }
            IconButton(onClick = onNewSession, modifier = Modifier.testTag("chat_new_session")) {
                Icon(Icons.Outlined.AddComment, contentDescription = "New chat", tint = cs.onSurfaceVariant)
            }
        }
    }
}

@Composable
private fun NotConnectedPane(
    onAutoDetect: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val cs = MaterialTheme.colorScheme
    Surface(
        shape = RoundedCornerShape(16.dp),
        color = cs.surface,
        tonalElevation = 1.dp,
        modifier = modifier
    ) {
        Column(
            modifier = Modifier.padding(24.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(10.dp)
        ) {
            Text(
                text = "Connect to a master to chat",
                style = MaterialTheme.typography.titleMedium,
                color = cs.onSurface
            )
            Text(
                text = "Pair with your desktop or auto-detect a master on the LAN. " +
                    "Messages then route through the cluster.",
                style = MaterialTheme.typography.bodySmall,
                color = cs.onSurfaceVariant
            )
            OutlinedButtonOnSurface(
                label = "Auto-detect master",
                onClick = onAutoDetect,
                tag = "chat_cta_autodetect"
            )
        }
    }
}

@Composable
private fun OutlinedButtonOnSurface(label: String, onClick: () -> Unit, tag: String) {
    androidx.compose.material3.OutlinedButton(
        onClick = onClick,
        modifier = Modifier.testTag(tag)
    ) { Text(label) }
}

@Composable
private fun MessageBubble(message: ChatMessageEntity) {
    val cs = MaterialTheme.colorScheme
    val context = LocalContext.current
    val isUser = message.role == "user"
    val (thinking, answer) = if (isUser) "" to message.content else splitThinkBlocks(message.content)
    val bg = when {
        message.isError -> cs.errorContainer
        isUser -> cs.primaryContainer
        else -> cs.surface
    }
    Column(
        modifier = Modifier.fillMaxWidth(),
        horizontalAlignment = if (isUser) Alignment.End else Alignment.Start
    ) {
        Surface(
            shape = RoundedCornerShape(
                topStart = 16.dp,
                topEnd = 16.dp,
                bottomStart = if (isUser) 16.dp else 4.dp,
                bottomEnd = if (isUser) 4.dp else 16.dp
            ),
            color = bg,
            tonalElevation = if (isUser) 0.dp else 1.dp,
            modifier = Modifier.widthIn(max = 340.dp)
        ) {
            Column(modifier = Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                if (message.isError) {
                    Text(
                        text = "Error",
                        style = MaterialTheme.typography.labelSmall,
                        fontWeight = FontWeight.Bold,
                        color = cs.onErrorContainer
                    )
                }
                if (thinking.isNotBlank()) {
                    Text(
                        text = "Thinking: $thinking",
                        style = MaterialTheme.typography.bodySmall,
                        color = cs.onSurfaceVariant
                    )
                }
                Text(
                    text = answer.ifBlank { message.content },
                    style = MaterialTheme.typography.bodyMedium,
                    color = if (message.isError) cs.onErrorContainer else cs.onSurface
                )
            }
        }
        if (!isUser && message.tokPerSec > 0f) {
            Row(
                modifier = Modifier.padding(top = 2.dp, start = 4.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp)
            ) {
                Text(
                    text = "${"%.1f".format(message.tokPerSec)} tok/s",
                    style = MaterialTheme.typography.labelSmall,
                    color = cs.onSurfaceVariant
                )
                IconButton(
                    onClick = {
                        val clipboard =
                            context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                        clipboard?.setPrimaryClip(
                            ClipData.newPlainText("cluster-reply", answer.ifBlank { message.content })
                        )
                    }
                ) {
                    Icon(
                        imageVector = Icons.Outlined.ContentCopy,
                        contentDescription = "Copy",
                        tint = cs.onSurfaceVariant,
                        modifier = Modifier.size(16.dp)
                    )
                }
            }
        }
    }
}

@Composable
private fun ChatComposer(
    promptText: String,
    onPromptTextChange: (String) -> Unit,
    attachedImageDataUrl: String?,
    attachedImageName: String?,
    onAttachImage: () -> Unit,
    onClearAttachment: () -> Unit,
    isStreaming: Boolean,
    canSend: Boolean,
    onSend: () -> Unit,
    onStop: () -> Unit,
) {
    val cs = MaterialTheme.colorScheme
    Surface(
        shape = RoundedCornerShape(16.dp),
        color = cs.surface,
        tonalElevation = 1.dp,
        modifier = Modifier
            .fillMaxWidth()
            .testTag("chat_composer")
    ) {
        Column(modifier = Modifier.padding(8.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            if (attachedImageDataUrl != null) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .testTag("chat_attachment"),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp)
                ) {
                    Icon(
                        imageVector = Icons.Outlined.AddPhotoAlternate,
                        contentDescription = null,
                        tint = cs.primary,
                        modifier = Modifier.size(16.dp)
                    )
                    Text(
                        text = attachedImageName ?: "image attached",
                        style = MaterialTheme.typography.labelSmall,
                        color = cs.onSurfaceVariant,
                        modifier = Modifier.weight(1f)
                    )
                    IconButton(onClick = onClearAttachment) {
                        Icon(
                            imageVector = Icons.Outlined.Close,
                            contentDescription = "Remove attachment",
                            tint = cs.onSurfaceVariant,
                            modifier = Modifier.size(18.dp)
                        )
                    }
                }
            }
            Row(verticalAlignment = Alignment.Bottom, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                IconButton(onClick = onAttachImage, modifier = Modifier.testTag("chat_attach_image")) {
                    Icon(
                        imageVector = Icons.Outlined.AddPhotoAlternate,
                        contentDescription = "Attach image",
                        tint = cs.onSurfaceVariant
                    )
                }
                OutlinedTextField(
                    value = promptText,
                    onValueChange = onPromptTextChange,
                    placeholder = { Text("Ask the cluster…", style = MaterialTheme.typography.bodyMedium) },
                    modifier = Modifier
                        .weight(1f)
                        .testTag("chat_prompt_input"),
                    maxLines = 4,
                    shape = RoundedCornerShape(14.dp)
                )
                if (isStreaming) {
                    IconButton(onClick = onStop, modifier = Modifier.testTag("chat_stop")) {
                        Icon(
                            imageVector = Icons.Outlined.Stop,
                            contentDescription = "Stop streaming",
                            tint = cs.error
                        )
                    }
                } else {
                    IconButton(
                        onClick = onSend,
                        enabled = canSend,
                        modifier = Modifier.testTag("chat_send")
                    ) {
                        Icon(
                            imageVector = Icons.AutoMirrored.Outlined.Send,
                            contentDescription = "Send",
                            tint = if (canSend) cs.primary else cs.onSurfaceVariant
                        )
                    }
                }
            }
        }
    }
}