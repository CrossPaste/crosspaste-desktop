package com.crosspaste.utils

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue

class NetUtilsTest {

    @Test
    fun normalizeRoutableIpv4_acceptsRoutableIpv4AndUnwrapsMappedIpv6() {
        assertEquals("100.64.0.1", NetUtils.normalizeRoutableIpv4("100.64.0.1"))
        assertEquals("192.168.1.10", NetUtils.normalizeRoutableIpv4(" 192.168.1.10 "))
        assertEquals("100.64.0.1", NetUtils.normalizeRoutableIpv4("::ffff:100.64.0.1"))
        assertEquals("100.64.0.1", NetUtils.normalizeRoutableIpv4("[::FFFF:100.64.0.1]"))
    }

    @Test
    fun normalizeRoutableIpv4_rejectsLoopbackUnspecifiedIpv6AndInvalid() {
        assertNull(NetUtils.normalizeRoutableIpv4(null))
        assertNull(NetUtils.normalizeRoutableIpv4(""))
        assertNull(NetUtils.normalizeRoutableIpv4("127.0.0.1"))
        assertNull(NetUtils.normalizeRoutableIpv4("127.0.1.1"))
        assertNull(NetUtils.normalizeRoutableIpv4("::ffff:127.0.0.1"))
        assertNull(NetUtils.normalizeRoutableIpv4("0.0.0.0"))
        assertNull(NetUtils.normalizeRoutableIpv4("::1"))
        assertNull(NetUtils.normalizeRoutableIpv4("fd7a:115c:a1e0::1"))
        assertNull(NetUtils.normalizeRoutableIpv4("localhost"))
        assertNull(NetUtils.normalizeRoutableIpv4("999.1.2.3"))
    }

    @Test
    fun isValidHost_acceptsIpv4AndHostnames() {
        assertTrue(NetUtils.isValidHost("192.168.0.10"))
        assertTrue(NetUtils.isValidHost("0.0.0.0"))
        assertTrue(NetUtils.isValidHost("255.255.255.255"))
        assertTrue(NetUtils.isValidHost("localhost"))
        assertTrue(NetUtils.isValidHost("myhost"))
        assertTrue(NetUtils.isValidHost("myhost.local"))
        assertTrue(NetUtils.isValidHost("MacBook-Pro.local"))
        assertTrue(NetUtils.isValidHost("device-1.lan"))
        assertTrue(NetUtils.isValidHost("a.b.c.d"))
    }

    @Test
    fun isValidHost_rejectsMalformedInput() {
        assertFalse(NetUtils.isValidHost(""))
        assertFalse(NetUtils.isValidHost("999.1.2.3"))
        assertFalse(NetUtils.isValidHost("1.2.3"))
        assertFalse(NetUtils.isValidHost("123"))
        assertFalse(NetUtils.isValidHost("-bad"))
        assertFalse(NetUtils.isValidHost("bad-"))
        assertFalse(NetUtils.isValidHost("bad..name"))
        assertFalse(NetUtils.isValidHost(".leading"))
        assertFalse(NetUtils.isValidHost("trailing."))
        assertFalse(NetUtils.isValidHost("host name"))
        assertFalse(NetUtils.isValidHost("host_name"))
        assertFalse(NetUtils.isValidHost("a".repeat(64)))
        assertFalse(NetUtils.isValidHost(("a".repeat(63) + ".").repeat(4) + "a".repeat(60)))
    }

    @Test
    fun isValidHostname_distinguishesNamesFromIpLiterals() {
        assertTrue(NetUtils.isValidHostname("localhost"))
        assertTrue(NetUtils.isValidHostname("myhost.local"))
        assertFalse(NetUtils.isValidHostname("192.168.0.1"))
        assertFalse(NetUtils.isValidHostname("999.1.2.3"))
    }

    @Test
    fun filterHostInput_preservesNumericPrefixesWhenTypedCharacterByCharacter() {
        fun typeSequentially(target: String): String {
            var current = ""
            for (ch in target) {
                val filtered = NetUtils.filterHostInput(current + ch)
                if (filtered.length <= NetUtils.MAX_HOSTNAME_LENGTH) {
                    current = filtered
                }
            }
            return current
        }

        assertEquals("300box.local", typeSequentially("300box.local"))
        assertEquals("001nas.local", typeSequentially("001nas.local"))
        assertEquals("192.168.1.10.lan", typeSequentially("192.168.1.10.lan"))
        assertEquals("192.168.0.10", typeSequentially("192.168.0.10"))
        assertEquals("myhost.local", NetUtils.filterHostInput(" myhost.local "))
        assertEquals("hostname", NetUtils.filterHostInput("host_name!"))
    }

    @Test
    fun normalizeHost_stripsLeadingZerosFromIpv4AndPreservesHostnames() {
        assertEquals("192.168.1.10", NetUtils.normalizeHost("192.168.001.010"))
        assertEquals("0.0.0.0", NetUtils.normalizeHost("000.000.000.000"))
        assertEquals("192.168.0.10", NetUtils.normalizeHost("192.168.0.10"))
        assertEquals("001nas.local", NetUtils.normalizeHost("001nas.local"))
        assertEquals("300box.local", NetUtils.normalizeHost("300box.local"))
    }
}
