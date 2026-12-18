package com.example.service.connect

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
class MasterBeaconParserTest {
    @Test
    fun `parses beacon json with masterPort and authRequired`() {
        val reply = MasterBeaconParser.parseBeaconJson(
            """{"master_port":3000,"masterPort":8080,"authRequired":true}"""
        )
        assertEquals(BeaconReply(port = 8080, authRequired = true), reply)
    }

    @Test
    fun `beacon json falls back to port then default 3000`() {
        assertEquals(BeaconReply(port = 4123, authRequired = false), MasterBeaconParser.parseBeaconJson("""{"port":4123}"""))
        assertEquals(BeaconReply(port = 3000, authRequired = false), MasterBeaconParser.parseBeaconJson("""{}"""))
    }

    @Test
    fun `beacon json rejects malformed bodies and invalid ports`() {
        assertNull(MasterBeaconParser.parseBeaconJson(""))
        assertNull(MasterBeaconParser.parseBeaconJson("not-json"))
        assertNull(MasterBeaconParser.parseBeaconJson("[]"))
        assertNull(MasterBeaconParser.parseBeaconJson("""{"masterPort":0}"""))
        assertNull(MasterBeaconParser.parseBeaconJson("""{"masterPort":70000}"""))
    }

    @Test
    fun `beacon json ignores any secret field from the network`() {
        val parsed = MasterBeaconParser.parseBeaconJson(
            """{"masterPort":3000,"secret":"clusterd-default-hmac-key","authRequired":true}"""
        )
        assertEquals(BeaconReply(port = 3000, authRequired = true), parsed)
    }

    @Test
    fun `udp reply maps sender ip and port to a LAN candidate`() {
        val candidate = MasterBeaconParser.parseUdpReply(
            "CLUSTERD_MASTER:port=3000",
            "192.168.1.25",
        )
        assertEquals("192.168.1.25:3000", candidate?.hostPort)
        assertEquals(MasterCandidateSource.UDP, candidate?.source)
        assertEquals(MasterLinkKind.LAN, candidate?.linkKind)
    }

    @Test
    fun `udp reply supports master_port and ignores secret values`() {
        val candidate = MasterBeaconParser.parseUdpReply(
            "CLUSTERD_MASTER:master_port=8080;secret=should-not-be-trusted",
            "192.168.1.25",
        )
        assertEquals("192.168.1.25:8080", candidate?.hostPort)
        assertEquals(MasterCandidateSource.UDP, candidate?.source)
        assertFalse(candidate!!.hostPort.contains("secret"))
    }

    @Test
    fun `udp reply from loopback becomes a usb loopback candidate`() {
        val candidate = MasterBeaconParser.parseUdpReply("CLUSTERD_MASTER:port=3000", "127.0.0.1")
        assertEquals("127.0.0.1:3000", candidate?.hostPort)
        assertEquals(MasterLinkKind.USB_LOOPBACK, candidate?.linkKind)
        assertTrue(candidate!!.isUsbLoopback)
    }

    @Test
    fun `udp reply rejects foreign packets and blank senders`() {
        assertNull(MasterBeaconParser.parseUdpReply("HELLO:port=3000", "192.168.1.25"))
        assertNull(MasterBeaconParser.parseUdpReply("", "192.168.1.25"))
        assertNull(MasterBeaconParser.parseUdpReply("CLUSTERD_MASTER:port=3000", "  "))
    }

    @Test
    fun `udp reply keeps default port for malformed port values`() {
        val candidate = MasterBeaconParser.parseUdpReply(
            "CLUSTERD_MASTER:port=abc;master_port=99999",
            "192.168.1.25",
        )
        assertEquals("192.168.1.25:3000", candidate?.hostPort)
    }
}
