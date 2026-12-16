package com.crosspaste.utils

import io.ktor.network.sockets.InetSocketAddress
import kotlinx.coroutines.launch
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlin.coroutines.resume

object NetUtils {
    private val dnsScope = namedScope(ioDispatcher, "NetUtilsDns")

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
     * Filter host input while typing without rewriting numeric prefixes.
     * Both IPv4 literals and RFC 1123 hostnames share this character set; full validity
     * is enforced by [isValidHost].
     */
    fun filterHostInput(input: String): String =
        input.filter {
            it in 'a'..'z' || it in 'A'..'Z' || it in '0'..'9' || it == '.' || it == '-'
        }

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
     * Dispatches the blocking lookup onto [dnsScope] behind a cancellable continuation so
     * callers wrapping this in `withTimeoutOrNull` or cancelling a dialog unwind immediately
     * even if the underlying OS DNS/mDNS syscall is stalled.
     */
    suspend fun resolveHostnameToIpv4(host: String): String? =
        suspendCancellableCoroutine { cont ->
            val job =
                dnsScope.launch {
                    val resolved =
                        runCatching {
                            val bytes = InetSocketAddress(host, 0).resolveAddress() ?: return@runCatching null
                            if (bytes.size != 4) return@runCatching null
                            val ip = bytes.joinToString(".") { (it.toInt() and 0xFF).toString() }
                            normalizeRoutableIpv4(ip)
                        }.getOrNull()
                    if (cont.isActive) {
                        cont.resume(resolved)
                    }
                }
            cont.invokeOnCancellation { job.cancel() }
        }

    /**
     * Check if the port is within valid range (1-65535)
     */
    fun isValidPort(port: String): Boolean {
        val p = port.toIntOrNull() ?: return false
        return p in 1..65535
    }
}
