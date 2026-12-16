package com.crosspaste.pairing.v3

import com.crosspaste.dto.pairing.v3.PairingCommitAckV3
import com.crosspaste.utils.DateUtils
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

/**
 * Bounded cache of authenticated commit receipts for idempotent retries.
 *
 * First write wins, permanently for the lifetime of the entry: a byte-identical
 * commit retry returns the ORIGINAL authenticated receipt; a commit with different
 * bytes for the same session is a conflict and never overwrites. Record and lookup
 * are one atomic operation under a mutex, so concurrent duplicate commits cannot
 * observe partial state. After TTL expiry a late retry is safely rejected upstream
 * (the session is already terminal).
 */
class PairingReceiptCache(
    private val ttlMillis: Long = PairingV3.DEFAULT_RECEIPT_TTL.inWholeMilliseconds,
    private val maxEntries: Int = DEFAULT_MAX_ENTRIES,
    private val nowEpochMillis: () -> Long = { DateUtils.nowEpochMilliseconds() },
) {

    sealed interface Record {

        /** This call stored the receipt; the caller's ack is now the canonical one. */
        data class Inserted(
            val ack: PairingCommitAckV3,
        ) : Record

        /** An identical commit was already recorded; return the ORIGINAL receipt. */
        data class Hit(
            val ack: PairingCommitAckV3,
        ) : Record

        /** A different commit exists for this session; must be rejected, never overwritten. */
        data object Conflict : Record
    }

    sealed interface Lookup {

        data class Hit(
            val ack: PairingCommitAckV3,
        ) : Lookup

        data object Conflict : Lookup

        data object Miss : Lookup
    }

    private class Entry(
        val peerAppInstanceId: String,
        val commitMacHex: String,
        val ack: PairingCommitAckV3,
        val storedAt: Long,
        var lastAckSentAt: Long = storedAt,
        var unconfirmedCommit: Boolean = true,
    )

    private val mutex = Mutex()

    private val entries = mutableMapOf<String, Entry>()

    /**
     * Atomically records the first receipt for a session or resolves a retry.
     * The eviction policy only ever creates room for NEW sessions; an existing
     * entry is never replaced by a different commit. Every entry is bound to the
     * committing peer's app instance id: a receipt must never resolve for anyone
     * but the peer that earned it.
     */
    suspend fun recordOrLookup(
        sessionId: String,
        peerAppInstanceId: String,
        commitMacHex: String,
        ack: PairingCommitAckV3,
    ): Record {
        val ackSnapshot = ack.detachedCopy()
        return mutex.withLock {
            evictDueLocked()
            val existing = entries[sessionId]
            when {
                existing == null -> {
                    if (entries.size >= maxEntries) {
                        entries
                            .minByOrNull { entry -> entry.value.storedAt }
                            ?.let { oldest -> entries.remove(oldest.key) }
                    }
                    val now = nowEpochMillis()
                    entries[sessionId] = Entry(peerAppInstanceId, commitMacHex, ackSnapshot, now)
                    Record.Inserted(ackSnapshot.detachedCopy())
                }

                existing.peerAppInstanceId == peerAppInstanceId &&
                    existing.commitMacHex == commitMacHex -> {
                    existing.lastAckSentAt = nowEpochMillis()
                    Record.Hit(existing.ack.detachedCopy())
                }

                else -> Record.Conflict
            }
        }
    }

    /**
     * Read-only resolution for retries arriving after session keys were cleared
     * or the session card was pruned. A caller that does not match the recorded
     * peer sees a plain miss — the receipt's existence is not disclosed.
     */
    suspend fun lookup(
        sessionId: String,
        callerAppInstanceId: String,
        commitMacHex: String,
    ): Lookup =
        mutex.withLock {
            evictDueLocked()
            val entry = entries[sessionId]
            when {
                entry == null || entry.peerAppInstanceId != callerAppInstanceId -> Lookup.Miss
                entry.commitMacHex == commitMacHex -> {
                    entry.lastAckSentAt = nowEpochMillis()
                    Lookup.Hit(entry.ack.detachedCopy())
                }
                else -> Lookup.Conflict
            }
        }

    /**
     * True when an unexpired, still-unconfirmed commit receipt for [peerAppInstanceId] was
     * recorded or re-served on an authenticated retry within [maxAgeMillis] of the current clock.
     *
     * Used by `SyncResolver` to trigger short burst retries immediately after commit or retry
     * while the initiator finishes persisting our key.
     */
    suspend fun hasRecentCommitForPeer(
        peerAppInstanceId: String,
        maxAgeMillis: Long,
    ): Boolean {
        if (maxAgeMillis <= 0L) return false
        return mutex.withLock {
            evictDueLocked()
            val now = nowEpochMillis()
            entries.values.any { entry ->
                entry.peerAppInstanceId == peerAppInstanceId &&
                    entry.unconfirmedCommit &&
                    (now - entry.lastAckSentAt).coerceAtLeast(0L) <= maxAgeMillis
            }
        }
    }

    /**
     * True while an unexpired commit receipt for [peerAppInstanceId] is still retryable and
     * the peer has not yet completed a successful authenticated exchange.
     *
     * Used by `SyncResolver` to defer early key deletion for the full manual Retry Commit
     * lifetime (receipt TTL) until the initiator either confirms possession of the key or
     * the receipt expires.
     */
    suspend fun hasUnconfirmedCommitForPeer(peerAppInstanceId: String): Boolean =
        mutex.withLock {
            evictDueLocked()
            entries.values.any { entry ->
                entry.peerAppInstanceId == peerAppInstanceId && entry.unconfirmedCommit
            }
        }

    /**
     * Clears the unconfirmed-commit protection for [peerAppInstanceId] once the peer has
     * completed an authenticated exchange, restoring normal key-mismatch cleanup immediately.
     */
    suspend fun markPeerAuthenticated(peerAppInstanceId: String) {
        mutex.withLock {
            evictDueLocked()
            entries.values.forEach { entry ->
                if (entry.peerAppInstanceId == peerAppInstanceId) {
                    entry.unconfirmedCommit = false
                }
            }
        }
    }

    private fun PairingCommitAckV3.detachedCopy(): PairingCommitAckV3 =
        PairingCommitAckV3(
            sessionId = sessionId.copyOf(),
            transcriptHash = transcriptHash.copyOf(),
            receiptMac = receiptMac.copyOf(),
        )

    /** Must only be called while holding [mutex]. */
    private fun evictDueLocked() {
        val cutoff = nowEpochMillis() - ttlMillis
        val dueKeys = entries.filter { entry -> entry.value.storedAt <= cutoff }.keys.toList()
        dueKeys.forEach { key -> entries.remove(key) }
    }

    companion object {
        const val DEFAULT_MAX_ENTRIES: Int = 32
    }
}
