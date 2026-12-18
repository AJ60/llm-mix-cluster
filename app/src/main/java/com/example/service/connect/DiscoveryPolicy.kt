package com.example.service.connect

/** Tunable bounds for one discovery round. All durations are milliseconds. */
data class DiscoveryRuleConfig(
    val rememberedProbeBudgetMs: Long = 1_200L,
    val loopbackProbeBudgetMs: Long = 800L,
    val udpProbeBudgetMs: Long = 1_200L,
    val totalDiscoveryDeadlineMs: Long = 6_000L,
    val sweepConnectTimeoutMs: Int = 400,
    val sweepReadTimeoutMs: Int = 600,
    val sweepMaxConcurrency: Int = 32,
    val sweepMinIntervalMs: Long = 60_000L,
    val sweepMaxHosts: Int = 254,
)

/**
 * Pure decision rules for a discovery round. Owns the sweep rate-limit stamp;
 * all I/O stays in the caller (Android implementation or test fake) so the
 * rules can be exercised without network or Android framework.
 */
class DiscoveryPolicy(
    val config: DiscoveryRuleConfig = DiscoveryRuleConfig(),
    private val clock: () -> Long = System::currentTimeMillis,
) {
    private var lastSweepAtMs: Long? = null

    /**
     * A healthy remembered master needs no scanning at all: no UDP broadcast
     * and no subnet sweep.
     */
    fun shouldSkipScan(rememberedHealthy: Boolean): Boolean = rememberedHealthy

    /**
     * The /24 beacon sweep is the last resort: only when no fast path answered,
     * not on a USB-tethered link that already has a loopback master, and never
     * more often than [DiscoveryRuleConfig.sweepMinIntervalMs].
     */
    fun shouldRunSweep(
        hasAnyCandidate: Boolean,
        isUsbTetherWithLoopback: Boolean,
        nowMs: Long = clock(),
    ): Boolean {
        if (hasAnyCandidate) return false
        if (isUsbTetherWithLoopback) return false
        val last = lastSweepAtMs ?: return true
        return nowMs - last >= config.sweepMinIntervalMs
    }

    fun markSweep(nowMs: Long = clock()) {
        lastSweepAtMs = nowMs
    }

    /** Remaining time inside the sweep portion of the overall discovery deadline. */
    fun sweepBudgetRemainingMs(roundStartedAtMs: Long, nowMs: Long = clock()): Long {
        val elapsed = nowMs - roundStartedAtMs
        return (config.totalDiscoveryDeadlineMs - elapsed).coerceAtLeast(0L)
    }

    /**
     * Only explicit headless/AUTO-detected provisioning may fall back to the
     * legacy "USB ADB tunnel ready" placeholder. Interactive discovery must
     * report "no master found" instead of fabricating a connection.
     */
    fun allowLegacyLoopbackFallback(headlessProvisioning: Boolean): Boolean =
        headlessProvisioning

    /** Test hook: forget the sweep stamp so the next round may sweep again. */
    fun resetRateLimit() {
        lastSweepAtMs = null
    }
}
