package com.crosspaste.pairing.v3

import com.crosspaste.dto.pairing.v3.PairingCommitAckV3
import kotlinx.coroutines.test.runTest
import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertIs
import kotlin.test.assertTrue

class PairingReceiptCacheTest {

    private var now = 0L

    private fun newCache(
        ttlMillis: Long = 600_000L,
        maxEntries: Int = 2,
    ) = PairingReceiptCache(
        ttlMillis = ttlMillis,
        maxEntries = maxEntries,
        nowEpochMillis = { now },
    )

    private fun ack(
        sessionId: String,
        marker: Byte = 2,
    ) = PairingCommitAckV3(
        sessionId = sessionId.encodeToByteArray(),
        transcriptHash = ByteArray(32) { 1 },
        receiptMac = ByteArray(32) { marker },
    )

    @Test
    fun testFirstWriteWinsForIdenticalRetries() =
        runTest {
            val cache = newCache()
            val original = ack("s1", marker = 2)

            assertIs<PairingReceiptCache.Record.Inserted>(cache.recordOrLookup("s1", "peer", "mac-1", original))

            // Identical retry with a freshly-built (different) ack object must
            // return the ORIGINAL receipt, not the new one
            val retryAck = ack("s1", marker = 9)
            val hit = assertIs<PairingReceiptCache.Record.Hit>(cache.recordOrLookup("s1", "peer", "mac-1", retryAck))
            assertEquals(original, hit.ack)
        }

    @Test
    fun testConflictingCommitNeverOverwrites() =
        runTest {
            val cache = newCache()
            val original = ack("s1")
            cache.recordOrLookup("s1", "peer", "mac-1", original)

            assertIs<PairingReceiptCache.Record.Conflict>(
                cache.recordOrLookup("s1", "peer", "mac-other", ack("s1", marker = 9)),
            )

            // The original entry is intact after the conflict attempt
            val hit = assertIs<PairingReceiptCache.Lookup.Hit>(cache.lookup("s1", "peer", "mac-1"))
            assertEquals(original, hit.ack)
        }

    @Test
    fun testCachedReceiptIsIsolatedFromCallerMutation() =
        runTest {
            val cache = newCache()
            val original = ack("s1", marker = 2)
            val expected = ack("s1", marker = 2)

            val inserted =
                assertIs<PairingReceiptCache.Record.Inserted>(
                    cache.recordOrLookup("s1", "peer", "mac-1", original),
                )
            original.sessionId.fill(0)
            original.transcriptHash.fill(0)
            original.receiptMac.fill(0)
            inserted.ack.receiptMac.fill(9)

            val firstHit = assertIs<PairingReceiptCache.Lookup.Hit>(cache.lookup("s1", "peer", "mac-1"))
            assertEquals(expected, firstHit.ack)
            firstHit.ack.receiptMac.fill(8)

            val secondHit = assertIs<PairingReceiptCache.Lookup.Hit>(cache.lookup("s1", "peer", "mac-1"))
            assertContentEquals(expected.receiptMac, secondHit.ack.receiptMac)
        }

    @Test
    fun testLookupResolvesRetriesAndConflicts() =
        runTest {
            val cache = newCache()
            cache.recordOrLookup("s1", "peer", "mac-1", ack("s1"))

            assertIs<PairingReceiptCache.Lookup.Hit>(cache.lookup("s1", "peer", "mac-1"))
            assertIs<PairingReceiptCache.Lookup.Conflict>(cache.lookup("s1", "peer", "mac-other"))
            assertIs<PairingReceiptCache.Lookup.Miss>(cache.lookup("s2", "peer", "mac-1"))
        }

    @Test
    fun testReceiptIsBoundToTheCommittingPeer() =
        runTest {
            val cache = newCache()
            cache.recordOrLookup("s1", "peer", "mac-1", ack("s1"))

            // A different caller never sees the receipt — not even its existence
            assertIs<PairingReceiptCache.Lookup.Miss>(cache.lookup("s1", "attacker", "mac-1"))
            assertIs<PairingReceiptCache.Record.Conflict>(
                cache.recordOrLookup("s1", "attacker", "mac-1", ack("s1", marker = 9)),
            )

            // The rightful peer still resolves the original receipt
            assertIs<PairingReceiptCache.Lookup.Hit>(cache.lookup("s1", "peer", "mac-1"))
        }

    @Test
    fun testTtlEviction() =
        runTest {
            val cache = newCache(ttlMillis = 1_000L)
            cache.recordOrLookup("s1", "peer", "mac-1", ack("s1"))

            now += 1_001L
            assertIs<PairingReceiptCache.Lookup.Miss>(cache.lookup("s1", "peer", "mac-1"))
        }

