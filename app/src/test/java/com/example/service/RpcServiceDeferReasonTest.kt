package com.example.service

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/**
 * Unit coverage for the Phase 3 supervisor reconnect-defer gate
 * ([RpcService.computeDeferReason]). The gate is a pure mapping from a
 * [DeviceTelemetryState] snapshot to a defer reason, so it is tested without
 * instantiating the [RpcService] or any Android runtime.
 */
class RpcServiceDeferReasonTest {

    @Test
    fun `active memory shed defers reconnect`() {
        val reason = RpcService.computeDeferReason(
            DeviceTelemetryState(workerState = WorkerRunState.SHEDDING_MEMORY)
        )
        assertEquals("memory shedding active (LMK guard)", reason)
    }

    @Test
    fun `thermal throttle defers reconnect`() {
        val reason = RpcService.computeDeferReason(
            DeviceTelemetryState(workerState = WorkerRunState.THROTTLED_THERMAL)
        )
        assertEquals("thermal throttled", reason)
    }

    @Test
    fun `low memory flag defers reconnect`() {
        val reason = RpcService.computeDeferReason(DeviceTelemetryState(isLowMemory = true))
        assertEquals("low memory", reason)
    }

    @Test
    fun `lmk backoff defers reconnect with step count`() {
        val reason = RpcService.computeDeferReason(
            DeviceTelemetryState(recentLmkKill = true, lmkBackoffStepCount = 2)
        )
        assertEquals("LMK backoff active (step 2)", reason)
    }

    @Test
    fun `shedding memory wins over low memory flag`() {
        // workerState is checked first, so an active shed is reported even when the
        // generic low-memory flag is also set.
        val reason = RpcService.computeDeferReason(
            DeviceTelemetryState(
                workerState = WorkerRunState.SHEDDING_MEMORY,
                isLowMemory = true,
                recentLmkKill = true
            )
        )
        assertEquals("memory shedding active (LMK guard)", reason)
    }

    @Test
    fun `healthy running worker does not defer`() {
        assertNull(
            RpcService.computeDeferReason(DeviceTelemetryState(workerState = WorkerRunState.RUNNING_USB))
        )
    }

    @Test
    fun `wifi running worker does not defer`() {
        assertNull(
            RpcService.computeDeferReason(DeviceTelemetryState(workerState = WorkerRunState.RUNNING_WIFI))
        )
    }

    @Test
    fun `stopped worker does not defer`() {
        assertNull(RpcService.computeDeferReason(DeviceTelemetryState(workerState = WorkerRunState.STOPPED)))
    }

    @Test
    fun `probing worker with no pressure does not defer`() {
        assertNull(RpcService.computeDeferReason(DeviceTelemetryState(workerState = WorkerRunState.PROBING)))
    }
}