package com.example.service.connect

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class DiscoveryPolicyTest {
    private var now = 10_000_000L
    private val policy = DiscoveryPolicy(clock = { now })

    @Test
    fun `healthy remembered master skips all scanning`() {
        assertTrue(policy.shouldSkipScan(rememberedHealthy = true))
        assertFalse(policy.shouldSkipScan(rememberedHealthy = false))
    }

    @Test
    fun `sweep runs only when no candidate answered and not on tether with loopback`() {
        assertFalse(policy.shouldRunSweep(hasAnyCandidate = true, isUsbTetherWithLoopback = false))
        assertFalse(policy.shouldRunSweep(hasAnyCandidate = false, isUsbTetherWithLoopback = true))
        assertTrue(policy.shouldRunSweep(hasAnyCandidate = false, isUsbTetherWithLoopback = false))
    }

    @Test
    fun `sweep is rate limited to one per minute`() {
        assertTrue(policy.shouldRunSweep(hasAnyCandidate = false, isUsbTetherWithLoopback = false))
        policy.markSweep(now)

        now += 59_999L
        assertFalse(policy.shouldRunSweep(hasAnyCandidate = false, isUsbTetherWithLoopback = false))

        now += 1L
        assertTrue(policy.shouldRunSweep(hasAnyCandidate = false, isUsbTetherWithLoopback = false))
    }

    @Test
    fun `reset rate limit allows an explicit immediate rescan`() {
        assertTrue(policy.shouldRunSweep(hasAnyCandidate = false, isUsbTetherWithLoopback = false))
        policy.markSweep(now)
        assertFalse(policy.shouldRunSweep(hasAnyCandidate = false, isUsbTetherWithLoopback = false))

        policy.resetRateLimit()
        assertTrue(policy.shouldRunSweep(hasAnyCandidate = false, isUsbTetherWithLoopback = false))
    }

    @Test
    fun `sweep budget shrinks with elapsed time and clamps at zero`() {
        val start = now
        assertEquals(6_000L, policy.sweepBudgetRemainingMs(start))

        now = start + 2_500L
        assertEquals(3_500L, policy.sweepBudgetRemainingMs(start))

        now = start + 9_000L
        assertEquals(0L, policy.sweepBudgetRemainingMs(start))
    }

    @Test
    fun `only explicit headless provisioning may fabricate a loopback fallback`() {
        assertFalse(policy.allowLegacyLoopbackFallback(headlessProvisioning = false))
        assertTrue(policy.allowLegacyLoopbackFallback(headlessProvisioning = true))
    }

    @Test
    fun `candidate selection prefers loopback then remembered then udp then sweep`() {
        val sweep = candidate("192.168.1.40:3000", MasterCandidateSource.BEACON_SWEEP, rtt = 5)
        val udp = candidate("192.168.1.30:3000", MasterCandidateSource.UDP, rtt = 50)
        val remembered = candidate("192.168.1.20:3000", MasterCandidateSource.REMEMBERED, rtt = 90)
        val loopback = candidate("127.0.0.1:3000", MasterCandidateSource.USB_LOOPBACK, rtt = 400)

        assertEquals(loopback, selectBestCandidate(listOf(sweep, udp, remembered, loopback)))
        assertEquals(remembered, selectBestCandidate(listOf(sweep, udp, remembered)))
        assertEquals(udp, selectBestCandidate(listOf(sweep, udp)))
        assertEquals(sweep, selectBestCandidate(listOf(sweep)))
        assertNull(selectBestCandidate(emptyList()))
    }

    @Test
    fun `ties break by latency then address deterministically`() {
        val slow = candidate("192.168.1.10:3000", MasterCandidateSource.UDP, rtt = 80)
        val fast = candidate("192.168.1.11:3000", MasterCandidateSource.UDP, rtt = 20)
        assertEquals(fast, selectBestCandidate(listOf(slow, fast)))

        val hostB = candidate("192.168.1.11:3000", MasterCandidateSource.UDP, rtt = 20)
        val hostA = candidate("192.168.1.10:3000", MasterCandidateSource.UDP, rtt = 20)
        assertEquals(hostA, selectBestCandidate(listOf(hostB, hostA)))
    }

    private fun candidate(
        hostPort: String,
        source: MasterCandidateSource,
        rtt: Long,
    ) = MasterCandidate(
        hostPort = hostPort,
        linkKind = MasterSessionStore.inferLegacyLinkKind(hostPort),
        source = source,
        rttMs = rtt,
    )
}
