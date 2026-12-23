package com.example.service.rpc

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class MasterRegistrationLoopTest {
    @Test
    fun parseClaimResponsePrefersPerDeviceToken() {
        val result = MasterRegistrationLoop.parseClaimResponse(
            200,
            """
            {
              "ok": true,
              "endpoint": "192.168.1.25:3000",
              "rpcPort": 50055,
              "singleUseConsumed": true,
              "deviceId": "dev_abc",
              "deviceToken": "sil_dev_per_device",
              "workerControlToken": "sil_wctl_per_device",
              "hmacKey": "hmac_per_device_key",
              "scope": "device"
            }
            """.trimIndent()
        )
        assertTrue(result.ok)
        assertEquals("sil_dev_per_device", result.apiToken)
        assertEquals("sil_wctl_per_device", result.workerControlToken)
        assertEquals("hmac_per_device_key", result.hmacKey)
        assertEquals("192.168.1.25:3000", result.endpoint)
        assertEquals(50055, result.rpcPort)
        assertNull(result.clusterSecret)
        assertEquals(200, result.httpStatus)
    }

    @Test
    fun parseClaimResponseFallsBackToLegacyApiToken() {
        val result = MasterRegistrationLoop.parseClaimResponse(
            200,
            """{"ok":true,"endpoint":"10.0.0.2:3000","apiToken":"legacy-token","clusterSecret":"legacy-secret"}"""
        )
        assertTrue(result.ok)
        assertEquals("legacy-token", result.apiToken)
        assertEquals("legacy-secret", result.clusterSecret)
        assertNull(result.workerControlToken)
    }

    @Test
    fun parseClaimResponseSurfacesRejection() {
        val result = MasterRegistrationLoop.parseClaimResponse(
            410,
            """{"ok":false,"error":"Pairing code already redeemed"}"""
        )
        assertFalse(result.ok)
        assertNull(result.apiToken)
        assertEquals(410, result.httpStatus)
        assertEquals("Pairing code already redeemed", result.error)
    }
}
