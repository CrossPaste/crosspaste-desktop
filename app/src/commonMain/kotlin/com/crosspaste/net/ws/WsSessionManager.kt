package com.crosspaste.net.ws

import com.crosspaste.utils.DateUtils.nowEpochMilliseconds
import io.github.oshai.kotlinlogging.KotlinLogging
import io.ktor.util.collections.*
import kotlinx.atomicfu.locks.SynchronizedObject
import kotlinx.atomicfu.locks.synchronized
import kotlinx.coroutines.TimeoutCancellationException
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withTimeoutOrNull
import kotlin.coroutines.cancellation.CancellationException

class WsSessionManager(
    private val nowMillis: () -> Long = ::nowEpochMilliseconds,
) {

    private val logger = KotlinLogging.logger {}
    private val pendingRequests = WsPendingRequests()

    private val sessions: ConcurrentMap<String, WsSession> = ConcurrentMap()
    private val lifecycleLock = SynchronizedObject()
    private var acceptingSessions = true
    private val onPausedListeners = mutableListOf<() -> Unit>()

    private var onSessionClosed: ((String) -> Unit)? = null

    private var onSessionOpened: ((String) -> Unit)? = null

    fun setOnSessionClosed(callback: (String) -> Unit) {
        onSessionClosed = callback
    }

    fun setOnSessionOpened(callback: (String) -> Unit) {
        onSessionOpened = callback
    }

    fun addOnPausedListener(listener: () -> Unit) {
        synchronized(lifecycleLock) {
            onPausedListeners.add(listener)
        }
    }

    fun isAcceptingSessions(): Boolean = synchronized(lifecycleLock) { acceptingSessions }

    /**
     * Stops accepting new sessions or handshakes, cancels any in-flight handshakes
     * registered via [addOnPausedListener], and closes all active sessions.
     * Call [resume] when background pause ends.
     */
    suspend fun pause() {
        val listeners =
            synchronized(lifecycleLock) {
                acceptingSessions = false
                onPausedListeners.toList()
            }
        listeners.forEach { listener ->
            try {
                listener()
            } catch (e: Exception) {
                logger.warn(e) { "Error in WsSessionManager onPaused listener" }
            }
        }
        closeAll()
    }

    /** Re-enables accepting WebSocket handshakes and session registrations after [pause]. */
    fun resume() {
        synchronized(lifecycleLock) {
            acceptingSessions = true
        }
    }

    suspend fun registerSession(
        appInstanceId: String,
        session: WsSession,
    ): Boolean {
        var rejectedReason: String? = null
        val existing =
            synchronized(lifecycleLock) {
                if (!acceptingSessions) {
                    rejectedReason = "Session manager paused"
                    null
                } else {
                    val now = nowMillis()
                    val current = sessions[appInstanceId]
                    if (current != null && shouldPreferExistingOnCollision(current, session, now)) {
                        rejectedReason = "Duplicate concurrent session"
                        null
                    } else {
                        session.registeredAtMs = now
                        sessions.put(appInstanceId, session)
                    }
                }
            }
        if (rejectedReason != null) {
            logger.info { "Rejected WebSocket session registration for $appInstanceId ($rejectedReason)" }
            closeSessionSafely(appInstanceId, session, rejectedReason)
            return false
        }
        if (existing != null) {
            logger.info { "Replaced existing WebSocket session for $appInstanceId" }
            pendingRequests.failForSession(existing, "WebSocket session replaced for $appInstanceId")
            closeSessionSafely(appInstanceId, existing, "Replaced by new session")
        } else {
            logger.info { "Registered WebSocket session for $appInstanceId" }
        }
        onSessionOpened?.invoke(appInstanceId)
        return true
    }

    /**
     * Deterministic tie-breaker for simultaneous opposite-direction handshakes (e.g. when a
     * non-preferred peer's grace-period fallback crosses the preferred initiator's handshake).
     * Both sides observe identical handshake [WsSession.sessionId]s on both connections, so
     * keeping the lexicographically larger ID guarantees both peers retain the same socket
     * instead of each closing the one the other kept. Same-direction reconnects and stale
     * sessions outside [SIMULTANEOUS_HANDSHAKE_WINDOW_MS] always replace cleanly.
     */
    private fun shouldPreferExistingOnCollision(
        existing: WsSession,
        incoming: WsSession,
        nowMs: Long,
    ): Boolean {
        if (!existing.isActive) return false
        val existingDir = existing.direction ?: return false
        val incomingDir = incoming.direction ?: return false
        if (existingDir == incomingDir) return false
        val existingId = existing.sessionId ?: return false
        val incomingId = incoming.sessionId ?: return false
        if (nowMs - existing.registeredAtMs > SIMULTANEOUS_HANDSHAKE_WINDOW_MS) return false
        return existingId > incomingId
    }

    fun unregisterSession(appInstanceId: String) {
        sessions.remove(appInstanceId)?.let {
            logger.info { "Unregistered WebSocket session for $appInstanceId" }
        }
        pendingRequests.failForPeer(appInstanceId, "WebSocket session unregistered for $appInstanceId")
    }

    fun notifySessionClosed(
        appInstanceId: String,
        session: WsSession,
    ) {
        val removed = sessions.remove(appInstanceId, session)
        pendingRequests.failForSession(session, "WebSocket session closed for $appInstanceId")
        if (removed) {
            logger.info { "Unregistered WebSocket session for $appInstanceId" }
            onSessionClosed?.invoke(appInstanceId)
        }
    }

    fun getSession(appInstanceId: String): WsSession? = sessions[appInstanceId]

    fun isConnected(appInstanceId: String): Boolean = sessions[appInstanceId]?.isActive == true

    fun isAuthenticatedConnected(appInstanceId: String): Boolean =
        sessions[appInstanceId]?.let { it.isActive && it.isAuthenticated } == true

    /**
     * Checks liveness of a single authenticated session snapshot so native peer reachability
     * never accepts a legacy unauthenticated loopback connection, even across a concurrent
     * session replacement.
     */
    suspend fun isAuthenticatedSessionAlive(
        appInstanceId: String,
        timeoutMs: Long = WsSession.PING_TIMEOUT_MS,
    ): Boolean {
        val session = sessions[appInstanceId] ?: return false
        if (!session.isActive || !session.isAuthenticated) return false
        if (WsCapability.HEARTBEAT_ACK !in session.peerCapabilities) return true
        return probeSession(appInstanceId, session, timeoutMs)
    }

    fun supportsChunkedPayload(appInstanceId: String): Boolean =
        sessions[appInstanceId]?.peerSupportsChunkedPayload == true

    fun supportsHeartbeatAck(appInstanceId: String): Boolean =
        sessions[appInstanceId]?.let { WsCapability.HEARTBEAT_ACK in it.peerCapabilities } == true

    suspend fun probe(
        appInstanceId: String,
        timeoutMs: Long = WsSession.PING_TIMEOUT_MS,
    ): Boolean {
        val session = sessions[appInstanceId] ?: return false
        if (!session.isActive) {
            notifySessionClosed(appInstanceId, session)
            return false
        }
        return probeSession(appInstanceId, session, timeoutMs)
    }

    private suspend fun probeSession(
        appInstanceId: String,
        session: WsSession,
        timeoutMs: Long,
    ): Boolean {
        val success =
            if (WsCapability.HEARTBEAT_ACK in session.peerCapabilities) {
                if (pendingRequests.hasInFlightForSession(session)) {
                    logger.debug { "Skipping WebSocket heartbeat probe for busy session $appInstanceId" }
                    return true
                }
                probeHeartbeat(appInstanceId, session, timeoutMs)
            } else {
                session.ping()
            }
        if (!success) {
            notifySessionClosed(appInstanceId, session)
            closeSessionSafely(
                appInstanceId = appInstanceId,
                session = session,
                reason = "Heartbeat probe failed",
                timeoutMs = PROBE_CLOSE_TIMEOUT_MS,
            )
        }
        return success
    }

    private suspend fun probeHeartbeat(
        appInstanceId: String,
        session: WsSession,
        timeoutMs: Long,
    ): Boolean {
        val inboundBefore = session.inboundActivitySnapshot()
        val pending = pendingRequests.open(appInstanceId, session)
        try {
            if (sessions[appInstanceId] !== session) return false
            val sent =
                sendToSession(
                    appInstanceId,
                    session,
                    WsEnvelope(type = WsMessageType.HEARTBEAT, requestId = pending.requestId),
                )
            if (!sent) return false

            val response =
                try {
                    pending.await(timeoutMs)
                } catch (_: TimeoutCancellationException) {
                    if (session.inboundActivitySnapshot() != inboundBefore ||
                        pendingRequests.hasInFlightForSession(session, excludeRequestId = pending.requestId)
                    ) {
                        logger.debug {
                            "WebSocket heartbeat probe timed out while session $appInstanceId showed active traffic; keeping session"
                        }
                        return true
                    }
                    logger.warn { "WebSocket heartbeat probe timed out for $appInstanceId" }
                    return false
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    logger.debug(e) { "WebSocket heartbeat probe failed for $appInstanceId" }
                    return false
                }
            return response.type == WsMessageType.HEARTBEAT_ACK
        } finally {
            pending.close()
        }
    }

    suspend fun closeSession(appInstanceId: String) {
        val session = sessions.remove(appInstanceId)
        pendingRequests.failForPeer(appInstanceId, "WebSocket session closed for $appInstanceId")
        if (session != null) {
            closeSessionSafely(appInstanceId, session, "Device removed")
        }
    }

    suspend fun closeAll() {
        pendingRequests.failAll("All WebSocket sessions closed")
        try {
            // Drain instead of snapshot-then-iterate: toList() races with concurrent
            // session registration/removal (NoSuchElementException, see #4884).
            while (true) {
                val appInstanceId = sessions.keys.firstOrNull() ?: break
                sessions.remove(appInstanceId)?.let { session ->
                    closeSessionSafely(appInstanceId, session, "App shutting down")
                }
            }
        } finally {
            pendingRequests.failAll("All WebSocket sessions closed")
        }
    }

    private suspend fun closeSessionSafely(
        appInstanceId: String,
        session: WsSession,
        reason: String,
        timeoutMs: Long? = null,
    ) {
        try {
            if (timeoutMs != null) {
                withTimeoutOrNull(timeoutMs) {
                    session.close(reason)
                }
            } else {
                session.close(reason)
            }
        } catch (e: CancellationException) {
            currentCoroutineContext().ensureActive()
            logger.warn(e) { "WS session already cancelled while closing for $appInstanceId ($reason)" }
        } catch (e: Exception) {
            logger.warn(e) { "Error closing WS session for $appInstanceId ($reason)" }
        }
    }

    suspend fun send(
        appInstanceId: String,
        envelope: WsEnvelope,
    ): Boolean {
        val session = sessions[appInstanceId] ?: return false
        return sendToSession(appInstanceId, session, envelope)
    }

    private suspend fun sendToSession(
        appInstanceId: String,
        session: WsSession,
        envelope: WsEnvelope,
    ): Boolean =
        try {
            session.sendEnvelope(envelope)
            true
        } catch (e: CancellationException) {
            currentCoroutineContext().ensureActive()
            logger.warn(e) { "WebSocket send cancelled by closed session for $appInstanceId" }
            notifySessionClosed(appInstanceId, session)
            false
        } catch (e: Exception) {
            logger.warn(e) { "WebSocket send failed for $appInstanceId" }
            notifySessionClosed(appInstanceId, session)
            false
        }

    /** Sends [envelope] and suspends until the peer answers with the same requestId. */
    suspend fun request(
        appInstanceId: String,
        envelope: WsEnvelope,
        timeoutMs: Long = WsPendingRequests.DEFAULT_TIMEOUT_MS,
    ): WsEnvelope {
        val session =
            sessions[appInstanceId]
                ?: throw IllegalStateException("WebSocket request send failed: no active session for $appInstanceId")
        return pendingRequests.request(appInstanceId, session, envelope, timeoutMs) { requestEnvelope ->
            sessions[appInstanceId] === session && sendToSession(appInstanceId, session, requestEnvelope)
        }
    }

    internal fun completePendingRequest(
        requestId: String,
        response: WsEnvelope,
    ): Boolean = pendingRequests.complete(requestId, response)

    /**
     * Sends a paste over one stable session snapshot, so a reconnect cannot
     * swap in a session with different capabilities between the capability
     * checks and the send. Peers that advertise [WsCapability.PASTE_PUSH_ACK]
     * must confirm ingestion before this reports [WsPayloadSendResult.Sent];
     * legacy peers keep the historical write-only behavior.
     */
    suspend fun sendPastePush(
        appInstanceId: String,
        envelope: WsEnvelope,
        singleFramePayloadLimit: Long,
        chunkedPayloadLimit: Long,
        ackTimeoutMs: Long = WsPendingRequests.DEFAULT_TIMEOUT_MS,
        requireAuthenticated: Boolean = false,
    ): WsPayloadSendResult {
        val session = sessions[appInstanceId] ?: return WsPayloadSendResult.Failed
        if (requireAuthenticated && !session.isAuthenticated) {
            logger.warn { "Refusing WebSocket paste push to $appInstanceId over unauthenticated session" }
            return WsPayloadSendResult.Failed
        }
        if (WsCapability.PASTE_PUSH_ACK !in session.peerCapabilities) {
            return sendWithPayloadLimits(session, appInstanceId, envelope, singleFramePayloadLimit, chunkedPayloadLimit)
        }

        val pending = pendingRequests.open(appInstanceId, session)
        try {
            if (sessions[appInstanceId] !== session) {
                return WsPayloadSendResult.Failed
            }
            val sendResult =
                sendWithPayloadLimits(
                    session,
                    appInstanceId,
                    envelope.copy(requestId = pending.requestId),
                    singleFramePayloadLimit,
                    chunkedPayloadLimit,
                )
            if (sendResult != WsPayloadSendResult.Sent) return sendResult

            val response =
                try {
                    pending.await(ackTimeoutMs)
                } catch (_: TimeoutCancellationException) {
                    logger.warn { "WebSocket paste acknowledgement timed out for $appInstanceId" }
                    return WsPayloadSendResult.Failed
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    logger.warn(e) { "WebSocket paste acknowledgement failed for $appInstanceId" }
                    return WsPayloadSendResult.Failed
                }
            return when (response.type) {
                WsMessageType.PASTE_PUSH_ACK -> WsPayloadSendResult.Sent
                WsMessageType.ERROR -> {
                    val detail = response.payload.decodeToString().ifEmpty { "no detail" }
                    logger.warn { "WebSocket paste rejected by $appInstanceId: $detail" }
                    WsPayloadSendResult.Rejected(detail)
                }
                else -> {
                    logger.warn { "Unexpected WebSocket paste response from $appInstanceId: ${response.type}" }
                    WsPayloadSendResult.Failed
                }
            }
        } finally {
            pending.close()
        }
    }

    private suspend fun sendWithPayloadLimits(
        session: WsSession,
        appInstanceId: String,
        envelope: WsEnvelope,
        singleFramePayloadLimit: Long,
        chunkedPayloadLimit: Long,
    ): WsPayloadSendResult =
        try {
            session.sendEnvelopeWithPayloadLimits(
                envelope = envelope,
                singleFramePayloadLimit = singleFramePayloadLimit,
                chunkedPayloadLimit = chunkedPayloadLimit,
            )
        } catch (e: CancellationException) {
            currentCoroutineContext().ensureActive()
            logger.warn(e) { "WebSocket send cancelled by closed session for $appInstanceId" }
            notifySessionClosed(appInstanceId, session)
            WsPayloadSendResult.Failed
        } catch (e: Exception) {
            logger.warn(e) { "WebSocket send failed for $appInstanceId" }
            notifySessionClosed(appInstanceId, session)
            WsPayloadSendResult.Failed
        }

    companion object {
        private const val PROBE_CLOSE_TIMEOUT_MS = 1_000L
        internal const val SIMULTANEOUS_HANDSHAKE_WINDOW_MS = 15_000L
    }
}
