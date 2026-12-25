package com.pcremote.stream2

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.wifi.WifiInfo
import android.net.wifi.WifiManager
import android.os.Build

/**
 * One line about the network this device streams over, for the logs, as the desktop's
 * `link:` line: Wi-Fi signal, link rates and band, or Ethernet or mobile data with the speed
 * Android estimates. Logged when a stream starts and every 30 s, so a stutter in Send logs can be
 * matched with a weak signal or a slow link.
 */
object NetLink {
    /** On a cable, with no VPN over it. */
    fun wired(ctx: Context): Boolean = runCatching {
        val cm = ctx.getSystemService(ConnectivityManager::class.java)
        val caps = cm.getNetworkCapabilities(cm.activeNetwork)
        caps != null && caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) && !caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)
    }.getOrDefault(false)

    /** On mobile data, a VPN over it included; null while there is no network. */
    fun mobile(ctx: Context): Boolean? = runCatching {
        val cm = ctx.getSystemService(ConnectivityManager::class.java)
        cm.getNetworkCapabilities(cm.activeNetwork)?.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR)
    }.getOrNull()

    /** Calls [f] when this device moves to another network or a VPN goes on or off. Returns how to stop. */
    fun onChange(ctx: Context, f: () -> Unit): () -> Unit {
        val cm = ctx.getSystemService(ConnectivityManager::class.java) ?: return {}
        val callback = object : ConnectivityManager.NetworkCallback() {
            private var before: Network? = null
            override fun onAvailable(network: Network) {
                val changed = before.let { it != null && it != network }
                before = network
                if (changed) f()
            }
        }
        if (runCatching { cm.registerDefaultNetworkCallback(callback) }.isFailure) return {}
        return { runCatching { cm.unregisterNetworkCallback(callback) } }
    }

    fun describe(ctx: Context): String? = runCatching {
        val cm = ctx.getSystemService(ConnectivityManager::class.java) ?: return null
        val net = cm.activeNetwork ?: return "link: no network"
        val caps = cm.getNetworkCapabilities(net) ?: return "link: unknown"
        val est = "est down ${caps.linkDownstreamBandwidthKbps / 1000} up ${caps.linkUpstreamBandwidthKbps / 1000} Mbps"
        when {
            caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) -> {
                val info: WifiInfo? = if (Build.VERSION.SDK_INT >= 31) caps.transportInfo as? WifiInfo
                    else @Suppress("DEPRECATION") ctx.applicationContext.getSystemService(WifiManager::class.java)?.connectionInfo
                if (info == null) "link: Wi-Fi, $est" else {
                    val rates = if (Build.VERSION.SDK_INT >= 29) "rx ${info.rxLinkSpeedMbps} tx ${info.txLinkSpeedMbps} Mbps" else "${info.linkSpeed} Mbps"
                    val standard = if (Build.VERSION.SDK_INT >= 30) " wifi${wifiStandard(info.wifiStandard)}" else ""
                    "link: Wi-Fi$standard, signal ${info.rssi} dBm, $rates, ${info.frequency} MHz"
                }
            }
            caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) -> "link: Ethernet, $est"
            caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) -> "link: mobile data, $est"
            caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN) -> "link: VPN, $est"
            else -> "link: other, $est"
        }
    }.getOrNull()

    private fun wifiStandard(s: Int) = when (s) { 4 -> "4"; 5 -> "5"; 6 -> "6"; 7 -> "7"; 8 -> "7"; else -> "" }
}
