package com.example.ui.silica

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ChatStreamCoalescerTest {
    @Test
    fun `publishes immediately and checkpoints at most four times per second`() {
        val gate = ChatStreamCoalescer(startMs = 1_000L)

        assertTrue(gate.shouldPublish(1_000L))
        assertFalse(gate.shouldPublish(1_020L))
        assertTrue(gate.shouldPublish(1_040L))

        assertFalse(gate.shouldCheckpoint(1_040L))
        assertFalse(gate.shouldCheckpoint(1_249L))
        assertTrue(gate.shouldCheckpoint(1_250L))
        assertFalse(gate.shouldCheckpoint(1_300L))
        assertTrue(gate.shouldCheckpoint(1_500L))
    }
}
