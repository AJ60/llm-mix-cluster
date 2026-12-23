package com.example.service.connect

import android.content.Context
import android.net.wifi.WifiManager
import com.example.service.rpc.MasterRegistrationLoop
import com.example.service.rpc.WorkerNetworkSelector
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import org.json.JSONObject
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.HttpURLConnection
import java.net.InetAddress
import java.net.URL
import java.nio.charset.StandardCharsets

/**
 * Discovery I/O seam. The coordinator and tests depend on this interface; the
 * Android implementation ([AndroidMasterDiscovery]) owns HTTP and UDP.
 */
interface MasterDiscovery {
    /** Probes the ADB reverse-tunneled master beacon at 127.0.0.1:3000. */
    suspend fun probeLoopback(): MasterCandidate?

    /** Probes the HTTP beacon of one explicit host:port. */
    suspend fun probeHost(hostPort: String, source: MasterCandidateSource): MasterCandidate?

    /** Broadcasts CLUSTERD_DISCOVER on UDP :50050 and confirms the reply via HTTP. */
    suspend fun discoverViaUdp(): MasterCandidate?

    /** Bounded /24 HTTP beacon sweep; null when nothing answers inside the budget. */
    suspend fun sweepSubnet(policy: DiscoveryPolicy, roundStartedAtMs: Long): MasterCandidate?
}

/** Parsed HTTP `/api/cluster/beacon` reply. Deliberately has no secret field. */
data class BeaconReply(
    val port: Int,
    val authRequired: Boolean,
)

/**
 * Pure parsers for both discovery reply formats. `clusterd` never broadcasts
 * the cluster secret, so any `secret=`/`"secret"` value in a reply is ignored.
 */
object MasterBeaconParser {
    private const val DEFAULT_PORT = 3000

    fun parseBeaconJson(body: String): BeaconReply? {
        val json = runCatching { JSONObject(body) }.getOrNull() ?: return null
        val port = json.optInt("masterPort", json.optInt("port", DEFAULT_PORT))
        if (port !in 1..65535) return null
        return BeaconReply(
            port = port,
            authRequired = json.optBoolean("authRequired", false),
        )
    }

    /** Parses `CLUSTERD_MASTER:port=3000;...`; other keys (including `secret`) are ignored. */
    fun parseUdpReply(reply: String, senderIp: String): MasterCandidate? {
        val trimmed = reply.trim()
        if (!trimmed.startsWith("CLUSTERD_MASTER:")) return null
        val ip = senderIp.trim().takeIf { it.isNotEmpty() } ?: return null
        var port = DEFAULT_PORT
        for (kv in trimmed.removePrefix("CLUSTERD_MASTER:").split(';')) {
            val idx = kv.indexOf('=')
            if (idx <= 0) continue
            val key = kv.substring(0, idx).trim()
            val value = kv.substring(idx + 1).trim()
            if (key == "port" || key == "master_port") {
                value.toIntOrNull()?.takeIf { it in 1..65535 }?.let { port = it }
            }
        }
        val hostPort = MasterRegistrationLoop.formatHostPort(ip, port)
        return MasterCandidate(
            hostPort = hostPort,
            linkKind = MasterSessionStore.inferLegacyLinkKind(hostPort),
            source = MasterCandidateSource.UDP,
        )
    }
}

/** HTTP GET seam so sweep/probe composition is testable without sockets. */
fun interface BeaconFetcher {
    /** Returns the response body for a 2xx reply, or null on any failure. */
    suspend fun fetch(url: String, connectTimeoutMs: Int, readTimeoutMs: Int): String?
}

data class UdpTarget(val host: String, val port: Int)

data class UdpDatagram(val reply: String, val senderIp: String)

/** UDP exchange seam so the discovery round is testable without a network. */
fun interface UdpExchange {
    suspend fun exchange(payload: String, targets: List<UdpTarget>, timeoutMs: Int): UdpDatagram?
}

