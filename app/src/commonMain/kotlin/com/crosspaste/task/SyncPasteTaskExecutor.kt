package com.crosspaste.task

import com.crosspaste.app.AppControl
import com.crosspaste.app.AppInfo
import com.crosspaste.config.CommonConfigManager
import com.crosspaste.db.paste.PasteDao
import com.crosspaste.db.sync.HostInfo
import com.crosspaste.db.sync.SyncState
import com.crosspaste.db.task.PasteTask
import com.crosspaste.db.task.SyncExtraInfo
import com.crosspaste.db.task.TaskType
import com.crosspaste.dto.notice.OversizePasteNotice
import com.crosspaste.exception.StandardErrorCode
import com.crosspaste.net.VersionRelation
import com.crosspaste.net.clientapi.ClientApiResult
import com.crosspaste.net.clientapi.FailureResult
import com.crosspaste.net.clientapi.PasteClientApi
import com.crosspaste.net.clientapi.SuccessResult
import com.crosspaste.net.clientapi.createFailureResult
import com.crosspaste.net.filter
import com.crosspaste.net.ws.WS_MAX_FRAME_SIZE
import com.crosspaste.net.ws.WS_MAX_PAYLOAD_SIZE
import com.crosspaste.net.ws.WsEnvelope
import com.crosspaste.net.ws.WsMessageHandler
import com.crosspaste.net.ws.WsMessageType
import com.crosspaste.net.ws.WsPayloadSendResult
import com.crosspaste.net.ws.WsSessionManager
import com.crosspaste.paste.PasteData
import com.crosspaste.paste.item.PasteFiles
import com.crosspaste.secure.SecureStore
import com.crosspaste.sync.SyncHandler
import com.crosspaste.sync.SyncManager
import com.crosspaste.sync.isSyncEnabledForType
import com.crosspaste.utils.HostAndPort
import com.crosspaste.utils.NetUtils
import com.crosspaste.utils.TaskUtils
import com.crosspaste.utils.buildUrl
import com.crosspaste.utils.getJsonUtils
import com.crosspaste.utils.ioDispatcher
import com.crosspaste.utils.namedScope
import io.github.oshai.kotlinlogging.KotlinLogging
import io.ktor.util.collections.ConcurrentMap
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.withTimeoutOrNull
import kotlin.collections.filter
import kotlin.coroutines.cancellation.CancellationException

