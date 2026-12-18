package com.example.ui.silica

/** Rate-limits streaming UI publication and Room checkpoints independently. */
internal class ChatStreamCoalescer(
    startMs: Long,
    private val publishIntervalMs: Long = 40L,
    private val checkpointIntervalMs: Long = 250L
) {
    private var lastPublishMs: Long = startMs - publishIntervalMs
    private var lastCheckpointMs: Long = startMs

    fun shouldPublish(nowMs: Long): Boolean {
        if (nowMs - lastPublishMs < publishIntervalMs) return false
        lastPublishMs = nowMs
        return true
    }

    fun shouldCheckpoint(nowMs: Long): Boolean {
        if (nowMs - lastCheckpointMs < checkpointIntervalMs) return false
        lastCheckpointMs = nowMs
        return true
    }
}
