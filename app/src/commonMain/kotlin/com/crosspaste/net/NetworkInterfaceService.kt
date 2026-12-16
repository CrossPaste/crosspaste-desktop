package com.crosspaste.net

import com.crosspaste.db.sync.HostInfo
import com.crosspaste.utils.NetUtils
import com.crosspaste.utils.ioDispatcher
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.flowOn

interface NetworkInterfaceService {

    val networkInterfaces: StateFlow<List<NetworkInterfaceInfo>>

    /**
     * Every interface on the machine, sorted — what the settings picker lists,
     * as opposed to [networkInterfaces], which carries only the bound selection.
     *
     * A flow rather than a one-shot read so the picker keeps up with interfaces that
     * appear while the app is running (plugging in a cable, switching on a hotspot or
     * Windows ICS). The default emits a single snapshot; platforms wire it to their
     * network monitor. Enumerating interfaces blocks, so it never runs on the
     * collector's dispatcher.
     */
    val allNetworkInterfaces: Flow<List<NetworkInterfaceInfo>>
        get() = flow { emit(getSortedNetworkInterfaceInfo()) }.flowOn(ioDispatcher)

    fun getCurrentUseNetworkInterfaces(): List<NetworkInterfaceInfo> = networkInterfaces.value

    fun getAllNetworkInterfaceInfo(): List<NetworkInterfaceInfo>

    fun getSortedNetworkInterfaceInfo(): List<NetworkInterfaceInfo>

    fun getPreferredNetworkInterface(): NetworkInterfaceInfo?

    fun clearProviderCache()
}

/**
 * The local address(es) to hand a peer that reached us at [dialedHost].
 *
 * Normally that is the discovery selection narrowed to the address the peer actually
 * dialed. When the dialed address belongs to an interface *outside* the selection we
 * still answer with it: the peer just proved it can route there, so withholding the
 * address only leaves it with a device it can never connect to (#4996). A machine
 * sharing its connection has two LAN addresses but auto-select binds exactly one of
 * them, and the shared side always loses — Windows ICS pins it to 192.168.137.1, and
 * the lowest last octet sorts last.
 *
 * When the peer dialed a hostname (e.g. `myhost.local`), its HTTP Host header will not
 * match any interface IP string; prefer the local socket IP if it resolves to a routable
 * interface address, otherwise fall back to the active discovery selection so discovery-on
 * peers still answer while discovery-off peers still return empty.
 *
 * An empty selection means discovery is switched off; that must keep answering with
 * nothing, so all fallbacks are gated on having a selection at all.
 */
fun NetworkInterfaceService.advertiseHostInfo(
    dialedHost: String,
    localAddress: String? = null,
): List<HostInfo> {
    fun List<NetworkInterfaceInfo>.matching(address: String): List<HostInfo> =
        filter { it.hostAddress == address }.map { it.toHostInfo() }

    val selected = getCurrentUseNetworkInterfaces()
    if (selected.isEmpty()) {
        return emptyList()
    }
    if (NetUtils.isValidIp(dialedHost)) {
        val canonicalIp = NetUtils.normalizeHost(dialedHost)
        return selected.matching(canonicalIp).ifEmpty { getAllNetworkInterfaceInfo().matching(canonicalIp) }
    }
    if (NetUtils.isValidHostname(dialedHost)) {
        val localIp = NetUtils.normalizeRoutableIpv4(localAddress)
        if (localIp != null) {
            val matchedLocal =
                selected.matching(localIp).ifEmpty { getAllNetworkInterfaceInfo().matching(localIp) }
            if (matchedLocal.isNotEmpty()) {
                return matchedLocal
            }
        }
        return selected.map { it.toHostInfo() }
    }
    return emptyList()
}