object HttpUrlConnectionBeaconFetcher : BeaconFetcher {
    override suspend fun fetch(url: String, connectTimeoutMs: Int, readTimeoutMs: Int): String? =
        withContext(Dispatchers.IO) {
            runCatching {
                val conn = (URL(url).openConnection() as HttpURLConnection).apply {
                    requestMethod = "GET"
                    connectTimeout = connectTimeoutMs
                    readTimeout = readTimeoutMs
                    setRequestProperty("Accept", "application/json")
                }
                try {
                    if (conn.responseCode in 200..299) {
                        conn.inputStream.bufferedReader(StandardCharsets.UTF_8).use { it.readText() }
                    } else {
                        null
                    }
                } finally {
                    conn.disconnect()
                }
            }.getOrNull()
        }
}

class AndroidUdpExchange(private val context: Context?) : UdpExchange {
    override suspend fun exchange(
        payload: String,
        targets: List<UdpTarget>,
        timeoutMs: Int,
    ): UdpDatagram? = withContext(Dispatchers.IO) {
        // Acquire WifiManager.MulticastLock so OEM Wi-Fi power savers do not drop
        // UDP broadcast replies.
        val wifiManager = context?.applicationContext
            ?.getSystemService(Context.WIFI_SERVICE) as? WifiManager
        val multicastLock = runCatching {
            wifiManager?.createMulticastLock("silica_cluster_udp_discover")?.apply {
                setReferenceCounted(false)
                acquire()
            }
        }.getOrNull()

        try {
            DatagramSocket().use { udp ->
                udp.broadcast = true
                udp.soTimeout = timeoutMs
                val bytes = payload.toByteArray(StandardCharsets.UTF_8)
                for (target in targets) {
                    runCatching {
                        val packet = DatagramPacket(
                            bytes,
                            bytes.size,
                            InetAddress.getByName(target.host),
                            target.port,
                        )
                        udp.send(packet)
                    }
                }
                val recvBuf = ByteArray(256)
                val recvPacket = DatagramPacket(recvBuf, recvBuf.size)
                if (runCatching { udp.receive(recvPacket) }.isSuccess) {
                    UdpDatagram(
                        reply = String(recvPacket.data, 0, recvPacket.length, StandardCharsets.UTF_8),
                        senderIp = recvPacket.address?.hostAddress ?: "127.0.0.1",
                    )
                } else {
                    null
                }
            }
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            null
        } finally {
            runCatching {
                if (multicastLock?.isHeld == true) multicastLock.release()
            }
        }
    }
}