class SyncPasteTaskExecutor(
    private val appControl: AppControl,
    private val appInfo: AppInfo,
    private val configManager: CommonConfigManager,
    private val pasteDao: PasteDao,
    private val pasteClientApi: PasteClientApi,
    private val secureStore: SecureStore,
    private val syncManager: SyncManager,
    private val wsSessionManager: WsSessionManager,
    private val wsSingleFramePayloadLimit: Long = WS_MAX_FRAME_SIZE,
    private val wsChunkedPayloadLimit: Long = WS_MAX_PAYLOAD_SIZE,
    private val resolveHostname: suspend (String) -> String? = NetUtils::resolveHostnameToIpv4,
    private val relayHostnameResolveTimeoutMs: Long = RELAY_HOSTNAME_RESOLVE_TIMEOUT_MS,
) : SingleTypeTaskExecutor {

    private val logger = KotlinLogging.logger {}

    private val jsonUtils = getJsonUtils()

    private val ioScope = namedScope(ioDispatcher, "SyncPasteTaskExecutor")

    // Remembers the last HTTP endpoint that failed over to an active WebSocket reverse channel,
    // so subsequent pastes to the same unreachable endpoint (e.g. a packet-dropping asymmetric
    // firewall) reuse the live WebSocket immediately instead of blocking for the HTTP timeout on
    // every copy. Automatically bypassed whenever the peer's host/port changes or WS drops.
    private val reverseChannelEndpoints: MutableMap<String, HostAndPort> = ConcurrentMap()

    override val taskType: Int = TaskType.SYNC_PASTE_TASK

    override suspend fun doExecuteTask(pasteTask: PasteTask): PasteTaskResult {
        val syncExtraInfo: SyncExtraInfo = TaskUtils.getExtraInfo(pasteTask, SyncExtraInfo::class)

        val pasteDataId =
            pasteTask.pasteDataId
                ?: return createEmptyResult(syncExtraInfo)

        return pasteDao.getNoDeletePasteData(pasteDataId)?.let { pasteData ->
            // Check if sync is enabled for this paste type
            if (!isSyncEnabledForPasteType(pasteData)) {
                logger.debug { "Sync disabled for paste type: ${pasteData.getType().name}" }
                return@let createEmptyResult(syncExtraInfo)
            }

            val syncResults = executeSyncTasks(pasteData, syncExtraInfo)
            processResults(syncResults, syncExtraInfo, pasteTask.modifyTime)
        } ?: run {
            createEmptyResult(syncExtraInfo)
        }
    }

    private fun isSyncEnabledForPasteType(pasteData: PasteData): Boolean =
        configManager.config.value.isSyncEnabledForType(pasteData.getType())

    private fun createEmptyResult(syncExtraInfo: SyncExtraInfo): PasteTaskResult {
        syncExtraInfo.syncFails.clear()
        return SuccessPasteTaskResult(jsonUtils.JSON.encodeToString(syncExtraInfo))
    }

    private suspend fun executeSyncTasks(
        pasteData: PasteData,
        syncExtraInfo: SyncExtraInfo,
    ): Map<String, ClientApiResult> {
        val deferredResults: MutableList<Deferred<Pair<String, ClientApiResult>>> = mutableListOf()

        val candidates = getEligibleSyncHandlers(syncExtraInfo)
        // Every candidate of this round counts as seen, including ones already
        // reached in an earlier attempt, so a receiver never relays back to them.
        val outgoingSeen =
            syncExtraInfo.seenAppInstanceIds +
                syncExtraInfo.appInstanceId +
                appInfo.appInstanceId +
                candidates.keys
        val targets =
            candidates.filterKeys { key ->
                syncExtraInfo.syncFails.isEmpty() || syncExtraInfo.syncFails.contains(key)
            }
        for (handler in targets) {
            val deferred = createSyncTask(handler.key, handler.value, pasteData, outgoingSeen)
            deferredResults.add(deferred)
        }

        return deferredResults.associate { it.await() }
    }

    // Only CONNECTED handlers are eligible: a stale row left behind by a peer whose
    // appInstanceId changed keeps the last known address, so pushing to DISCONNECTED
    // handlers delivers duplicates to whoever now owns that address (#4894). A peer
    // that reconnects catches up via the pull cursor.
    private suspend fun getEligibleSyncHandlers(syncExtraInfo: SyncExtraInfo): Map<String, SyncHandler> =
        if (syncExtraInfo.appInstanceId == appInfo.appInstanceId) {
            syncManager.getSyncHandlers().filter { (key, handler) ->
                handler.currentSyncRuntimeInfo.allowSend &&
                    handler.currentSyncRuntimeInfo.connectState == SyncState.CONNECTED &&
                    handler.currentVersionRelation == VersionRelation.EQUAL_TO &&
                    (
                        syncExtraInfo.targetAppInstanceIds?.contains(key) != false
                    )
            }
        } else {
            syncManager.getSyncHandler(syncExtraInfo.appInstanceId)?.let { handler ->
                val sourceIsExtension = handler.currentSyncRuntimeInfo.platform.isExtension()
                val connectHostInfo = handler.resolveRelayHostInfo()
                if (sourceIsExtension || connectHostInfo != null) {
                    val candidates =
                        syncManager.getSyncHandlers().filter { (key, targetHandler) ->
                            key != syncExtraInfo.appInstanceId &&
                                key !in syncExtraInfo.seenAppInstanceIds &&
                                targetHandler.currentSyncRuntimeInfo.allowSend &&
                                targetHandler.currentSyncRuntimeInfo.connectState == SyncState.CONNECTED &&
                                targetHandler.currentVersionRelation == VersionRelation.EQUAL_TO
                        }
                    coroutineScope {
                        candidates
                            .map { (key, targetHandler) ->
                                async {
                                    val allowed =
                                        if (
                                            sourceIsExtension ||
                                            targetHandler.currentSyncRuntimeInfo.platform.isExtension()
                                        ) {
                                            // Extension devices use WebSocket — no host address to filter
                                            true
                                        } else {
                                            val targetHostInfo = targetHandler.resolveRelayHostInfo()
                                            targetHostInfo != null &&
                                                connectHostInfo != null &&
                                                !connectHostInfo.filter(targetHostInfo.hostAddress)
                                        }
                                    if (allowed) key to targetHandler else null
                                }
                            }.awaitAll()
                            .filterNotNull()
                            .toMap()
                    }
                } else {
                    mapOf()
                }
            } ?: mapOf()
        }

    /**
     * Resolves the numeric [HostInfo] for same-subnet relay filtering.
     * When a peer is connected via a manually-entered hostname, resolve that hostname to its
     * active IPv4 address under [relayHostnameResolveTimeoutMs] (dispatched on [ioScope] so a
     * stalled blocking OS lookup never hangs the caller) and pair it with any matching
     * advertised prefix so multi-homed peers are judged by their active link rather than unused
     * interfaces. Falls back to the freshest advertised IP if resolution fails or times out.
     */
    private suspend fun SyncHandler.resolveRelayHostInfo(): HostInfo? {
        val active = getConnectHostInfo()?.takeIf { it.hostAddress.isNotBlank() }
        if (active != null && !active.isHostname()) {
            return active
        }
        val activeAddress = getConnectHostAddress()?.takeIf { it.isNotBlank() }
        if (activeAddress != null && !HostInfo(32, activeAddress).isHostname()) {
            return HostInfo(
                networkPrefixLength = currentSyncRuntimeInfo.connectNetworkPrefixLength ?: 32,
                hostAddress = activeAddress,
            )
        }
        val hostname = active?.hostAddress ?: activeAddress
        if (hostname != null) {
            val resolvedIp = resolveHostnameBounded(hostname)
            if (resolvedIp != null) {
                return currentSyncRuntimeInfo.hostInfoList.firstOrNull { it.hostAddress == resolvedIp }
                    ?: HostInfo(networkPrefixLength = 32, hostAddress = resolvedIp)
            }
        }
        val numericHosts =
            currentSyncRuntimeInfo.hostInfoList.filter { it.hostAddress.isNotBlank() && !it.isHostname() }
        val freshestLastSeen = numericHosts.maxOfOrNull { it.lastSeen }
        val freshestNumeric =
            if (freshestLastSeen != null) {
                numericHosts.filter { it.lastSeen == freshestLastSeen }
            } else {
                emptyList()
            }
        // Only fall back to an advertised IP when it is unambiguous (single freshest address).
        // On a multi-homed peer where DNS timed out, avoid suppressing relay based on a guess
        // that might pick an unused interface.
        return freshestNumeric.singleOrNull() ?: active
    }

    private suspend fun resolveHostnameBounded(hostname: String): String? =
        withTimeoutOrNull(relayHostnameResolveTimeoutMs) {
            resolveHostname(hostname)
        }

    private fun createSyncTask(
        handlerKey: String,
        handler: SyncHandler,
        pasteData: PasteData,
        seenAppInstanceIds: Set<String>,
    ): Deferred<Pair<String, ClientApiResult>> =
        ioScope.async {
            runCatching {
                val result = syncPasteToTarget(handlerKey, handler, pasteData, seenAppInstanceIds)

                if (result is SuccessResult) {
                    appControl.completeSendOperation()
                }

                Pair(handlerKey, result)
            }.getOrElse { error ->
                if (error is CancellationException) throw error
                createExceptionResult(handlerKey)
            }
        }

    private fun createExceptionResult(handlerKey: String): Pair<String, ClientApiResult> =
        Pair(
            handlerKey,
            createFailureResult(
                StandardErrorCode.SYNC_PASTE_ERROR,
                "Failed to sync paste to $handlerKey",
            ),
        )

    companion object {
        /** Chrome extension per-file size limit (1MB). */
        const val EXTENSION_MAX_FILE_SIZE: Long = 1L * 1024 * 1024

        /** Chrome extension total files size limit (32MB). */
        const val EXTENSION_MAX_TOTAL_FILE_SIZE: Long = 32L * 1024 * 1024

        /** Bound on DNS/mDNS lookups during relay subnet filtering so a stalled hostname never hangs a batch. */
        const val RELAY_HOSTNAME_RESOLVE_TIMEOUT_MS: Long = 250L
    }

    private suspend fun syncPasteToTarget(
        handlerKey: String,
        handler: SyncHandler,
        pasteData: PasteData,
        seenAppInstanceIds: Set<String>,
    ): ClientApiResult {
        val syncRuntimeInfo = handler.currentSyncRuntimeInfo
        val port = syncRuntimeInfo.port
        val targetAppInstanceId = syncRuntimeInfo.appInstanceId

        if (!appControl.isSendEnabled()) {
            return createFailureResult(
                StandardErrorCode.SYNC_NOT_ALLOW_SEND_BY_APP,
                "Failed to send paste to $handlerKey",
            )
        }

        // Extension devices have file size limits — skip file-type pastes that exceed them
        if (syncRuntimeInfo.platform.isExtension() && pasteData.isFileType()) {
            val pasteFiles = pasteData.getPasteItem(PasteFiles::class)
            val oversizeNotice =
                if (pasteFiles == null) null else detectExtensionOversize(pasteFiles)
            if (pasteFiles == null || oversizeNotice != null) {
                logger.info {
                    "Skipping file-type paste sync to extension $handlerKey: " +
                        if (pasteFiles == null) {
                            "unable to resolve PasteFiles for size check"
                        } else {
                            "file size exceeds extension limit (reason=${oversizeNotice?.reason})"
                        }
                }
                if (oversizeNotice != null) {
                    notifyExtensionOversize(targetAppInstanceId, oversizeNotice)
                }
                return SuccessResult()
            }
        }

        // 1. Extension targets always use WebSocket
        if (syncRuntimeInfo.platform.isExtension()) {
            return trySendViaWebSocket(targetAppInstanceId, pasteData, isExtensionTarget = true)?.result
                ?: createFailureResult(
                    StandardErrorCode.SYNC_PASTE_ERROR,
                    "WebSocket send failed for extension $handlerKey",
                )
        }

        // 2. Regular devices prefer HTTP (supports concurrent chunk transfer for large files)
        val hostAddress = handler.getConnectHostAddress()
        if (hostAddress != null) {
            return sendToHostWithWebSocketFallback(
                handlerKey = handlerKey,
                targetAppInstanceId = targetAppInstanceId,
                hostAndPort = HostAndPort(hostAddress, port),
                pasteData = pasteData,
                seenAppInstanceIds = seenAppInstanceIds,
            )
        }

        // 3. No host address — fall back to WebSocket
        return trySendViaWebSocket(
            targetAppInstanceId,
            pasteData,
            isExtensionTarget = false,
            seenAppInstanceIds,
        )?.result
            ?: createFailureResult(
                StandardErrorCode.CANT_GET_SYNC_ADDRESS,
                "Failed to get connect host address by $handlerKey and WebSocket unavailable",
            )
    }

    private suspend fun sendToHostWithWebSocketFallback(
        handlerKey: String,
        targetAppInstanceId: String,
        hostAndPort: HostAndPort,
        pasteData: PasteData,
        seenAppInstanceIds: Set<String>,
    ): ClientApiResult {
        if (reverseChannelEndpoints[targetAppInstanceId] == hostAndPort &&
            wsSessionManager.isAuthenticatedConnected(targetAppInstanceId)
        ) {
            val wsOutcome =
                trySendViaWebSocket(targetAppInstanceId, pasteData, isExtensionTarget = false, seenAppInstanceIds)
            if (wsOutcome != null && !wsOutcome.tryHttpFallback) {
                return wsOutcome.result
            }
            reverseChannelEndpoints.remove(targetAppInstanceId)
        }

        val httpResult =
            try {
                pasteClientApi.sendPaste(
                    pasteData,
                    targetAppInstanceId,
                    seenAppInstanceIds,
                ) {
                    buildUrl(hostAndPort)
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                logger.info(e) { "HTTP send to $handlerKey failed with exception, checking WebSocket fallback" }
                createFailureResult(
                    StandardErrorCode.SYNC_PASTE_ERROR,
                    "Failed to sync paste to $handlerKey: ${e.message}",
                )
            }
        if (httpResult is SuccessResult) {
            reverseChannelEndpoints.remove(targetAppInstanceId)
            return httpResult
        }
        if (!shouldFallbackToWebSocket(httpResult) ||
            !wsSessionManager.isAuthenticatedConnected(targetAppInstanceId)
        ) {
            return httpResult
        }
        // HTTP path unreachable (asymmetric firewall / stale address): reuse the reverse
        // channel the peer opened to us instead of failing the sync.
        logger.info { "HTTP send to $handlerKey failed, falling back to WebSocket reverse channel" }
        val wsOutcome =
            trySendViaWebSocket(targetAppInstanceId, pasteData, isExtensionTarget = false, seenAppInstanceIds)
        if (wsOutcome?.result is SuccessResult) {
            reverseChannelEndpoints[targetAppInstanceId] = hostAndPort
        }
        return wsOutcome?.result ?: httpResult
    }

    private data class WsSendOutcome(
        val result: ClientApiResult,
        val tryHttpFallback: Boolean = false,
    )

    private fun shouldFallbackToWebSocket(httpResult: ClientApiResult): Boolean {
        if (httpResult !is FailureResult) return true
        return !httpResult.exception.match(StandardErrorCode.SYNC_NOT_ALLOW_RECEIVE_BY_APP) &&
            !httpResult.exception.match(StandardErrorCode.SYNC_NOT_ALLOW_SEND_BY_APP) &&
            !httpResult.exception.match(StandardErrorCode.SYNC_PASTE_REJECTED_BY_PEER)
    }

    private fun isTemporaryWsIngestionFailure(detail: String): Boolean =
        detail.equals(WsMessageHandler.PASTE_INGESTION_FAILED_ERROR, ignoreCase = true) ||
            detail.equals(WsMessageHandler.NO_SYNC_HANDLER_ERROR, ignoreCase = true)

    private suspend fun trySendViaWebSocket(
        targetAppInstanceId: String,
        pasteData: PasteData,
        isExtensionTarget: Boolean,
        // Extensions never relay, so they are not sent one
        seenAppInstanceIds: Set<String> = emptySet(),
    ): WsSendOutcome? =
        runCatching {
            val jsonBytes = getJsonUtils().JSON.encodeToString(pasteData).encodeToByteArray()
            val encrypt = configManager.getCurrentConfig().enableEncryptSync
            val payload =
                if (encrypt) {
                    secureStore.getMessageProcessor(targetAppInstanceId).encrypt(jsonBytes)
                } else {
                    jsonBytes
                }
            val envelope =
                WsEnvelope(
                    type = WsMessageType.PASTE_PUSH,
                    payload = payload,
                    encrypted = encrypt,
                    relaySeen = seenAppInstanceIds,
                )
            // Native pairing v2 deliberately keeps the 1 MiB WebSocket payload
            // contract; file bytes use HTTPS. Pairing v3 opts into the larger
            // logical-message cap through chunking. Extension clients remain
            // single-frame but use the browser-compatible message cap. The
            // manager selects the limit and sends through one session snapshot,
            // so a reconnect cannot change capability between those operations.
            val singleFramePayloadLimit =
                if (isExtensionTarget) wsChunkedPayloadLimit else wsSingleFramePayloadLimit
            when (
                val sendResult =
                    wsSessionManager.sendPastePush(
                        appInstanceId = targetAppInstanceId,
                        envelope = envelope,
                        singleFramePayloadLimit = singleFramePayloadLimit,
                        chunkedPayloadLimit = wsChunkedPayloadLimit,
                        requireAuthenticated = !isExtensionTarget,
                    )
            ) {
                WsPayloadSendResult.Sent -> WsSendOutcome(SuccessResult())
                WsPayloadSendResult.Failed -> null // WebSocket send failed, fall back to HTTP
                is WsPayloadSendResult.Rejected ->
                    if (isTemporaryWsIngestionFailure(sendResult.detail)) {
                        WsSendOutcome(
                            createFailureResult(
                                StandardErrorCode.SYNC_PASTE_ERROR,
                                "Temporary paste ingestion failure on $targetAppInstanceId: ${sendResult.detail}",
                            ),
                        )
                    } else {
                        WsSendOutcome(
                            createFailureResult(
                                StandardErrorCode.SYNC_PASTE_REJECTED_BY_PEER,
                                "Paste rejected by $targetAppInstanceId: ${sendResult.detail}",
                            ),
                        )
                    }
                is WsPayloadSendResult.PayloadTooLarge -> {
                    logger.warn {
                        "WS paste push to $targetAppInstanceId rejected: " +
                            "payload ${sendResult.payloadSize} bytes exceeds limit ${sendResult.payloadLimit}"
                    }
                    WsSendOutcome(
                        result =
                            createFailureResult(
                                StandardErrorCode.SYNC_PASTE_ERROR,
                                "Paste payload ${sendResult.payloadSize} bytes exceeds " +
                                    "WebSocket limit for $targetAppInstanceId",
                            ),
                        tryHttpFallback = true,
                    )
                }
            }
        }.onFailure { e ->
            logger.warn(e) { "WebSocket paste send failed for $targetAppInstanceId, falling back to HTTP" }
        }.getOrNull()

    /**
     * Returns a notice describing why [pasteFiles] exceeds the Chrome extension
     * per-file / total-size limits, or null if it's within bounds.
     */
    private fun detectExtensionOversize(pasteFiles: PasteFiles): OversizePasteNotice? {
        val oversizeFile =
            pasteFiles.fileInfoTreeMap.entries.firstOrNull { (_, info) ->
                info.size > EXTENSION_MAX_FILE_SIZE
            }
        if (oversizeFile != null) {
            return OversizePasteNotice(
                reason = OversizePasteNotice.Reason.FILE_TOO_LARGE,
                fileName = oversizeFile.key,
                actualSize = oversizeFile.value.size,
                sizeLimitBytes = EXTENSION_MAX_FILE_SIZE,
            )
        }
        if (pasteFiles.size > EXTENSION_MAX_TOTAL_FILE_SIZE) {
            return OversizePasteNotice(
                reason = OversizePasteNotice.Reason.TOTAL_TOO_LARGE,
                fileName = null,
                actualSize = pasteFiles.size,
                sizeLimitBytes = EXTENSION_MAX_TOTAL_FILE_SIZE,
            )
        }
        return null
    }

    private suspend fun notifyExtensionOversize(
        targetAppInstanceId: String,
        notice: OversizePasteNotice,
    ) {
        runCatching {
            val payload = getJsonUtils().JSON.encodeToString(notice).encodeToByteArray()
            val envelope =
                WsEnvelope(
                    type = WsMessageType.PASTE_REJECTED_OVERSIZE,
                    payload = payload,
                )
            wsSessionManager.send(targetAppInstanceId, envelope)
        }.onFailure { e ->
            logger.warn(e) { "Failed to send PASTE_REJECTED_OVERSIZE to $targetAppInstanceId" }
        }
    }

    private fun processResults(
        results: Map<String, ClientApiResult>,
        syncExtraInfo: SyncExtraInfo,
        startTime: Long,
    ): PasteTaskResult {
        val fails: Map<String, FailureResult> =
            results
                .filter { it.value is FailureResult }
                .mapValues { it.value as FailureResult }

        syncExtraInfo.syncFails.clear()

        return if (fails.isEmpty()) {
            SuccessPasteTaskResult(jsonUtils.JSON.encodeToString(syncExtraInfo))
        } else {
            // Retry decisions are per target: a non-retriable failure (e.g. a stale
            // row's NOT_MATCH_APP_INSTANCE_ID) only drops its own target from
            // syncFails, so transient failures on other targets still get retried.
            val retriableFails = fails.filterValues { !isNonRetriable(it) }

            syncExtraInfo.syncFails.addAll(retriableFails.keys)
            TaskUtils.createFailurePasteTaskResult(
                logger = logger,
                retryHandler = { retriableFails.isNotEmpty() && syncExtraInfo.executionHistories.size < 3 },
                startTime = startTime,
                fails = fails.values,
                extraInfo = syncExtraInfo,
            )
        }
    }

    private fun isNonRetriable(failure: FailureResult): Boolean =
        failure.exception.match(StandardErrorCode.SYNC_NOT_ALLOW_RECEIVE_BY_APP) ||
            failure.exception.match(StandardErrorCode.SYNC_NOT_ALLOW_SEND_BY_APP) ||
            failure.exception.match(StandardErrorCode.DECRYPT_FAIL) ||
            failure.exception.match(StandardErrorCode.SYNC_PASTE_REJECTED_BY_PEER) ||
            failure.exception.match(StandardErrorCode.NOT_MATCH_APP_INSTANCE_ID)
}
