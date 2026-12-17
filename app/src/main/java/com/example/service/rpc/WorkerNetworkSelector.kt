package com.example.service.rpc

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest

/**
 * Selects the worker's advertised IP and transport label across tiered interfaces:
 * eth/en > ncm/rndis/usb > 127.0.0.1 (when usbOnly) > wlan (excluding p2p) / Wi-Fi Direct GO.
 */
object WorkerNetworkSelector {
    data class TieredInterfaceCandidate(
        val ifaceName: String,
        val ipv4: String,
        val isLoopback: Boolean,
        val isUp: Boolean
    )

    fun resolveTieredAddressFromInterfaces(
        candidates: List<TieredInterfaceCandidate>,
        usbOnly: Boolean
    ): Pair<String, String>? {
        val active = candidates.filter { it.isUp && it.ipv4.isNotBlank() && !it.ipv4.contains(":") }
        val tier1Eth = active.firstOrNull { c ->
            val n = c.ifaceName.lowercase()
            !c.isLoopback && (n.startsWith("eth") || n.startsWith("en"))
        }
        if (tier1Eth != null) return tier1Eth.ipv4 to "Ethernet 1G Switch"

        val tier2Rndis = active.firstOrNull { c ->
            val n = c.ifaceName.lowercase()
            !c.isLoopback && (n.startsWith("ncm") || n.startsWith("rndis") || n.startsWith("usb"))
        }
        if (tier2Rndis != null) return tier2Rndis.ipv4 to "USB RNDIS"

        if (usbOnly) {
            return "127.0.0.1" to "USB-C Tunnel"
        }

        val tier4Wifi = active.firstOrNull { c ->
            val n = c.ifaceName.lowercase()
            !c.isLoopback && !n.contains("p2p") && n.startsWith("wlan")
        }
        if (tier4Wifi != null) return tier4Wifi.ipv4 to "Wi-Fi LAN"

        val tier4P2pGo = active.firstOrNull { c -> c.ipv4 == "192.168.49.1" }
        if (tier4P2pGo != null) return tier4P2pGo.ipv4 to "Wi-Fi LAN"

        val anyNonLoopback = active.firstOrNull { !it.isLoopback && !it.ifaceName.lowercase().contains("p2p") }
        return anyNonLoopback?.let { it.ipv4 to "Wi-Fi LAN" }
    }

    fun hasActiveUsbTetheringInterface(): Boolean = runCatching {
        val ifaces = java.net.NetworkInterface.getNetworkInterfaces()
        while (ifaces != null && ifaces.hasMoreElements()) {
            val nif = ifaces.nextElement()
            val name = (nif.name ?: "").lowercase()
            val up = runCatching { nif.isUp }.getOrDefault(false)
            if (up && (name.startsWith("ncm") || name.startsWith("rndis") || name.startsWith("usb"))) {
                val addrs = nif.inetAddresses
                while (addrs.hasMoreElements()) {
                    if (addrs.nextElement() is java.net.Inet4Address) {
                        return@runCatching true
                    }
                }
            }
        }
        false
    }.getOrDefault(false)

    fun shouldSuggestUsbTetheringBoost(usbBridgeOnly: Boolean, linkType: String): Boolean {
        val lower = linkType.lowercase()
        val alreadyTethered = lower.contains("rndis") || lower.contains("ncm") || lower.contains("ethernet")
        return (usbBridgeOnly || lower.contains("usb-c tunnel")) &&
            !alreadyTethered &&
            !hasActiveUsbTetheringInterface()
    }

    fun detectLocalLanIpv4(targetHost: String = "192.168.1.1"): String {
        return runCatching {
            java.net.DatagramSocket().use { sock ->
                sock.connect(java.net.InetAddress.getByName(targetHost), 80)
                val ip = sock.localAddress?.hostAddress
                if (!ip.isNullOrBlank() && ip != "0.0.0.0" && !ip.contains(":")) ip else "127.0.0.1"
            }
        }.getOrDefault("127.0.0.1")
    }

    fun resolveTieredInterfaceAddress(
        usbOnly: Boolean,
        targetHost: String = "192.168.1.1"
    ): Pair<String, String> {
        val snapshot = runCatching {
            val list = mutableListOf<TieredInterfaceCandidate>()
            val ifaces = java.net.NetworkInterface.getNetworkInterfaces()
            while (ifaces != null && ifaces.hasMoreElements()) {
                val nif = ifaces.nextElement()
                val isUp = runCatching { nif.isUp }.getOrDefault(false)
                val isLoopback = runCatching { nif.isLoopback }.getOrDefault(false)
                val addrs = nif.inetAddresses
                while (addrs.hasMoreElements()) {
                    val addr = addrs.nextElement()
                    if (addr is java.net.Inet4Address) {
                        list.add(
                            TieredInterfaceCandidate(
                                ifaceName = nif.name ?: "",
                                ipv4 = addr.hostAddress ?: "",
                                isLoopback = isLoopback || addr.isLoopbackAddress,
                                isUp = isUp
                            )
                        )
                    }
                }
            }
            list
        }.getOrDefault(emptyList())
        resolveTieredAddressFromInterfaces(snapshot, usbOnly)?.let { return it }
        if (usbOnly) return "127.0.0.1" to "USB-C Tunnel"
        val udpLan = detectLocalLanIpv4(targetHost)
        return udpLan to if (udpLan == "127.0.0.1") "USB-C Tunnel" else "Wi-Fi LAN"
    }

    fun registerNetworkCallback(
        context: Context,
        onNetworkChanged: () -> Unit
    ): ConnectivityManager.NetworkCallback? = runCatching {
        val cm = context.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
            ?: return@runCatching null
        val req = NetworkRequest.Builder()
            .addCapability(NetworkCapabilities.NET_CAPABILITY_NOT_RESTRICTED)
            .build()
        val cb = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) = onNetworkChanged()
            override fun onLost(network: Network) = onNetworkChanged()
        }
        cm.registerNetworkCallback(req, cb)
        cb
    }.getOrNull()

    fun unregisterNetworkCallback(context: Context, cb: ConnectivityManager.NetworkCallback?) {
        if (cb == null) return
        runCatching {
            val cm = context.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
            cm?.unregisterNetworkCallback(cb)
        }
    }
}
