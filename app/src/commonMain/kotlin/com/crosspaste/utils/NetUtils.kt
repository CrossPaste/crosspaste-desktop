package com.crosspaste.utils

import io.ktor.network.sockets.InetSocketAddress
import kotlinx.atomicfu.locks.SynchronizedObject
import kotlinx.atomicfu.locks.synchronized
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.async

object NetUtils {
    private const val MAX_CONCURRENT_DNS_LOOKUPS = 4

    private val dnsDispatcher = ioDispatcher.limitedParallelism(MAX_CONCURRENT_DNS_LOOKUPS)
    private val dnsScope = namedScope(dnsDispatcher, "NetUtilsDns")
    private val dnsLock = SynchronizedObject()
    private val inFlightDnsLookups = HashMap<String, Deferred<String?>>()

    /**
     * Filter and format IP input while typing
     */
    fun formatIpInput(input: String): String {
        val filtered = input.filter { it.isDigit() || it == '.' }
        val parts = filtered.split(".")

        // Limit to 4 segments and max length of 15
        if (parts.size > 4 || filtered.length > 15) return "" // Or return previous state

        val validatedParts =
            parts.map { part ->
                if (part.isEmpty()) return@map ""
                val intVal = part.toIntOrNull() ?: return@map ""
                if (intVal > 255) return@map "255"
                // Keep leading zeros only if the user is currently typing them (like "192.168.0")
                // But prevent multiple zeros like "00"
                if (part.length > 1 && part.startsWith("0") && !part.startsWith("0.")) {
                    intVal.toString()
                } else {
                    part
                }
            }
        return validatedParts.joinToString(".")
    }

    /**
     * Strict check if the IP is a complete and valid IPv4 address
     */
    fun isValidIp(ip: String): Boolean {
        val ipv4Regex = """^((25[0-5]|2[0-4]\d|[01]?\d\d?)\.){3}(25[0-5]|2[0-4]\d|[01]?\d\d?)$""".toRegex()
        return ip.matches(ipv4Regex)
    }

    const val MAX_HOSTNAME_LENGTH = 253

    // RFC 1123 hostname: dot-separated labels of 1-63 ASCII letters/digits/hyphens,
    // no leading/trailing hyphen per label, total length <= 253. Single-label names
    // ("localhost", "myhost") and mDNS names ("myhost.local") are both accepted.
    private val hostnameRegex =
        """^(?=.{1,253}$)([a-zA-Z0-9]([a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?)(\.[a-zA-Z0-9]([a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?)*$"""
            .toRegex()

    /**
     * Check if [host] is a valid DNS hostname (not an IP literal). Requires at least one
     * letter so a malformed all-numeric string like "999.1.2.3" is not mistaken for a name.
     */
    fun isValidHostname(host: String): Boolean =
        host.isNotEmpty() &&
            host.length <= MAX_HOSTNAME_LENGTH &&
            hostnameRegex.matches(host) &&
            host.any { it.isLetter() }

    /**
     * Accept either a complete IPv4 literal or a DNS hostname for manual device entry.
     * The network layer (Ktor URLBuilder) resolves hostnames transparently, so the only
     * historical blocker was the IPv4-only UI validation.
     */
    fun isValidHost(host: String): Boolean = isValidIp(host) || isValidHostname(host)

    /**
     * Canonicalizes a validated host string for dialing and interface matching:
     * strips leading zeros from IPv4 octets (e.g. `192.168.001.010` -> `192.168.1.10`)
     * while leaving hostnames untouched.
     */
    fun normalizeHost(host: String): String =
        if (isValidIp(host)) {
            host.split(".").joinToString(".") { it.toInt().toString() }
        } else {
            host
        }

    /**
     * Normalizes an observed peer IP string into a non-loopback, non-unspecified IPv4 literal
     * suitable as a return-connection candidate, or returns null if not usable.
     * Unwraps IPv4-mapped IPv6 addresses (e.g. `::ffff:100.64.0.1` -> `100.64.0.1`).
     */
    fun normalizeRoutableIpv4(address: String?): String? {
        val trimmed = address?.trim()?.removePrefix("[")?.removeSuffix("]") ?: return null
        val candidate =
            if (trimmed.startsWith("::ffff:", ignoreCase = true)) {
                trimmed.substring(7)
            } else {
                trimmed
            }
        if (!isValidIp(candidate)) return null
        val normalized = normalizeHost(candidate)
        if (normalized == "0.0.0.0" || normalized.startsWith("127.")) return null
        return normalized
    }

    /**
     * Resolves [host] to a routable IPv4 literal via Ktor's socket address resolver.
     * Coalesces in-flight lookups for the same hostname and caps concurrent blocking calls on
     * [dnsDispatcher] so stalled lookups cannot saturate shared [ioDispatcher] threads, while
     * awaiting callers still unwind immediately on `withTimeoutOrNull` or cancellation.
     */
    suspend fun resolveHostnameToIpv4(host: String): String? =
        resolveHostnameToIpv4(host) { target ->
            runCatching {
                val bytes = InetSocketAddress(target, 0).resolveAddress() ?: return@runCatching null
                if (bytes.size != 4) return@runCatching null
                val ip = bytes.joinToString(".") { (it.toInt() and 0xFF).toString() }
                normalizeRoutableIpv4(ip)
            }.getOrNull()
        }

    internal suspend fun resolveHostnameToIpv4(
        host: String,
        lookupBlocking: (String) -> String?,
    ): String? {
        val key = host.lowercase()
        val deferred =
            synchronized(dnsLock) {
                inFlightDnsLookups[key]
                    ?: dnsScope
                        .async(start = CoroutineStart.LAZY) {
                            lookupBlocking(host)
                        }.also { created ->
                            inFlightDnsLookups[key] = created
                            created.invokeOnCompletion {
                                synchronized(dnsLock) {
                                    if (inFlightDnsLookups[key] === created) {
                                        inFlightDnsLookups.remove(key)
                                    }
                                }
                            }
                        }
            }
        deferred.start()
        return deferred.await()
    }

    /**
     * Check if the port is within valid range (1-65535)
     */
    fun isValidPort(port: String): Boolean {
        val p = port.toIntOrNull() ?: return false
        return p in 1..65535
    }
}
