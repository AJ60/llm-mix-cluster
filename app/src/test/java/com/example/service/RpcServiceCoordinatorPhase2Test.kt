package com.example.service

import android.content.Context
import android.content.Intent
import androidx.test.core.app.ApplicationProvider
import com.example.service.connect.ConnectFailure
import com.example.service.connect.MasterCandidate
import com.example.service.connect.MasterCandidateSource
import com.example.service.connect.MasterConnectionState
import com.example.service.connect.MasterLinkKind
import com.example.service.connect.MasterSession
import com.example.service.connect.PairingRequirement
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * Phase 2 service-side wiring: the coordinator result -> telemetry mirror that
 * keeps the legacy UI consistent, plus regression guards for the headless
 * action surface that [RpcControlActivity] drives.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class RpcServiceCoordinatorPhase2Test {

    private val service: RpcService by lazy {
        Robolectric.buildService(RpcService::class.java).create().get()
    }

    @Test
    fun `connected LAN session mirrors into telemetry`() = runBlocking {
        service.applyCoordinatorState(
            MasterConnectionState.Connected(
                session = MasterSession(
                    masterHostPort = "192.168.1.7:3000",
                    linkKind = MasterLinkKind.LAN,
                    apiToken = "tok-1",
                ),
                api = null,
                candidate = null,
                sharing = false,
            )
        )

        val tel = RpcService.telemetry.value
        assertEquals("192.168.1.7:3000", tel.pairedMasterAddress)
        assertEquals(false, tel.usbLoopbackOnly)
        assertEquals(false, tel.isScanningMaster)
    }

    @Test
    fun `connected loopback session marks usb only`() = runBlocking {
        service.applyCoordinatorState(
            MasterConnectionState.Connected(
                session = MasterSession(
                    masterHostPort = "127.0.0.1:3000",
                    linkKind = MasterLinkKind.USB_LOOPBACK,
                ),
                api = null,
                candidate = null,
                sharing = false,
            )
        )

        assertEquals(true, RpcService.telemetry.value.usbLoopbackOnly)
        assertEquals("127.0.0.1:3000", RpcService.telemetry.value.pairedMasterAddress)
    }

    @Test
    fun `token required pairing state is surfaced with the host`() = runBlocking {
        service.applyCoordinatorState(
            MasterConnectionState.PairingRequired(
                candidate = MasterCandidate(
                    hostPort = "192.168.1.9:3000",
                    linkKind = MasterLinkKind.LAN,
                    source = MasterCandidateSource.EXPLICIT,
                    authRequired = true,
                ),
                requirement = PairingRequirement.TOKEN_REQUIRED,
            )
        )

        assertEquals(
            "192.168.1.9:3000 (Token Required)",
            RpcService.telemetry.value.pairedMasterAddress
        )
        assertEquals(false, RpcService.telemetry.value.isScanningMaster)
    }

    @Test
    fun `secure secret pairing state is surfaced`() = runBlocking {
        service.applyCoordinatorState(
            MasterConnectionState.PairingRequired(
                candidate = MasterCandidate(
                    hostPort = "192.168.1.9:3000",
                    linkKind = MasterLinkKind.LAN,
                    source = MasterCandidateSource.UDP,
                    authRequired = false,
                ),
                requirement = PairingRequirement.SECURE_SECRET_REQUIRED,
            )
        )

        assertEquals(
            "192.168.1.9:3000 (Pairing Required)",
            RpcService.telemetry.value.pairedMasterAddress
        )
    }

    @Test
    fun `no master found failure clears the paired address`() = runBlocking {
        service.applyCoordinatorState(
            MasterConnectionState.Failed(ConnectFailure.NoMasterFound)
        )

        assertEquals("No Master Found", RpcService.telemetry.value.pairedMasterAddress)
        assertEquals(false, RpcService.telemetry.value.isScanningMaster)
    }

    @Test
    fun `pairing rejected failure keeps the http status`() = runBlocking {
        service.applyCoordinatorState(
            MasterConnectionState.Failed(ConnectFailure.PairingRejected(403, "expired"))
        )

        assertEquals("Pairing Rejected (403)", RpcService.telemetry.value.pairedMasterAddress)
    }

    @Test
    fun `idle state clears the pairing`() = runBlocking {
        service.applyCoordinatorState(MasterConnectionState.Idle)

        assertEquals("Not Paired (:50055 Ready)", RpcService.telemetry.value.pairedMasterAddress)
    }

    @Test
    fun `transient states leave telemetry untouched`() = runBlocking {
        val before = RpcService.telemetry.value.pairedMasterAddress
        service.applyCoordinatorState(MasterConnectionState.Searching(userInitiated = true))
        service.applyCoordinatorState(
            MasterConnectionState.Connecting(
                MasterCandidate(
                    hostPort = "10.0.0.5:3000",
                    linkKind = MasterLinkKind.LAN,
                    source = MasterCandidateSource.UDP,
                )
            )
        )
        assertEquals(before, RpcService.telemetry.value.pairedMasterAddress)
    }

    @Test
    fun `null sticky intent and unknown action do not start the worker pipeline`() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val service = Robolectric.buildService(RpcService::class.java).create().get()
        val stopIntent = Intent(context, RpcService::class.java).apply {
            action = RpcService.ACTION_STOP_FREE_RAM
        }
        service.onStartCommand(stopIntent, 0, 1)
        assertEquals(WorkerRunState.STOPPED, RpcService.telemetry.value.workerState)

        // Sticky service restart (null intent) must not silently start sharing.
        val nullResult = service.onStartCommand(null, 0, 2)
        assertEquals(android.app.Service.START_NOT_STICKY, nullResult)
        assertEquals(WorkerRunState.STOPPED, RpcService.telemetry.value.workerState)

        val unknownIntent = Intent(context, RpcService::class.java).apply {
            action = "com.example.service.action.UNRECOGNIZED"
        }
        val unknownResult = service.onStartCommand(unknownIntent, 0, 3)
        assertEquals(android.app.Service.START_NOT_STICKY, unknownResult)
        assertEquals(WorkerRunState.STOPPED, RpcService.telemetry.value.workerState)
    }

    @Test
    fun `legacy and coordinator action constants stay distinct`() {
        // Headless surface must keep its exact legacy wire values.
        assertEquals("com.example.service.action.START_WORKER", RpcService.ACTION_START_WORKER)
        assertEquals("com.example.service.action.AUTO_DETECT_MASTER", RpcService.ACTION_AUTO_DETECT_MASTER)
        assertEquals("com.example.service.action.PAIR_QR_URI", RpcService.ACTION_PAIR_QR_URI)
        assertEquals("com.example.service.action.TOGGLE_BIND_MODE", RpcService.ACTION_TOGGLE_BIND_MODE)
        assertEquals("com.example.service.action.STOP_FREE_RAM", RpcService.ACTION_STOP_FREE_RAM)
        assertEquals("extra_headless", RpcService.EXTRA_HEADLESS)
        // New coordinator actions are additive and must not collide with legacy ones.
        assertEquals("com.example.service.action.CONNECT", RpcService.ACTION_CONNECT)
        assertEquals("com.example.service.action.PAIR_QR", RpcService.ACTION_PAIR_QR)
        assertEquals("com.example.service.action.SET_SHARE_PHONE", RpcService.ACTION_SET_SHARE_PHONE)
        assertEquals("com.example.service.action.FORGET_MASTER", RpcService.ACTION_FORGET_MASTER)
        assertNotEquals(RpcService.ACTION_PAIR_QR_URI, RpcService.ACTION_PAIR_QR)
        assertNotEquals(RpcService.EXTRA_QR_URI, RpcService.EXTRA_CONNECT_TARGET)
    }

    @Test
    fun `headless qr uri validator only accepts cluster schemes`() {
        assertTrue(RpcControlActivity.isValidQrUri("clusterd://pair?master=192.168.1.5:3000&code=abc"))
        assertTrue(RpcControlActivity.isValidQrUri("silica://pair?master=10.0.0.4:3000"))
        assertFalse(RpcControlActivity.isValidQrUri("http://evil.example.com"))
        assertFalse(RpcControlActivity.isValidQrUri(""))
        assertFalse(RpcControlActivity.isValidQrUri("a".repeat(2049)))
    }

    @Test
    fun `headless rpc port validator rejects privileged and oversized ports`() {
        assertTrue(RpcControlActivity.isValidRpcPort(0))
        assertTrue(RpcControlActivity.isValidRpcPort(50055))
        assertTrue(RpcControlActivity.isValidRpcPort(1024))
        assertFalse(RpcControlActivity.isValidRpcPort(80))
        assertFalse(RpcControlActivity.isValidRpcPort(1023))
        assertFalse(RpcControlActivity.isValidRpcPort(70000))
    }

    @Test
    fun `headless secret validator rejects blank and control characters`() {
        assertTrue(RpcControlActivity.isValidClusterSecret("strong-secret-123"))
        assertFalse(RpcControlActivity.isValidClusterSecret(""))
        assertFalse(RpcControlActivity.isValidClusterSecret("   "))
        assertFalse(RpcControlActivity.isValidClusterSecret("bad\nsecret"))
        assertFalse(RpcControlActivity.isValidClusterSecret("x".repeat(257)))
    }
}