    @Test
    fun testBoundedCapacityEvictsOldestOnlyForNewSessions() =
        runTest {
            val cache = newCache(maxEntries = 2)
            cache.recordOrLookup("s1", "peer", "mac-1", ack("s1"))
            now += 1
            cache.recordOrLookup("s2", "peer", "mac-2", ack("s2"))
            now += 1
            cache.recordOrLookup("s3", "peer", "mac-3", ack("s3"))

            assertIs<PairingReceiptCache.Lookup.Miss>(cache.lookup("s1", "peer", "mac-1"))
            assertIs<PairingReceiptCache.Lookup.Hit>(cache.lookup("s2", "peer", "mac-2"))
            assertIs<PairingReceiptCache.Lookup.Hit>(cache.lookup("s3", "peer", "mac-3"))
        }

    @Test
    fun testRecentCommitForPeerHonorsGraceWindowAndPeerScope() =
        runTest {
            val cache = newCache(ttlMillis = 60_000L)
            assertFalse(cache.hasRecentCommitForPeer("peer", 5_000L))

            cache.recordOrLookup("s1", "peer", "mac-1", ack("s1"))
            assertTrue(cache.hasRecentCommitForPeer("peer", 5_000L))
            assertFalse(cache.hasRecentCommitForPeer("other-peer", 5_000L))
            assertFalse(cache.hasRecentCommitForPeer("peer", 0L))

            now += 5_000L
            assertTrue(cache.hasRecentCommitForPeer("peer", 5_000L))

            now += 1L
            assertFalse(cache.hasRecentCommitForPeer("peer", 5_000L))
        }

    @Test
    fun testCommitRetryRefreshesGraceWithoutExtendingTtl() =
        runTest {
            val cache = newCache(ttlMillis = 10_000L)
            val original = ack("s1", marker = 2)
            assertIs<PairingReceiptCache.Record.Inserted>(
                cache.recordOrLookup("s1", "peer", "mac-1", original),
            )

            // Once initial grace elapses, wrong-peer and conflicting lookups must not refresh it.
            now += 6_000L
            assertFalse(cache.hasRecentCommitForPeer("peer", 5_000L))
            assertIs<PairingReceiptCache.Lookup.Miss>(cache.lookup("s1", "attacker", "mac-1"))
            assertIs<PairingReceiptCache.Lookup.Conflict>(cache.lookup("s1", "peer", "mac-other"))
            assertFalse(cache.hasRecentCommitForPeer("peer", 5_000L))

            // An authenticated commit retry re-arms the grace window.
            assertIs<PairingReceiptCache.Lookup.Hit>(cache.lookup("s1", "peer", "mac-1"))
            assertTrue(cache.hasRecentCommitForPeer("peer", 5_000L))

            // recordOrLookup hit also refreshes grace, while receipt TTL stays anchored to storedAt.
            now += 3_000L
            assertIs<PairingReceiptCache.Record.Hit>(
                cache.recordOrLookup("s1", "peer", "mac-1", ack("s1", marker = 9)),
            )
            assertTrue(cache.hasRecentCommitForPeer("peer", 5_000L))

            // Total elapsed time is now 10_001ms (> 10_000ms TTL): entry evicts despite recent hit.
            now += 1_001L
            assertFalse(cache.hasRecentCommitForPeer("peer", 5_000L))
            assertFalse(cache.hasUnconfirmedCommitForPeer("peer"))
            assertIs<PairingReceiptCache.Lookup.Miss>(cache.lookup("s1", "peer", "mac-1"))
        }

    @Test
    fun testUnconfirmedCommitPersistsUntilAuthenticatedOrTtlExpires() =
        runTest {
            val cache = newCache(ttlMillis = 60_000L)
            cache.recordOrLookup("s1", "peer", "mac-1", ack("s1"))

            // Past the short burst-retry grace (5s), receipt is still retryable and unconfirmed.
            now += 20_000L
            assertFalse(cache.hasRecentCommitForPeer("peer", 5_000L))
            assertTrue(cache.hasUnconfirmedCommitForPeer("peer"))
            assertFalse(cache.hasUnconfirmedCommitForPeer("other-peer"))

            // First authenticated exchange clears both grace and unconfirmed protection immediately,
            // while leaving the receipt itself intact for any stray duplicate lookup.
            cache.markPeerAuthenticated("peer")
            assertFalse(cache.hasUnconfirmedCommitForPeer("peer"))
            assertFalse(cache.hasRecentCommitForPeer("peer", 60_000L))
            assertIs<PairingReceiptCache.Lookup.Hit>(cache.lookup("s1", "peer", "mac-1"))
            assertFalse(cache.hasUnconfirmedCommitForPeer("peer"))
        }
}