class AndroidMasterDiscovery(
    context: Context?,
    private val fetcher: BeaconFetcher = HttpUrlConnectionBeaconFetcher,
    private val udpExchange: UdpExchange = AndroidUdpExchange(context),
    private val localIpv4Provider: () -> String = { WorkerNetworkSelector.detectLocalLanIpv4() },
    private val usbTetherActive: () -> Boolean = {
        WorkerNetworkSelector.hasActiveUsbTetheringInterface()
    },
) : MasterDiscovery {

    override suspend fun probeLoopback(): MasterCandidate? =
        probeEndpoint(LOOPBACK_HOST_PORT, MasterCandidateSource.USB_LOOPBACK, 400, 600)

    override suspend fun probeHost(
        hostPort: String,
        source: MasterCandidateSource,
    ): MasterCandidate? =
        probeEndpoint(normalizeHostPort(hostPort), source, 600, 800)

    override suspend fun discoverViaUdp(): MasterCandidate? {
        val datagram = udpExchange.exchange(
            payload = "CLUSTERD_DISCOVER",
            targets = listOf(
                UdpTarget("255.255.255.255", DISCOVERY_UDP_PORT),
                UdpTarget("10.0.2.2", DISCOVERY_UDP_PORT),
                UdpTarget("127.0.0.1", DISCOVERY_UDP_PORT),
            ),
            timeoutMs = 900,
        ) ?: return null
        val candidate = MasterBeaconParser.parseUdpReply(datagram.reply, datagram.senderIp)
            ?: return null
        // Match the legacy flow: confirm the UDP answer via the HTTP beacon so a
        // stale responder cannot produce a candidate that is not serving HTTP.
        return if (MasterSessionStore.isLoopbackHostPort(candidate.hostPort)) {
            probeLoopback()
        } else {
            probeHost(candidate.hostPort, MasterCandidateSource.UDP)
        }
    }

    override suspend fun sweepSubnet(
        policy: DiscoveryPolicy,
        roundStartedAtMs: Long,
    ): MasterCandidate? {
        val budgetMs = policy.sweepBudgetRemainingMs(roundStartedAtMs)
        if (budgetMs <= 0L) return null
        val hosts = buildSweepHosts(localIpv4Provider(), policy.config.sweepMaxHosts)
        if (hosts.isEmpty()) return null
        val config = policy.config
        return withTimeoutOrNull(budgetMs) {
            var found: MasterCandidate? = null
            for (batch in hosts.chunked(config.sweepMaxConcurrency)) {
                if (found != null) break
                val hits = coroutineScope {
                    batch.map { host ->
                        async {
                            probeEndpoint(
                                hostPort = "$host:$DEFAULT_MASTER_PORT",
                                source = MasterCandidateSource.BEACON_SWEEP,
                                connectTimeoutMs = config.sweepConnectTimeoutMs,
                                readTimeoutMs = config.sweepReadTimeoutMs,
                            )
                        }
                    }.awaitAll().filterNotNull()
                }
                if (hits.isNotEmpty()) {
                    found = selectBestCandidate(hits)
                }
            }
            found
        }
    }

    private suspend fun probeEndpoint(
        hostPort: String,
        source: MasterCandidateSource,
        connectTimeoutMs: Int,
        readTimeoutMs: Int,
    ): MasterCandidate? {
        val (host, _) = MasterRegistrationLoop.splitHostPort(hostPort, DEFAULT_MASTER_PORT)
        val startedAt = System.currentTimeMillis()
        val body = fetcher.fetch(
            url = "http://$hostPort/api/cluster/beacon",
            connectTimeoutMs = connectTimeoutMs,
            readTimeoutMs = readTimeoutMs,
        ) ?: return null
        val reply = MasterBeaconParser.parseBeaconJson(body) ?: return null
        val resolvedHostPort = MasterRegistrationLoop.formatHostPort(host, reply.port)
        return MasterCandidate(
            hostPort = resolvedHostPort,
            linkKind = linkKindFor(resolvedHostPort, source),
            source = source,
            authRequired = reply.authRequired,
            rttMs = (System.currentTimeMillis() - startedAt).coerceAtLeast(0L),
        )
    }

    private fun linkKindFor(hostPort: String, source: MasterCandidateSource): MasterLinkKind =
        when {
            source == MasterCandidateSource.USB_LOOPBACK -> MasterLinkKind.USB_LOOPBACK
            MasterSessionStore.isLoopbackHostPort(hostPort) -> MasterLinkKind.USB_LOOPBACK
            runCatching { usbTetherActive() }.getOrDefault(false) -> MasterLinkKind.USB_TETHER
            else -> MasterLinkKind.LAN
        }

    companion object {
        const val LOOPBACK_HOST_PORT = "127.0.0.1:3000"
        const val DEFAULT_MASTER_PORT = 3000
        const val DISCOVERY_UDP_PORT = 50050

        fun normalizeHostPort(raw: String): String {
            val trimmed = raw.trim()
            if (trimmed.isEmpty()) return LOOPBACK_HOST_PORT
            val (host, port) = MasterRegistrationLoop.splitHostPort(trimmed, DEFAULT_MASTER_PORT)
            return MasterRegistrationLoop.formatHostPort(host, port)
        }

        /**
         * Orders sweep targets: common host/DHCP octets first, then the rest of
         * the /24, capped at [maxHosts]. Non-/24 hosts fall back to the legacy
         * loopback + emulator targets.
         */
        fun buildSweepHosts(localIpv4: String, maxHosts: Int): List<String> {
            if (maxHosts <= 0) return emptyList()
            val parts = localIpv4.split(".")
            if (parts.size == 4 && localIpv4 != "127.0.0.1" && parts.all { it.toIntOrNull() != null }) {
                val prefix = "${parts[0]}.${parts[1]}.${parts[2]}"
                val selfOctet = parts[3].toIntOrNull() ?: -1
                val priority = listOf(1, 2, 10, 11, 12, 20, 50, 100, 101, 102, 103, 104, 105, 110, 120, 150, 200, 254)
                return (priority + (1..254).toList())
                    .distinct()
                    .filter { it != selfOctet }
                    .take(maxHosts)
                    .map { oct -> "$prefix.$oct" }
            }
            return listOf("127.0.0.1", "10.0.2.2").take(maxHosts)
        }
    }
}
