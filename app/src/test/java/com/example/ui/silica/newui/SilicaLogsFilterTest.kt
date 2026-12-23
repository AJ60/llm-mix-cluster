package com.example.ui.silica.newui

import com.example.ui.silica.TerminalLogFilter
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Guards the port of the legacy Command-screen terminal log filters into the new UI
 * shell. [filterLogs] is a pure function, so these are plain unit tests.
 */
class SilicaLogsFilterTest {

    private val logs = listOf(
        "[12:00:00] [rpc] ggml_rpc listener up on :51055",
        "[12:00:01] Master handshake verified over USB",
        "[12:00:02] RAM Guard: MemTotal=7299MB Calibrated SafeCap=3035MB",
        "[12:00:03] Thermal tier BOOST (<40C)",
        "[12:00:04] Auto-Detected Master at 192.168.1.7:3000",
        "[12:00:05] chat turn completed",
    )

    @Test
    fun `ALL returns every log unchanged`() {
        assertEquals(logs, filterLogs(logs, TerminalLogFilter.ALL))
    }

    @Test
    fun `NETWORK keeps master and handshake entries only`() {
        val filtered = filterLogs(logs, TerminalLogFilter.NETWORK)
        assertTrue(filtered.any { it.contains("Master handshake") })
        assertTrue(filtered.any { it.contains("Auto-Detected Master") })
        assertFalse(filtered.any { it.contains("[rpc]") })
        assertFalse(filtered.any { it.contains("RAM Guard") })
    }

    @Test
    fun `GUARD keeps RAM and thermal entries`() {
        val filtered = filterLogs(logs, TerminalLogFilter.GUARD)
        assertTrue(filtered.any { it.contains("RAM Guard") })
        assertTrue(filtered.any { it.contains("Thermal") })
        assertFalse(filtered.any { it.contains("[rpc]") })
    }

    @Test
    fun `RPC keeps rpc and ggml entries only`() {
        val filtered = filterLogs(logs, TerminalLogFilter.RPC)
        assertTrue(filtered.any { it.contains("[rpc]") })
        assertFalse(filtered.any { it.contains("RAM Guard") })
        assertFalse(filtered.any { it.contains("Master handshake") })
    }

    @Test
    fun `supervisor and lmk-backoff tags are filterable`() {
        val tagged = listOf(
            "[12:00:10] [supervisor] reconnecting worker after exit",
            "[12:00:11] [lmk-backoff] stepped safeRamPercent down to 40%",
        )
        val guardFiltered = filterLogs(tagged, TerminalLogFilter.GUARD)
        assertEquals(1, guardFiltered.size)
        assertTrue(guardFiltered.first().contains("[lmk-backoff]"))

        val rpcFiltered = filterLogs(tagged, TerminalLogFilter.RPC)
        assertEquals(2, rpcFiltered.size)
    }

    @Test
    fun `empty logs stay empty for every filter`() {
        TerminalLogFilter.entries.forEach { filter ->
            assertEquals(emptyList<String>(), filterLogs(emptyList(), filter))
        }
    }
}