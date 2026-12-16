package com.crosspaste.db.sync

import kotlinx.serialization.Serializable

@Serializable
data class HostInfo(
    val networkPrefixLength: Short,
    val hostAddress: String,
    val lastSeen: Long = 0L,
) {
    /**
     * Whether [hostAddress] is a DNS/mDNS hostname rather than an IPv4/IPv6 literal.
     * Peers only ever advertise interface IP literals, so hostname entries come from
     * explicit manual device entry and are preserved ahead of IP-history LRU eviction.
     */
    fun isHostname(): Boolean = hostAddress.any { it.isLetter() } && !hostAddress.contains(':')

    companion object {
        // Cap on retained addresses per peer. Bounds ghost accumulation (#4499) while
        // keeping enough recent addresses to cover multiple interfaces (wifi/ethernet/VPN)
        // plus a little IP history.
        const val MAX_RECENT_HOST_INFO: Int = 8

        /**
         * Merge [incoming] advertised addresses into [existing], newest-first.
         *
         * Recency ([lastSeen]) is stamped on receipt with [now] — the value carried over
         * the wire is meaningless across devices' clocks. Incoming addresses replace any
         * same-address existing entry with a fresh [now]; the result is ordered by
         * lastSeen descending and capped at [max] so a peer's address list can never grow
         * unbounded. Eviction is purely capacity-based (LRU): a stable, still-connected
         * device is never aged out by a clock, and ghost addresses that stop being
         * advertised sink to the bottom and fall off as new addresses arrive.
         * Manually-entered hostnames are retained ahead of IP-history eviction so DHCP/mDNS
         * IP churn cannot drop the stable name the user configured.
         */
        fun mergeRecent(
            existing: List<HostInfo>,
            incoming: List<HostInfo>,
            now: Long,
            max: Int = MAX_RECENT_HOST_INFO,
        ): List<HostInfo> {
            // De-dup incoming by address (a peer / TXT record may advertise the same
            // address more than once); stamp the survivors fresh.
            val fresh = incoming.distinctBy { it.hostAddress }.map { it.copy(lastSeen = now) }
            val incomingAddresses = fresh.mapTo(HashSet()) { it.hostAddress }
            val retained = existing.filterNot { it.hostAddress in incomingAddresses }
            // Sort newest-first, then collapse any remaining duplicate addresses (keeping
            // the freshest — e.g. legacy `existing` rows that held the same address under
            // different prefixes).
            val combined =
                (fresh + retained)
                    .sortedByDescending { it.lastSeen }
                    .distinctBy { it.hostAddress }
            val (hostnames, ips) = combined.partition { it.isHostname() }
            val keptHostnames = hostnames.take(max)
            val keptIps = ips.take((max - keptHostnames.size).coerceAtLeast(0))
            return keptHostnames + keptIps
        }
    }
}
