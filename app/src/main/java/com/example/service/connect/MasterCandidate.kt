package com.example.service.connect

/**
 * Where a Master candidate came from. Lower [rank] wins when several answers
 * arrive in the same discovery round.
 */
enum class MasterCandidateSource(val rank: Int) {
    /** Explicit user-entered target or a verified QR pairing result. */
    EXPLICIT(-1),

    /** Master reached through an ADB reverse/forward tunnel at 127.0.0.1. */
    USB_LOOPBACK(0),

    /** The master this phone was already paired with. */
    REMEMBERED(1),

    /** Reply to the UDP discovery broadcast on :50050. */
    UDP(2),

    /** Bounded HTTP /api/cluster/beacon sweep of the local /24. */
    BEACON_SWEEP(3),
}

/**
 * A Master that answered a discovery probe. Discovery never carries a cluster
 * secret: `clusterd` does not broadcast it, and non-loopback registration with
 * the default/blank secret is rejected by the master. Secrets arrive only from
 * QR pairing/claim or the local config.
 */
data class MasterCandidate(
    val hostPort: String,
    val linkKind: MasterLinkKind,
    val source: MasterCandidateSource,
    val authRequired: Boolean = true,
    val rttMs: Long = 0L,
) {
    val isUsbLoopback: Boolean
        get() = linkKind == MasterLinkKind.USB_LOOPBACK
}

/** Deterministic candidate preference: source rank, then latency, then address. */
fun selectBestCandidate(candidates: List<MasterCandidate>): MasterCandidate? =
    candidates.minWithOrNull(
        compareBy<MasterCandidate> { it.source.rank }
            .thenBy { it.rttMs }
            .thenBy { it.hostPort }
    )
