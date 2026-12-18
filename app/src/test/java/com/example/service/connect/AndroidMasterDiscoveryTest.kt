package com.example.service.connect

import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.util.Collections
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class AndroidMasterDiscoveryTest {
    private val beaconOk = """{"masterPort":3000,"authRequired":true}"""

    private class RecordingFetcher(
        private val responder: (String) -> String?,
    ) : BeaconFetcher {
        val requestedUrls: MutableList<String> = Collections.synchronizedList(mutableListOf())
        val calls = AtomicInteger(0)

        override suspend fun fetch(url: String, connectTimeoutMs: Int, readTimeoutMs: Int): String? {
            calls.incrementAndGet()
            requestedUrls.add(url)
            return responder(url)
        }
    }

    @Test
    fun `probeLoopback hits the adb tunnel beacon and returns a usb loopback candidate`() = runBlocking {
        val fetcher = RecordingFetcher { beaconOk }
        val discovery = AndroidMasterDiscovery(
            context = null,
            fetcher = fetcher,
            udpExchange = UdpExchange { _, _, _ -> null },
            localIpv4Provider = { "192.168.1.50" },
            usbTetherActive = { false },
        )

        val candidate = discovery.probeLoopback()

        assertEquals(listOf("http://127.0.0.1:3000/api/cluster/beacon"), fetcher.requestedUrls)
        assertEquals("127.0.0.1:3000", candidate?.hostPort)
        assertEquals(MasterCandidateSource.USB_LOOPBACK, candidate?.source)
        assertEquals(MasterLinkKind.USB_LOOPBACK, candidate?.linkKind)
        assertTrue(candidate?.authRequired == true)
        assertTrue((candidate?.rttMs ?: -1L) >= 0L)
    }

    @Test
    fun `probeHost normalizes a bare host and infers LAN or USB tether`() = runBlocking {
        val fetcher = RecordingFetcher { beaconOk }
        val lanDiscovery = AndroidMasterDiscovery(
            context = null,
            fetcher = fetcher,
            udpExchange = UdpExchange { _, _, _ -> null },
            localIpv4Provider = { "192.168.1.50" },
            usbTetherActive = { false },
        )
        val tetherDiscovery = AndroidMasterDiscovery(
            context = null,
            fetcher = fetcher,
            udpExchange = UdpExchange { _, _, _ -> null },
            localIpv4Provider = { "192.168.42.129" },
            usbTetherActive = { true },
        )

        val lan = lanDiscovery.probeHost(" 192.168.1.9 ", MasterCandidateSource.REMEMBERED)
        val tether = tetherDiscovery.probeHost("192.168.42.1:3000", MasterCandidateSource.UDP)

        assertTrue(fetcher.requestedUrls.contains("http://192.168.1.9:3000/api/cluster/beacon"))
        assertTrue(fetcher.requestedUrls.contains("http://192.168.42.1:3000/api/cluster/beacon"))
        assertEquals("192.168.1.9:3000", lan?.hostPort)
        assertEquals(MasterLinkKind.LAN, lan?.linkKind)
        assertEquals(MasterCandidateSource.REMEMBERED, lan?.source)
        assertEquals(MasterLinkKind.USB_TETHER, tether?.linkKind)
        assertEquals(MasterCandidateSource.UDP, tether?.source)
    }

    @Test
    fun `probeHost respects a non-default port advertised by the beacon`() = runBlocking {
        val fetcher = RecordingFetcher { """{"masterPort":8080,"authRequired":false}""" }
        val discovery = AndroidMasterDiscovery(
            context = null,
            fetcher = fetcher,
            udpExchange = UdpExchange { _, _, _ -> null },
            localIpv4Provider = { "192.168.1.50" },
            usbTetherActive = { false },
        )

        val candidate = discovery.probeHost("192.168.1.9:3000", MasterCandidateSource.REMEMBERED)

        assertEquals("192.168.1.9:8080", candidate?.hostPort)
        assertEquals(false, candidate?.authRequired)
    }

    @Test
    fun `probeHost returns null on transport failure or invalid beacon`() = runBlocking {
        val noResponse = AndroidMasterDiscovery(
            context = null,
            fetcher = RecordingFetcher { null },
            udpExchange = UdpExchange { _, _, _ -> null },
            localIpv4Provider = { "192.168.1.50" },
            usbTetherActive = { false },
        )
        val badBody = AndroidMasterDiscovery(
            context = null,
            fetcher = RecordingFetcher { "not-json" },
            udpExchange = UdpExchange { _, _, _ -> null },
            localIpv4Provider = { "192.168.1.50" },
            usbTetherActive = { false },
        )

        assertNull(noResponse.probeHost("192.168.1.9:3000", MasterCandidateSource.REMEMBERED))
        assertNull(badBody.probeHost("192.168.1.9:3000", MasterCandidateSource.REMEMBERED))
    }

    @Test
    fun `discoverViaUdp confirms the sender through the http beacon`() = runBlocking {
        val exchange = UdpExchange { _, _, _ ->
            UdpDatagram("CLUSTERD_MASTER:port=3000", "192.168.1.7")
        }
        val fetcher = RecordingFetcher { url ->
            if (url == "http://192.168.1.7:3000/api/cluster/beacon") beaconOk else null
        }
        val discovery = AndroidMasterDiscovery(
            context = null,
            fetcher = fetcher,
            udpExchange = exchange,
            localIpv4Provider = { "192.168.1.50" },
            usbTetherActive = { false },
        )

        val candidate = discovery.discoverViaUdp()

        assertEquals("192.168.1.7:3000", candidate?.hostPort)
        assertEquals(MasterCandidateSource.UDP, candidate?.source)
        assertEquals(MasterLinkKind.LAN, candidate?.linkKind)
    }

    @Test
    fun `discoverViaUdp ignores stale responders and loopback replies use the tunnel`() = runBlocking {
        val staleDiscovery = AndroidMasterDiscovery(
            context = null,
            fetcher = RecordingFetcher { null },
            udpExchange = UdpExchange { _, _, _ ->
                UdpDatagram("CLUSTERD_MASTER:port=3000", "192.168.1.7")
            },
            localIpv4Provider = { "192.168.1.50" },
            usbTetherActive = { false },
        )
        val loopbackFetcher = RecordingFetcher { beaconOk }
        val loopbackDiscovery = AndroidMasterDiscovery(
            context = null,
            fetcher = loopbackFetcher,
            udpExchange = UdpExchange { _, _, _ ->
                UdpDatagram("CLUSTERD_MASTER:port=3000", "127.0.0.1")
            },
            localIpv4Provider = { "192.168.1.50" },
            usbTetherActive = { false },
        )

        assertNull(staleDiscovery.discoverViaUdp())
        val candidate = loopbackDiscovery.discoverViaUdp()
        assertEquals(listOf("http://127.0.0.1:3000/api/cluster/beacon"), loopbackFetcher.requestedUrls)
        assertEquals("127.0.0.1:3000", candidate?.hostPort)
        assertEquals(MasterLinkKind.USB_LOOPBACK, candidate?.linkKind)
    }

    @Test
    fun `discoverViaUdp returns null when the exchange times out empty`() = runBlocking {
        val discovery = AndroidMasterDiscovery(
            context = null,
            fetcher = RecordingFetcher { beaconOk },
            udpExchange = UdpExchange { _, _, _ -> null },
            localIpv4Provider = { "192.168.1.50" },
            usbTetherActive = { false },
        )
        assertNull(discovery.discoverViaUdp())
    }

    @Test
    fun `sweepSubnet stops after the first batch that answers`() = runBlocking {
        val targetUrl = "http://192.168.1.7:3000/api/cluster/beacon"
        val fetcher = RecordingFetcher { url -> if (url == targetUrl) beaconOk else null }
        val policy = DiscoveryPolicy(clock = { 1_000L })
        val discovery = AndroidMasterDiscovery(
            context = null,
            fetcher = fetcher,
            udpExchange = UdpExchange { _, _, _ -> null },
            localIpv4Provider = { "192.168.1.50" },
            usbTetherActive = { false },
        )

        val candidate = discovery.sweepSubnet(policy, roundStartedAtMs = 1_000L)

        assertEquals("192.168.1.7:3000", candidate?.hostPort)
        assertEquals(MasterCandidateSource.BEACON_SWEEP, candidate?.source)
        assertEquals(MasterLinkKind.LAN, candidate?.linkKind)
        assertTrue("fetched ${fetcher.calls.get()} hosts", fetcher.calls.get() in 1..32)
        assertTrue(
            fetcher.requestedUrls.all { it == targetUrl || it.startsWith("http://192.168.1.") }
        )
        assertTrue(fetcher.requestedUrls.none { it.contains("192.168.1.50:") })
    }

    @Test
    fun `sweepSubnet returns null without probing when the discovery budget is spent`() = runBlocking {
        val now = AtomicLong(10_000L)
        val fetcher = RecordingFetcher { beaconOk }
        val policy = DiscoveryPolicy(clock = { now.get() })
        val discovery = AndroidMasterDiscovery(
            context = null,
            fetcher = fetcher,
            udpExchange = UdpExchange { _, _, _ -> null },
            localIpv4Provider = { "192.168.1.50" },
            usbTetherActive = { false },
        )

        now.set(10_000L + 6_001L)
        val candidate = discovery.sweepSubnet(policy, roundStartedAtMs = 10_000L)

        assertNull(candidate)
        assertEquals(0, fetcher.calls.get())
    }

    @Test
    fun `sweep host builder prefers dhcp octets, excludes self, and caps the list`() {
        val hosts = AndroidMasterDiscovery.buildSweepHosts("192.168.1.50", maxHosts = 254)

        assertEquals("192.168.1.1", hosts.first())
        assertTrue(hosts.contains("192.168.1.10"))
        assertTrue(hosts.none { it == "192.168.1.50" })
        assertEquals(253, hosts.size)
        assertEquals(hosts.size, hosts.distinct().size)
        assertEquals(5, AndroidMasterDiscovery.buildSweepHosts("192.168.1.50", maxHosts = 5).size)
        assertEquals(emptyList<String>(), AndroidMasterDiscovery.buildSweepHosts("192.168.1.50", maxHosts = 0))
    }

    @Test
    fun `sweep host builder falls back to loopback and emulator targets off lan`() {
        assertEquals(
            listOf("127.0.0.1", "10.0.2.2"),
            AndroidMasterDiscovery.buildSweepHosts("127.0.0.1", maxHosts = 254),
        )
        assertEquals(
            listOf("127.0.0.1", "10.0.2.2"),
            AndroidMasterDiscovery.buildSweepHosts("", maxHosts = 254),
        )
        assertEquals(
            listOf("127.0.0.1"),
            AndroidMasterDiscovery.buildSweepHosts("", maxHosts = 1),
        )
    }

    @Test
    fun `normalizeHostPort appends the default port only when missing`() {
        assertEquals("192.168.1.9:3000", AndroidMasterDiscovery.normalizeHostPort("192.168.1.9"))
        assertEquals("192.168.1.9:8080", AndroidMasterDiscovery.normalizeHostPort("192.168.1.9:8080"))
        assertEquals("127.0.0.1:3000", AndroidMasterDiscovery.normalizeHostPort("  "))
    }
}
