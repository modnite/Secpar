package com.pcremote.agent

import android.content.Context
import android.preference.PreferenceManager

interface KeyValue {
    fun get(key: String): String?
    fun put(key: String, value: String?)
}

/** A PC paired through the host agent. [token] is the long-lived device token. */
data class PairedPc(
    val id: String, val name: String, val hosts: List<String>, val port: Int, val fingerprint: String,
    val token: String, val macs: List<String>,
    /** Public address from "access from anywhere", tried after the LAN hosts. */
    val publicHost: String? = null,
    /** The rendezvous Worker, tried when nothing direct answers. */
    val relay: RelayInfo? = null,
    /** The account and account computer this credential belongs to. */
    val accountOwner: String? = null,
    val accountComputer: String? = null,
) {
    /** Addresses to try, best first; the relay last. */
    val allHosts get() = HostOrder.order(hosts, publicHost) + listOfNotNull(relay?.let { RELAY_HOST })
}

object HostOrder {
    fun order(lan: List<String>, public: String?) = (lan + listOfNotNull(public)).distinct()
}

interface AccountPcAccess {
    fun all(): List<PairedPc>
    fun upsert(pc: PairedPc)
    fun remove(id: String)
}

/**
 * The computers this device may connect to. Every one comes from the account; a pairing kept on
 * this device by an older app version is deleted the first time the store opens.
 */
class PcStore(private val kv: KeyValue, private val account: AccountPcAccess? = null) {
    init { if (kv.get(OLD_KEY) != null) kv.put(OLD_KEY, null) }

    fun all(): List<PairedPc> = account?.all().orEmpty()

    fun find(route: String): PairedPc? {
        val prefix = com.pcremote.account.OwnedPcAccess.ROUTE_PREFIX
        return if (route.startsWith(prefix)) account?.all()?.firstOrNull { it.accountComputer == route.removePrefix(prefix) }
        else all().firstOrNull { it.id == route }
    }

    fun upsert(pc: PairedPc) { if (pc.accountOwner != null || pc.accountComputer != null) account?.upsert(pc) }

    fun remove(id: String) { account?.remove(id) }

    companion object {
        /** Where older versions kept link-paired computers. */
        const val OLD_KEY = "pcremote_pcs"

        fun get(ctx: Context): PcStore {
            @Suppress("DEPRECATION")
            val prefs = PreferenceManager.getDefaultSharedPreferences(ctx.applicationContext)
            val kv = object : KeyValue {
                override fun get(key: String) = prefs.getString(key, null)
                override fun put(key: String, value: String?) { prefs.edit().putString(key, value).apply() }
            }
            return PcStore(kv, com.pcremote.account.AccountRuntime.get(ctx).access)
        }
    }
}
