package com.example.ui.silica

import com.example.service.connect.ConnectFailure
import com.example.service.connect.MasterApiSession
import com.example.service.connect.MasterCandidate
import com.example.service.connect.MasterCandidateSource
import com.example.service.connect.MasterConnectionState
import com.example.service.connect.MasterLinkKind
import com.example.service.connect.MasterSession
import com.example.service.connect.PairingRequirement
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** Pure mapping from coordinator state to the new shell's UI projection (Phase 5a). */
class ConnectionUiStateTest {

    @Test
    fun `idle maps to non-searching and transient states map to searching`() {
        assertEquals(ConnectionUiState.Idle(false), connectionUiStateFrom(MasterConnectionState.Idle))
        assertEquals(
            ConnectionUiState.Idle(true),
            connectionUiStateFrom(MasterConnectionState.Searching(userInitiated = true))
        )
        assertEquals(
            ConnectionUiState.Idle(true),
            connectionUiStateFrom(
                MasterConnectionState.Connecting(
                    MasterCandidate("10.0.0.1:3000", MasterLinkKind.LAN, MasterCandidateSource.UDP)
                )
            )
        )
    }

    @Test
    fun `connected maps host port link kind sharing and verified`() {
        val ui = connectionUiStateFrom(
            MasterConnectionState.Connected(
                session = MasterSession("192.168.1.7:3000", MasterLinkKind.LAN, apiToken = "tok"),
                api = MasterApiSession(
                    hostPort = "192.168.1.7:3000",
                    baseUrl = "http://192.168.1.7:3000",
                    candidateUrls = listOf("http://192.168.1.7:3000"),
                    bearerToken = "tok",
                    authRequired = true,
                ),
                candidate = MasterCandidate("192.168.1.7:3000", MasterLinkKind.LAN, MasterCandidateSource.UDP),
                sharing = true,
            )
        ) as ConnectionUiState.Connected

        assertEquals("192.168.1.7:3000", ui.masterHostPort)
        assertEquals(MasterLinkKind.LAN, ui.linkKind)
        assertTrue(ui.sharing)
        assertTrue(ui.verified)
    }

    @Test
    fun `connected without an api session is unverified`() {
        val ui = connectionUiStateFrom(
            MasterConnectionState.Connected(
                session = MasterSession("127.0.0.1:3000", MasterLinkKind.USB_LOOPBACK),
                api = null,
                candidate = null,
                sharing = true,
            )
        ) as ConnectionUiState.Connected

        assertFalse(ui.verified)
        assertTrue(ui.sharing)
    }

    @Test
    fun `pairing required maps host port and requirement`() {
        val ui = connectionUiStateFrom(
            MasterConnectionState.PairingRequired(
                candidate = MasterCandidate("192.168.1.9:3000", MasterLinkKind.LAN, MasterCandidateSource.UDP),
                requirement = PairingRequirement.TOKEN_REQUIRED,
            )
        ) as ConnectionUiState.PairingRequired

        assertEquals("192.168.1.9:3000", ui.masterHostPort)
        assertEquals(PairingRequirement.TOKEN_REQUIRED, ui.requirement)
    }

    @Test
    fun `degraded maps host port and reason`() {
        val ui = connectionUiStateFrom(
            MasterConnectionState.Degraded(
                session = MasterSession("192.168.1.7:3000", MasterLinkKind.LAN),
                api = null,
                candidate = null,
                reason = "worker crashed",
            )
        ) as ConnectionUiState.Degraded

        assertEquals("192.168.1.7:3000", ui.masterHostPort)
        assertEquals("worker crashed", ui.reason)
    }

    @Test
    fun `failures map to readable messages`() {
        assertEquals(
            "No master found",
            (connectionUiStateFrom(MasterConnectionState.Failed(ConnectFailure.NoMasterFound)) as ConnectionUiState.Failed).message
        )
        assertEquals(
            "Master unreachable at 10.0.0.5:3000",
            (connectionUiStateFrom(MasterConnectionState.Failed(ConnectFailure.Unreachable("10.0.0.5:3000"))) as ConnectionUiState.Failed).message
        )
        assertEquals(
            "Invalid QR code",
            (connectionUiStateFrom(MasterConnectionState.Failed(ConnectFailure.InvalidQr)) as ConnectionUiState.Failed).message
        )
        assertEquals(
            "Pairing rejected (403)",
            (connectionUiStateFrom(MasterConnectionState.Failed(ConnectFailure.PairingRejected(403, "expired"))) as ConnectionUiState.Failed).message
        )
        assertEquals(
            "Worker verification failed",
            (connectionUiStateFrom(MasterConnectionState.Failed(ConnectFailure.WorkerVerifyFailed("boom"))) as ConnectionUiState.Failed).message
        )
        assertEquals(
            "weird",
            (connectionUiStateFrom(MasterConnectionState.Failed(ConnectFailure.Unexpected("weird"))) as ConnectionUiState.Failed).message
        )
    }
}