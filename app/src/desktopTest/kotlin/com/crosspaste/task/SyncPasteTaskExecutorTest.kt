package com.crosspaste.task

import com.crosspaste.app.AppControl
import com.crosspaste.app.AppInfo
import com.crosspaste.config.AppConfig
import com.crosspaste.config.CommonConfigManager
import com.crosspaste.db.paste.PasteDao
import com.crosspaste.db.sync.HostInfo
import com.crosspaste.db.sync.SyncState
import com.crosspaste.db.task.PasteTask
import com.crosspaste.db.task.PasteTaskExtraInfo
import com.crosspaste.db.task.SyncExtraInfo
import com.crosspaste.db.task.TaskType
import com.crosspaste.exception.PasteException
import com.crosspaste.exception.StandardErrorCode
import com.crosspaste.net.VersionRelation
import com.crosspaste.net.clientapi.FailureResult
import com.crosspaste.net.clientapi.PasteClientApi
import com.crosspaste.net.clientapi.SuccessResult
import com.crosspaste.net.ws.WS_MAX_FRAME_SIZE
import com.crosspaste.net.ws.WS_MAX_PAYLOAD_SIZE
import com.crosspaste.net.ws.WsPayloadSendResult
import com.crosspaste.net.ws.WsSessionManager
import com.crosspaste.paste.PasteCollection
import com.crosspaste.paste.PasteData
import com.crosspaste.paste.PasteState
import com.crosspaste.paste.PasteType
import com.crosspaste.paste.item.CreatePasteItemHelper.createTextPasteItem
import com.crosspaste.platform.Platform
import com.crosspaste.secure.SecureMessageProcessor
import com.crosspaste.secure.SecureStore
import com.crosspaste.sync.SyncHandler
import com.crosspaste.sync.SyncManager
import com.crosspaste.sync.SyncTestFixtures
import com.crosspaste.sync.SyncTestFixtures.createConnectedSyncRuntimeInfo
import com.crosspaste.utils.getJsonUtils
import io.mockk.coEvery
import io.mockk.coVerify
import io.mockk.every
import io.mockk.mockk
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.test.runTest
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

class SyncPasteTaskExecutorTest {

    private val jsonUtils = getJsonUtils()

    private class TestDeps {
        val appControl: AppControl = mockk(relaxed = true)
        val appInfo: AppInfo =
            AppInfo(
                appInstanceId = "local-app-1",
                appVersion = "1.0.0",
                appRevision = "abc",
                userName = "testUser",
            )
        val configManager: CommonConfigManager = mockk(relaxed = true)
        val pasteDao: PasteDao = mockk(relaxed = true)
        val pasteClientApi: PasteClientApi = mockk(relaxed = true)
        val secureStore: SecureStore = mockk(relaxed = true)
        val syncManager: SyncManager = mockk(relaxed = true)
        val wsSessionManager: WsSessionManager =
            mockk(relaxed = true) {
                every { isConnected(any()) } returns false
            }

        val config = mockk<AppConfig>(relaxed = true)

        init {
            every { config.enableSyncText } returns true
            every { config.enableSyncUrl } returns true
            every { config.enableSyncHtml } returns true
            every { config.enableSyncRtf } returns true
            every { config.enableSyncImage } returns true
            every { config.enableSyncFile } returns true
            every { config.enableSyncColor } returns true
            every { configManager.config } returns MutableStateFlow(config)
            every { configManager.getCurrentConfig() } returns config
            coEvery { appControl.isSendEnabled() } returns true
        }

        fun createExecutor(
            wsSingleFramePayloadLimit: Long = WS_MAX_FRAME_SIZE,
            wsChunkedPayloadLimit: Long = WS_MAX_PAYLOAD_SIZE,
            resolveHostname: suspend (String) -> String? = { null },
            relayHostnameResolveTimeoutMs: Long = SyncPasteTaskExecutor.RELAY_HOSTNAME_RESOLVE_TIMEOUT_MS,
        ): SyncPasteTaskExecutor =
            SyncPasteTaskExecutor(
                appControl = appControl,
                appInfo = appInfo,
                configManager = configManager,
                pasteDao = pasteDao,
                pasteClientApi = pasteClientApi,
                secureStore = secureStore,
                syncManager = syncManager,
                wsSessionManager = wsSessionManager,
                wsSingleFramePayloadLimit = wsSingleFramePayloadLimit,
                wsChunkedPayloadLimit = wsChunkedPayloadLimit,
                resolveHostname = resolveHostname,
                relayHostnameResolveTimeoutMs = relayHostnameResolveTimeoutMs,
            )
    }

    private fun createPasteTask(
        pasteDataId: Long? = 1L,
        extraInfo: SyncExtraInfo = SyncExtraInfo(appInstanceId = "local-app-1"),
    ): PasteTask {
        val extraInfoJson = jsonUtils.JSON.encodeToString(extraInfo as com.crosspaste.db.task.PasteTaskExtraInfo)
        return PasteTask(
            taskId = 1L,
            pasteDataId = pasteDataId,
            taskType = TaskType.SYNC_PASTE_TASK,
            createTime = System.currentTimeMillis(),
            modifyTime = System.currentTimeMillis(),
            extraInfo = extraInfoJson,
        )
    }

    private fun createMockPasteData(pasteType: PasteType = PasteType.TEXT_TYPE): PasteData {
        val pasteData = mockk<PasteData>(relaxed = true)
        every { pasteData.getType() } returns pasteType
        return pasteData
    }

    private fun createRealTextPasteData(text: String): PasteData {
        val textItem = createTextPasteItem(identifiers = listOf("text"), text = text)
        return PasteData(
            appInstanceId = "local-app-1",
            pasteAppearItem = textItem,
            pasteCollection = PasteCollection(listOf()),
            pasteType = PasteType.TEXT_TYPE.type,
            source = null,
            size = textItem.size,
            hash = textItem.hash,
            pasteState = PasteState.LOADED,
            createTime = 0L,
        )
    }

    private fun createMockSyncHandler(
        appInstanceId: String = "remote-app-1",
        allowSend: Boolean = true,
        versionRelation: VersionRelation = VersionRelation.EQUAL_TO,
        connectHostAddress: String? = "192.168.1.100",
        connectState: Int = SyncState.CONNECTED,
    ): SyncHandler {
        val handler = mockk<SyncHandler>(relaxed = true)
        val syncRuntimeInfo =
            createConnectedSyncRuntimeInfo(
                appInstanceId = appInstanceId,
                hostAddress = connectHostAddress ?: "192.168.1.100",
            ).copy(allowSend = allowSend, connectState = connectState)
        every { handler.currentSyncRuntimeInfo } returns syncRuntimeInfo
        every { handler.currentVersionRelation } returns versionRelation
        coEvery { handler.getConnectHostAddress() } returns connectHostAddress
        return handler
    }

    // ========== A. Early exits ==========

    @Test
    fun doExecuteTask_nullPasteDataId_returnsSuccess() =
        runTest {
            val deps = TestDeps()
            val executor = deps.createExecutor()
            val task = createPasteTask(pasteDataId = null)

            val result = executor.doExecuteTask(task)

            assertTrue(result is SuccessPasteTaskResult)
        }

    @Test
    fun doExecuteTask_pasteNotFound_returnsSuccess() =
        runTest {
            val deps = TestDeps()
            val executor = deps.createExecutor()
            val task = createPasteTask()

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns null

            val result = executor.doExecuteTask(task)

            assertTrue(result is SuccessPasteTaskResult)
        }

    @Test
    fun doExecuteTask_syncDisabledForTextType_returnsSuccess() =
        runTest {
            val deps = TestDeps()

            val config = mockk<AppConfig>(relaxed = true)
            every { config.enableSyncText } returns false
            every { deps.configManager.config } returns MutableStateFlow(config)
            every { deps.configManager.getCurrentConfig() } returns config

            val executor = deps.createExecutor()
            val task = createPasteTask()
            val pasteData = createMockPasteData(PasteType.TEXT_TYPE)

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns pasteData

            val result = executor.doExecuteTask(task)

            assertTrue(result is SuccessPasteTaskResult)
        }

    @Test
    fun doExecuteTask_noEligibleHandlers_returnsSuccess() =
        runTest {
            val deps = TestDeps()
            val executor = deps.createExecutor()
            val task = createPasteTask()
            val pasteData = createMockPasteData()

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns pasteData
            coEvery { deps.syncManager.getSyncHandlers() } returns emptyMap()

            val result = executor.doExecuteTask(task)

            assertTrue(result is SuccessPasteTaskResult)
        }

    // ========== B. Handler eligibility ==========

    @Test
    fun doExecuteTask_localPaste_filtersHandlerByAllowSend() =
        runTest {
            val deps = TestDeps()
            val executor = deps.createExecutor()
            val task = createPasteTask()
            val pasteData = createMockPasteData()

            val handlerAllowed = createMockSyncHandler("remote-1", allowSend = true)
            val handlerNotAllowed = createMockSyncHandler("remote-2", allowSend = false)

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns pasteData
            coEvery { deps.syncManager.getSyncHandlers() } returns
                mapOf("remote-1" to handlerAllowed, "remote-2" to handlerNotAllowed)
            coEvery { deps.pasteClientApi.sendPaste(any(), any(), any(), any()) } returns SuccessResult()

            val result = executor.doExecuteTask(task)

            assertTrue(result is SuccessPasteTaskResult)
            coVerify(exactly = 1) { deps.pasteClientApi.sendPaste(any(), eq("remote-1"), any(), any()) }
        }

    @Test
    fun doExecuteTask_httpFailsWithLiveWebSocket_fallsBackToReverseChannel() =
        runTest {
            // Asymmetric firewall: the stored HTTP address is unreachable, but the peer
            // opened a WebSocket to us. The sync must reuse that reverse channel instead
            // of failing.
            val deps = TestDeps()
            val executor = deps.createExecutor()
            val task = createPasteTask()
            val pasteData = createRealTextPasteData("reverse-channel")
            val handler = createMockSyncHandler("remote-1", connectHostAddress = "192.168.1.100")

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns pasteData
            coEvery { deps.syncManager.getSyncHandlers() } returns mapOf("remote-1" to handler)
            coEvery { deps.pasteClientApi.sendPaste(any(), any(), any(), any()) } returns
                FailureResult(PasteException(StandardErrorCode.SYNC_PASTE_ERROR.toErrorCode(), "connection refused"))
            every { deps.wsSessionManager.isAuthenticatedConnected("remote-1") } returns true
            coEvery {
                deps.wsSessionManager.sendPastePush(
                    any(),
                    any(),
                    any(),
                    any(),
                    requireAuthenticated = true,
                )
            } returns WsPayloadSendResult.Sent

            val result = executor.doExecuteTask(task)

            assertTrue(result is SuccessPasteTaskResult)
            coVerify(exactly = 1) { deps.pasteClientApi.sendPaste(any(), eq("remote-1"), any(), any()) }
            coVerify(exactly = 1) {
                deps.wsSessionManager.sendPastePush(
                    eq("remote-1"),
                    any(),
                    any(),
                    any(),
                    requireAuthenticated = true,
                )
            }
        }

    @Test
    fun doExecuteTask_httpThrowsTransportExceptionWithLiveWebSocket_fallsBackAndCachesReverseChannel() =
        runTest {
            // Real PasteClientApi.sendPaste throws Ktor transport exceptions (ConnectException /
            // HttpRequestTimeoutException) when the peer is firewalled. The executor must catch
            // that exception, deliver over the live WebSocket, and skip the unreachable HTTP
            // endpoint on subsequent copies to avoid paying the HTTP timeout on every paste.
            val deps = TestDeps()
            val executor = deps.createExecutor()
            val pasteData = createRealTextPasteData("reverse-channel-exception")
            val handler = createMockSyncHandler("remote-1", connectHostAddress = "192.168.1.100")

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns pasteData
            coEvery { deps.syncManager.getSyncHandlers() } returns mapOf("remote-1" to handler)
            coEvery { deps.pasteClientApi.sendPaste(any(), any(), any(), any()) } throws
                java.net.ConnectException("Connection refused")
            every { deps.wsSessionManager.isAuthenticatedConnected("remote-1") } returns true
            coEvery {
                deps.wsSessionManager.sendPastePush(
                    any(),
                    any(),
                    any(),
                    any(),
                    requireAuthenticated = true,
                )
            } returns WsPayloadSendResult.Sent

            val firstResult = executor.doExecuteTask(createPasteTask(pasteDataId = 1L))
            val secondResult = executor.doExecuteTask(createPasteTask(pasteDataId = 2L))

            assertTrue(firstResult is SuccessPasteTaskResult)
            assertTrue(secondResult is SuccessPasteTaskResult)
            coVerify(exactly = 1) { deps.pasteClientApi.sendPaste(any(), eq("remote-1"), any(), any()) }
            coVerify(exactly = 2) {
                deps.wsSessionManager.sendPastePush(
                    eq("remote-1"),
                    any(),
                    any(),
                    any(),
                    requireAuthenticated = true,
                )
            }
        }

    @Test
    fun doExecuteTask_httpFailsWithUnauthenticatedWebSocket_doesNotFallbackToReverseChannel() =
        runTest {
            val deps = TestDeps()
            val executor = deps.createExecutor()
            val pasteData = createRealTextPasteData("unauthenticated-ws")
            val handler = createMockSyncHandler("remote-1", connectHostAddress = "192.168.1.100")

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns pasteData
            coEvery { deps.syncManager.getSyncHandlers() } returns mapOf("remote-1" to handler)
            coEvery { deps.pasteClientApi.sendPaste(any(), any(), any(), any()) } throws
                java.net.ConnectException("Connection refused")
            every { deps.wsSessionManager.isConnected("remote-1") } returns true
            every { deps.wsSessionManager.isAuthenticatedConnected("remote-1") } returns false

            val result = executor.doExecuteTask(createPasteTask())

            assertTrue(result is FailurePasteTaskResult)
            coVerify(exactly = 0) {
                deps.wsSessionManager.sendPastePush(any(), any(), any(), any(), any(), any())
            }
        }

    @Test
    fun doExecuteTask_httpFailsWithTemporaryWsIngestionError_preservesRetry() =
        runTest {
            val deps = TestDeps()
            val executor = deps.createExecutor()
            val pasteData = createRealTextPasteData("temp-ingestion-error")
            val handler = createMockSyncHandler("remote-1", connectHostAddress = "192.168.1.100")

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns pasteData
            coEvery { deps.syncManager.getSyncHandlers() } returns mapOf("remote-1" to handler)
            coEvery { deps.pasteClientApi.sendPaste(any(), any(), any(), any()) } returns
                FailureResult(PasteException(StandardErrorCode.SYNC_PASTE_ERROR.toErrorCode(), "temp db error"))
            every { deps.wsSessionManager.isAuthenticatedConnected("remote-1") } returns true
            coEvery {
                deps.wsSessionManager.sendPastePush(
                    any(),
                    any(),
                    any(),
                    any(),
                    requireAuthenticated = true,
                )
            } returns WsPayloadSendResult.Rejected("Paste ingestion failed")

            val result = executor.doExecuteTask(createPasteTask())

            val failResult = result as FailurePasteTaskResult
            assertTrue(failResult.needRetry)
        }

    @Test
    fun doExecuteTask_freshPairingNoSyncHandlerOverWs_retriesAndSucceedsOnceRegistered() =
        runTest {
            val deps = TestDeps()
            val executor = deps.createExecutor()
            val pasteData = createRealTextPasteData("fresh-pairing-paste")
            val handler = createMockSyncHandler("remote-1", connectHostAddress = "192.168.1.100")

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns pasteData
            coEvery { deps.syncManager.getSyncHandlers() } returns mapOf("remote-1" to handler)
            coEvery { deps.pasteClientApi.sendPaste(any(), any(), any(), any()) } returnsMany
                listOf(
                    FailureResult(
                        PasteException(StandardErrorCode.NOT_FOUND_APP_INSTANCE_ID.toErrorCode(), "not registered yet"),
                    ),
                    FailureResult(
                        PasteException(StandardErrorCode.SYNC_PASTE_ERROR.toErrorCode(), "firewall"),
                    ),
                )
            every { deps.wsSessionManager.isAuthenticatedConnected("remote-1") } returns true
            coEvery {
                deps.wsSessionManager.sendPastePush(
                    any(),
                    any(),
                    any(),
                    any(),
                    requireAuthenticated = true,
                )
            } returnsMany listOf(WsPayloadSendResult.Rejected("No sync handler"), WsPayloadSendResult.Sent)

            val firstResult = executor.doExecuteTask(createPasteTask()) as FailurePasteTaskResult
            assertTrue(firstResult.needRetry)

            val retryExtraInfo =
                jsonUtils.JSON.decodeFromString<PasteTaskExtraInfo>(
                    firstResult.newExtraInfo,
                ) as SyncExtraInfo
            assertTrue("remote-1" in retryExtraInfo.syncFails)

            val secondResult = executor.doExecuteTask(createPasteTask(extraInfo = retryExtraInfo))
            assertTrue(secondResult is SuccessPasteTaskResult)
        }

    @Test
    fun doExecuteTask_cachedReverseChannelTemporaryWsIngestionError_preservesRetryWithoutHttpDial() =
        runTest {
            val deps = TestDeps()
            val executor = deps.createExecutor()
            val pasteData = createRealTextPasteData("cached-temp-ingestion-error")
            val handler = createMockSyncHandler("remote-1", connectHostAddress = "192.168.1.100")

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns pasteData
            coEvery { deps.syncManager.getSyncHandlers() } returns mapOf("remote-1" to handler)
            coEvery { deps.pasteClientApi.sendPaste(any(), any(), any(), any()) } throws
                java.net.ConnectException("Connection refused")
            every { deps.wsSessionManager.isAuthenticatedConnected("remote-1") } returns true
            coEvery {
                deps.wsSessionManager.sendPastePush(
                    any(),
                    any(),
                    any(),
                    any(),
                    requireAuthenticated = true,
                )
            } returnsMany listOf(WsPayloadSendResult.Sent, WsPayloadSendResult.Rejected("Paste ingestion failed"))

            assertTrue(executor.doExecuteTask(createPasteTask(pasteDataId = 1L)) is SuccessPasteTaskResult)
            val secondResult = executor.doExecuteTask(createPasteTask(pasteDataId = 2L)) as FailurePasteTaskResult

            assertTrue(secondResult.needRetry)
            coVerify(exactly = 1) { deps.pasteClientApi.sendPaste(any(), eq("remote-1"), any(), any()) }
        }

    @Test
    fun doExecuteTask_httpRejectedByAppReceivePolicy_doesNotFallbackToWebSocket() =
        runTest {
            val deps = TestDeps()
            val executor = deps.createExecutor()
            val pasteData = createRealTextPasteData("policy-rejected")
            val handler = createMockSyncHandler("remote-1", connectHostAddress = "192.168.1.100")

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns pasteData
            coEvery { deps.syncManager.getSyncHandlers() } returns mapOf("remote-1" to handler)
            coEvery { deps.pasteClientApi.sendPaste(any(), any(), any(), any()) } returns
                FailureResult(
                    PasteException(StandardErrorCode.SYNC_NOT_ALLOW_RECEIVE_BY_APP.toErrorCode(), "disabled"),
                )
            every { deps.wsSessionManager.isAuthenticatedConnected("remote-1") } returns true

            val result = executor.doExecuteTask(createPasteTask())

            assertTrue(result is FailurePasteTaskResult)
            coVerify(exactly = 1) { deps.pasteClientApi.sendPaste(any(), eq("remote-1"), any(), any()) }
            coVerify(exactly = 0) {
                deps.wsSessionManager.sendPastePush(any(), any(), any(), any(), any(), any())
            }
        }

    @Test
    fun doExecuteTask_localPaste_filtersHandlerByVersionRelation() =
        runTest {
            val deps = TestDeps()
            val executor = deps.createExecutor()
            val task = createPasteTask()
            val pasteData = createMockPasteData()

            val handlerEqual = createMockSyncHandler("remote-1", versionRelation = VersionRelation.EQUAL_TO)
            val handlerIncompat = createMockSyncHandler("remote-2", versionRelation = VersionRelation.LOWER_THAN)

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns pasteData
            coEvery { deps.syncManager.getSyncHandlers() } returns
                mapOf("remote-1" to handlerEqual, "remote-2" to handlerIncompat)
            coEvery { deps.pasteClientApi.sendPaste(any(), any(), any(), any()) } returns SuccessResult()

            val result = executor.doExecuteTask(task)

            assertTrue(result is SuccessPasteTaskResult)
            coVerify(exactly = 1) { deps.pasteClientApi.sendPaste(any(), eq("remote-1"), any(), any()) }
        }

    @Test
    fun doExecuteTask_localPaste_filtersDisconnectedHandler() =
        runTest {
            // #4894: a stale row left by a reinstalled peer keeps the last known
            // address but stays DISCONNECTED — it must not receive pushes
            val deps = TestDeps()
            val executor = deps.createExecutor()
            val task = createPasteTask()
            val pasteData = createMockPasteData()

            val handlerConnected = createMockSyncHandler("remote-1")
            val handlerStale = createMockSyncHandler("remote-2", connectState = SyncState.DISCONNECTED)

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns pasteData
            coEvery { deps.syncManager.getSyncHandlers() } returns
                mapOf("remote-1" to handlerConnected, "remote-2" to handlerStale)
            coEvery { deps.pasteClientApi.sendPaste(any(), any(), any(), any()) } returns SuccessResult()

            val result = executor.doExecuteTask(task)

            assertTrue(result is SuccessPasteTaskResult)
            coVerify(exactly = 1) { deps.pasteClientApi.sendPaste(any(), eq("remote-1"), any(), any()) }
            coVerify(exactly = 0) { deps.pasteClientApi.sendPaste(any(), eq("remote-2"), any(), any()) }
        }

    // ========== C. Sync execution ==========

    @Test
    fun doExecuteTask_allSucceed_returnsSuccess() =
        runTest {
            val deps = TestDeps()
            val executor = deps.createExecutor()
            val task = createPasteTask()
            val pasteData = createMockPasteData()

            val handler = createMockSyncHandler("remote-1")

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns pasteData
            coEvery { deps.syncManager.getSyncHandlers() } returns mapOf("remote-1" to handler)
            coEvery { deps.pasteClientApi.sendPaste(any(), any(), any(), any()) } returns SuccessResult()

            val result = executor.doExecuteTask(task)

            assertTrue(result is SuccessPasteTaskResult)
            coVerify { deps.appControl.completeSendOperation() }
        }

    @Test
    fun doExecuteTask_someFail_returnsFailure() =
        runTest {
            val deps = TestDeps()
            val executor = deps.createExecutor()
            val task = createPasteTask()
            val pasteData = createMockPasteData()

            val handler = createMockSyncHandler("remote-1")

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns pasteData
            coEvery { deps.syncManager.getSyncHandlers() } returns mapOf("remote-1" to handler)
            coEvery { deps.pasteClientApi.sendPaste(any(), any(), any(), any()) } returns
                FailureResult(PasteException(StandardErrorCode.UNKNOWN_ERROR.toErrorCode(), "test error"))

            val result = executor.doExecuteTask(task)

            assertTrue(result is FailurePasteTaskResult)
        }

    @Test
    fun doExecuteTask_sendDisabledByApp_returnsFailure() =
        runTest {
            val deps = TestDeps()
            coEvery { deps.appControl.isSendEnabled() } returns false

            val executor = deps.createExecutor()
            val task = createPasteTask()
            val pasteData = createMockPasteData()

            val handler = createMockSyncHandler("remote-1")

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns pasteData
            coEvery { deps.syncManager.getSyncHandlers() } returns mapOf("remote-1" to handler)

            val result = executor.doExecuteTask(task)

            assertTrue(result is FailurePasteTaskResult)
        }

    @Test
    fun doExecuteTask_noConnectHostAddress_returnsFailure() =
        runTest {
            val deps = TestDeps()
            val executor = deps.createExecutor()
            val task = createPasteTask()
            val pasteData = createMockPasteData()

            val handler = createMockSyncHandler("remote-1", connectHostAddress = null)

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns pasteData
            coEvery { deps.syncManager.getSyncHandlers() } returns mapOf("remote-1" to handler)

            val result = executor.doExecuteTask(task)

            assertTrue(result is FailurePasteTaskResult)
        }

    // ========== D. Retry logic ==========

    @Test
    fun doExecuteTask_nonRetriableError_noRetry() =
        runTest {
            val deps = TestDeps()
            val executor = deps.createExecutor()
            val task = createPasteTask()
            val pasteData = createMockPasteData()

            val handler = createMockSyncHandler("remote-1")

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns pasteData
            coEvery { deps.syncManager.getSyncHandlers() } returns mapOf("remote-1" to handler)
            coEvery { deps.pasteClientApi.sendPaste(any(), any(), any(), any()) } returns
                FailureResult(
                    PasteException(
                        StandardErrorCode.SYNC_NOT_ALLOW_RECEIVE_BY_APP.toErrorCode(),
                        "not allowed",
                    ),
                )

            val result = executor.doExecuteTask(task)

            val failResult = result as FailurePasteTaskResult
            assertTrue(!failResult.needRetry)
        }

    @Test
    fun doExecuteTask_retriableError_retryAllowed() =
        runTest {
            val deps = TestDeps()
            val executor = deps.createExecutor()
            val task = createPasteTask()
            val pasteData = createMockPasteData()

            val handler = createMockSyncHandler("remote-1")

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns pasteData
            coEvery { deps.syncManager.getSyncHandlers() } returns mapOf("remote-1" to handler)
            coEvery { deps.pasteClientApi.sendPaste(any(), any(), any(), any()) } returns
                FailureResult(
                    PasteException(
                        StandardErrorCode.UNKNOWN_ERROR.toErrorCode(),
                        "transient error",
                    ),
                )

            val result = executor.doExecuteTask(task)

            val failResult = result as FailurePasteTaskResult
            assertTrue(failResult.needRetry)
        }

    @Test
    fun doExecuteTask_mismatchAndTransientFailure_retriesOnlyTransientTarget() =
        runTest {
            // A stale target's NOT_MATCH_APP_INSTANCE_ID must not cancel the retry
            // of another target that failed transiently (#4894 review follow-up)
            val deps = TestDeps()
            val executor = deps.createExecutor()
            val task = createPasteTask()
            val pasteData = createMockPasteData()

            val staleHandler = createMockSyncHandler("stale-target")
            val transientHandler = createMockSyncHandler("transient-target")

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns pasteData
            coEvery { deps.syncManager.getSyncHandlers() } returns
                mapOf("stale-target" to staleHandler, "transient-target" to transientHandler)
            coEvery { deps.pasteClientApi.sendPaste(any(), eq("stale-target"), any(), any()) } returns
                FailureResult(
                    PasteException(
                        StandardErrorCode.NOT_MATCH_APP_INSTANCE_ID.toErrorCode(),
                        "stale identity",
                    ),
                )
            coEvery { deps.pasteClientApi.sendPaste(any(), eq("transient-target"), any(), any()) } returns
                FailureResult(
                    PasteException(
                        StandardErrorCode.UNKNOWN_ERROR.toErrorCode(),
                        "transient error",
                    ),
                )

            val result = executor.doExecuteTask(task)

            val failResult = result as FailurePasteTaskResult
            assertTrue(failResult.needRetry)
            val newExtraInfo =
                jsonUtils.JSON.decodeFromString<PasteTaskExtraInfo>(
                    failResult.newExtraInfo,
                ) as SyncExtraInfo
            assertEquals(setOf("transient-target"), newExtraInfo.syncFails)
        }

    @Test
    fun doExecuteTask_allFailuresNonRetriable_noRetryAndEmptySyncFails() =
        runTest {
            val deps = TestDeps()
            val executor = deps.createExecutor()
            val task = createPasteTask()
            val pasteData = createMockPasteData()

            val staleHandler = createMockSyncHandler("stale-target")

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns pasteData
            coEvery { deps.syncManager.getSyncHandlers() } returns mapOf("stale-target" to staleHandler)
            coEvery { deps.pasteClientApi.sendPaste(any(), eq("stale-target"), any(), any()) } returns
                FailureResult(
                    PasteException(
                        StandardErrorCode.NOT_MATCH_APP_INSTANCE_ID.toErrorCode(),
                        "stale identity",
                    ),
                )

            val result = executor.doExecuteTask(task)

            val failResult = result as FailurePasteTaskResult
            assertTrue(!failResult.needRetry)
            val newExtraInfo =
                jsonUtils.JSON.decodeFromString<PasteTaskExtraInfo>(
                    failResult.newExtraInfo,
                ) as SyncExtraInfo
            assertTrue(newExtraInfo.syncFails.isEmpty())
        }

    @Test
    fun doExecuteTask_syncDisabledForImageType_returnsSuccess() =
        runTest {
            val deps = TestDeps()

            val config = mockk<AppConfig>(relaxed = true)
            every { config.enableSyncImage } returns false
            every { deps.configManager.config } returns MutableStateFlow(config)
            every { deps.configManager.getCurrentConfig() } returns config

            val executor = deps.createExecutor()
            val task = createPasteTask()
            val pasteData = createMockPasteData(PasteType.IMAGE_TYPE)

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns pasteData

            val result = executor.doExecuteTask(task)

            assertTrue(result is SuccessPasteTaskResult)
        }

    // ========== E. WebSocket fallback ==========

    @Test
    fun doExecuteTask_wsPayloadWithinLimit_sendsViaWebSocket() =
        runTest {
            val deps = TestDeps()
            val executor = deps.createExecutor()
            val task = createPasteTask()
            val pasteData = createRealTextPasteData("hello ws")

            val handler = createMockSyncHandler("remote-1", connectHostAddress = null)

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns pasteData
            coEvery { deps.syncManager.getSyncHandlers() } returns mapOf("remote-1" to handler)
            coEvery {
                deps.wsSessionManager.sendPastePush(any(), any(), any(), any(), requireAuthenticated = true)
            } returns WsPayloadSendResult.Sent

            val result = executor.doExecuteTask(task)

            assertTrue(result is SuccessPasteTaskResult)
            coVerify(exactly = 1) {
                deps.wsSessionManager.sendPastePush(
                    "remote-1",
                    any(),
                    WS_MAX_FRAME_SIZE,
                    WS_MAX_PAYLOAD_SIZE,
                    requireAuthenticated = true,
                )
            }
        }

    @Test
    fun doExecuteTask_wsPeerRejectsPaste_failsWithoutRetry() =
        runTest {
            val deps = TestDeps()
            val executor = deps.createExecutor()
            val task = createPasteTask()
            val pasteData = createRealTextPasteData("hello ws")

            val handler = createMockSyncHandler("remote-1", connectHostAddress = null)

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns pasteData
            coEvery { deps.syncManager.getSyncHandlers() } returns mapOf("remote-1" to handler)
            coEvery {
                deps.wsSessionManager.sendPastePush(any(), any(), any(), any(), requireAuthenticated = true)
            } returns WsPayloadSendResult.Rejected("Receiving disabled for device")

            val result = executor.doExecuteTask(task)

            val failResult = result as FailurePasteTaskResult
            assertTrue(!failResult.needRetry)
            coVerify(exactly = 0) { deps.pasteClientApi.sendPaste(any(), any(), any(), any()) }
        }

    @Test
    fun doExecuteTask_legacyPeerPayloadExceedsSingleFrameLimit_failsWithoutSending() =
        runTest {
            val deps = TestDeps()
            val executor = deps.createExecutor(wsSingleFramePayloadLimit = 64)
            val task = createPasteTask()
            val pasteData = createRealTextPasteData("x".repeat(1024))

            val handler = createMockSyncHandler("remote-1", connectHostAddress = null)

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns pasteData
            coEvery { deps.syncManager.getSyncHandlers() } returns mapOf("remote-1" to handler)
            coEvery {
                deps.wsSessionManager.sendPastePush(
                    "remote-1",
                    any(),
                    64,
                    WS_MAX_PAYLOAD_SIZE,
                    requireAuthenticated = true,
                )
            } returns WsPayloadSendResult.PayloadTooLarge(1024, 64)

            val result = executor.doExecuteTask(task)

            assertTrue(result is FailurePasteTaskResult)
            coVerify(exactly = 1) {
                deps.wsSessionManager.sendPastePush(
                    "remote-1",
                    any(),
                    64,
                    WS_MAX_PAYLOAD_SIZE,
                    requireAuthenticated = true,
                )
            }
        }

    @Test
    fun doExecuteTask_chunkCapablePeer_sendsPayloadAboveSingleFrameLimit() =
        runTest {
            val deps = TestDeps()
            val executor = deps.createExecutor(wsSingleFramePayloadLimit = 64)
            val task = createPasteTask()
            val pasteData = createRealTextPasteData("x".repeat(1024))

            val handler = createMockSyncHandler("remote-1", connectHostAddress = null)

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns pasteData
            coEvery { deps.syncManager.getSyncHandlers() } returns mapOf("remote-1" to handler)
            coEvery {
                deps.wsSessionManager.sendPastePush(
                    "remote-1",
                    any(),
                    64,
                    WS_MAX_PAYLOAD_SIZE,
                    requireAuthenticated = true,
                )
            } returns WsPayloadSendResult.Sent

            val result = executor.doExecuteTask(task)

            assertTrue(result is SuccessPasteTaskResult)
            coVerify(exactly = 1) {
                deps.wsSessionManager.sendPastePush(
                    "remote-1",
                    any(),
                    64,
                    WS_MAX_PAYLOAD_SIZE,
                    requireAuthenticated = true,
                )
            }
        }

    @Test
    fun doExecuteTask_chunkCapablePeerPayloadExceedsMessageLimit_failsWithoutSending() =
        runTest {
            val deps = TestDeps()
            val executor =
                deps.createExecutor(wsSingleFramePayloadLimit = 64, wsChunkedPayloadLimit = 256)
            val task = createPasteTask()
            val pasteData = createRealTextPasteData("x".repeat(1024))

            val handler = createMockSyncHandler("remote-1", connectHostAddress = null)

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns pasteData
            coEvery { deps.syncManager.getSyncHandlers() } returns mapOf("remote-1" to handler)
            coEvery {
                deps.wsSessionManager.sendPastePush("remote-1", any(), 64, 256, requireAuthenticated = true)
            } returns WsPayloadSendResult.PayloadTooLarge(1024, 256)

            val result = executor.doExecuteTask(task)

            assertTrue(result is FailurePasteTaskResult)
            coVerify(exactly = 1) {
                deps.wsSessionManager.sendPastePush("remote-1", any(), 64, 256, requireAuthenticated = true)
            }
        }

    @Test
    fun doExecuteTask_extensionTarget_toleratesPayloadAboveSingleFrameLimit() =
        runTest {
            val deps = TestDeps()
            val executor = deps.createExecutor(wsSingleFramePayloadLimit = 64)
            val task = createPasteTask()
            val pasteData = createRealTextPasteData("x".repeat(1024))

            val handler = createMockSyncHandler("remote-1", connectHostAddress = null)
            val extensionInfo =
                handler.currentSyncRuntimeInfo.copy(
                    platform = SyncTestFixtures.TEST_PLATFORM.copy(name = Platform.CHROME_EXTENSION),
                )
            every { handler.currentSyncRuntimeInfo } returns extensionInfo

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns pasteData
            coEvery { deps.syncManager.getSyncHandlers() } returns mapOf("remote-1" to handler)
            coEvery {
                deps.wsSessionManager.sendPastePush(
                    "remote-1",
                    any(),
                    WS_MAX_PAYLOAD_SIZE,
                    WS_MAX_PAYLOAD_SIZE,
                )
            } returns WsPayloadSendResult.Sent

            val result = executor.doExecuteTask(task)

            assertTrue(result is SuccessPasteTaskResult)
            coVerify(exactly = 1) {
                deps.wsSessionManager.sendPastePush(
                    "remote-1",
                    any(),
                    WS_MAX_PAYLOAD_SIZE,
                    WS_MAX_PAYLOAD_SIZE,
                )
            }
        }

    @Test
    fun doExecuteTask_encryptedPayloadExceedsSingleFrameLimit_failsWithoutSending() =
        runTest {
            val deps = TestDeps()
            val executor = deps.createExecutor(wsSingleFramePayloadLimit = 1024)
            val task = createPasteTask()
            // Plaintext JSON stays under the limit; only the encrypted payload exceeds it
            val pasteData = createRealTextPasteData("short text")

            val handler = createMockSyncHandler("remote-1", connectHostAddress = null)
            val processor = mockk<SecureMessageProcessor>()
            every { processor.encrypt(any()) } returns ByteArray(2048)

            every { deps.config.enableEncryptSync } returns true
            coEvery { deps.secureStore.getMessageProcessor("remote-1") } returns processor
            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns pasteData
            coEvery { deps.syncManager.getSyncHandlers() } returns mapOf("remote-1" to handler)
            coEvery {
                deps.wsSessionManager.sendPastePush(
                    "remote-1",
                    any(),
                    1024,
                    WS_MAX_PAYLOAD_SIZE,
                    requireAuthenticated = true,
                )
            } returns WsPayloadSendResult.PayloadTooLarge(2048, 1024)

            val result = executor.doExecuteTask(task)

            assertTrue(result is FailurePasteTaskResult)
            coVerify(exactly = 1) {
                deps.wsSessionManager.sendPastePush(
                    "remote-1",
                    any(),
                    1024,
                    WS_MAX_PAYLOAD_SIZE,
                    requireAuthenticated = true,
                )
            }
        }

    // ========== Relay seen set ==========

    @Test
    fun doExecuteTask_localPaste_sendsEveryCandidateAsSeenEvenOnRetry() =
        runTest {
            val deps = TestDeps()
            val executor = deps.createExecutor()
            // remote-1 succeeded earlier; only remote-2 is retried
            val extraInfo = SyncExtraInfo(appInstanceId = "local-app-1")
            extraInfo.syncFails.add("remote-2")
            val task = createPasteTask(extraInfo = extraInfo)

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns createMockPasteData()
            coEvery { deps.syncManager.getSyncHandlers() } returns
                mapOf(
                    "remote-1" to createMockSyncHandler("remote-1"),
                    "remote-2" to createMockSyncHandler("remote-2", connectHostAddress = "192.168.1.101"),
                )
            coEvery { deps.pasteClientApi.sendPaste(any(), any(), any(), any()) } returns SuccessResult()

            executor.doExecuteTask(task)

            coVerify(exactly = 0) { deps.pasteClientApi.sendPaste(any(), eq("remote-1"), any(), any()) }
            coVerify(exactly = 1) {
                deps.pasteClientApi.sendPaste(
                    any(),
                    eq("remote-2"),
                    eq(setOf("local-app-1", "remote-1", "remote-2")),
                    any(),
                )
            }
        }

    @Test
    fun doExecuteTask_relay_skipsSeenDevicesAndPassesGrownSeenSet() =
        runTest {
            val deps = TestDeps()
            val executor = deps.createExecutor()
            val task =
                createPasteTask(
                    extraInfo = SyncExtraInfo(appInstanceId = "source-a", seenAppInstanceIds = setOf("remote-c")),
                )
            val source = createMockSyncHandler("source-a", connectHostAddress = "10.0.0.5")
            coEvery { source.getConnectHostInfo() } returns
                HostInfo(networkPrefixLength = 24, hostAddress = "10.0.0.5")

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns createMockPasteData()
            coEvery { deps.syncManager.getSyncHandler("source-a") } returns source
            coEvery { deps.syncManager.getSyncHandlers() } returns
                mapOf(
                    "source-a" to source,
                    "remote-b" to createMockSyncHandler("remote-b", connectHostAddress = "192.168.1.100"),
                    "remote-c" to createMockSyncHandler("remote-c", connectHostAddress = "192.168.1.101"),
                )
            coEvery { deps.pasteClientApi.sendPaste(any(), any(), any(), any()) } returns SuccessResult()

            executor.doExecuteTask(task)

            coVerify(exactly = 0) { deps.pasteClientApi.sendPaste(any(), eq("remote-c"), any(), any()) }
            coVerify(exactly = 1) {
                deps.pasteClientApi.sendPaste(
                    any(),
                    eq("remote-b"),
                    eq(setOf("remote-c", "source-a", "local-app-1", "remote-b")),
                    any(),
                )
            }
        }

    @Test
    fun doExecuteTask_relay_extensionSource_relaysToConnectedPeersWithoutHostInfo() =
        runTest {
            val deps = TestDeps()
            val executor = deps.createExecutor()
            val task =
                createPasteTask(
                    extraInfo = SyncExtraInfo(appInstanceId = "extension-source"),
                )
            val extensionHandler = createMockSyncHandler("extension-source", connectHostAddress = null)
            val extensionInfo =
                extensionHandler.currentSyncRuntimeInfo.copy(
                    platform = SyncTestFixtures.TEST_PLATFORM.copy(name = Platform.CHROME_EXTENSION),
                )
            every { extensionHandler.currentSyncRuntimeInfo } returns extensionInfo
            coEvery { extensionHandler.getConnectHostInfo() } returns null

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns createMockPasteData()
            coEvery { deps.syncManager.getSyncHandler("extension-source") } returns extensionHandler
            coEvery { deps.syncManager.getSyncHandlers() } returns
                mapOf(
                    "extension-source" to extensionHandler,
                    "remote-target" to createMockSyncHandler("remote-target", connectHostAddress = "192.168.1.100"),
                )
            coEvery { deps.pasteClientApi.sendPaste(any(), any(), any(), any()) } returns SuccessResult()

            executor.doExecuteTask(task)

            coVerify(exactly = 0) { deps.pasteClientApi.sendPaste(any(), eq("extension-source"), any(), any()) }
            coVerify(exactly = 1) {
                deps.pasteClientApi.sendPaste(
                    any(),
                    eq("remote-target"),
                    eq(setOf("extension-source", "local-app-1", "remote-target")),
                    any(),
                )
            }
        }

    @Test
    fun doExecuteTask_relay_hostnameSource_skipsSameSubnetAndRelaysCrossSubnet() =
        runTest {
            val deps = TestDeps()
            val executor = deps.createExecutor()
            val task = createPasteTask(extraInfo = SyncExtraInfo(appInstanceId = "source-host"))

            val source = createMockSyncHandler("source-host", connectHostAddress = "source.local")
            val sourceInfo =
                source.currentSyncRuntimeInfo.copy(
                    hostInfoList =
                        listOf(
                            HostInfo(networkPrefixLength = 32, hostAddress = "source.local", lastSeen = 100L),
                            HostInfo(networkPrefixLength = 24, hostAddress = "192.168.1.10", lastSeen = 200L),
                        ),
                )
            every { source.currentSyncRuntimeInfo } returns sourceInfo
            coEvery { source.getConnectHostInfo() } returns HostInfo(32, "source.local", lastSeen = 100L)

            val sameSubnetTarget = createMockSyncHandler("same-lan", connectHostAddress = "192.168.1.20")
            val otherSubnetTarget = createMockSyncHandler("other-lan", connectHostAddress = "10.0.0.5")

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns createMockPasteData()
            coEvery { deps.syncManager.getSyncHandler("source-host") } returns source
            coEvery { deps.syncManager.getSyncHandlers() } returns
                mapOf(
                    "source-host" to source,
                    "same-lan" to sameSubnetTarget,
                    "other-lan" to otherSubnetTarget,
                )
            coEvery { deps.pasteClientApi.sendPaste(any(), any(), any(), any()) } returns SuccessResult()

            executor.doExecuteTask(task)

            coVerify(exactly = 0) { deps.pasteClientApi.sendPaste(any(), eq("same-lan"), any(), any()) }
            coVerify(exactly = 1) { deps.pasteClientApi.sendPaste(any(), eq("other-lan"), any(), any()) }
        }

    @Test
    fun doExecuteTask_relay_hostnameTarget_skipsSameSubnetAndRelaysCrossSubnet() =
        runTest {
            val deps = TestDeps()
            val executor = deps.createExecutor()
            val task = createPasteTask(extraInfo = SyncExtraInfo(appInstanceId = "source-ip"))

            val source = createMockSyncHandler("source-ip", connectHostAddress = "192.168.1.10")
            coEvery { source.getConnectHostInfo() } returns HostInfo(24, "192.168.1.10")

            val sameSubnetHostTarget = createMockSyncHandler("same-host", connectHostAddress = "same.local")
            val sameSubnetInfo =
                sameSubnetHostTarget.currentSyncRuntimeInfo.copy(
                    hostInfoList =
                        listOf(
                            HostInfo(32, "same.local", lastSeen = 100L),
                            HostInfo(24, "192.168.1.20", lastSeen = 200L),
                        ),
                )
            every { sameSubnetHostTarget.currentSyncRuntimeInfo } returns sameSubnetInfo
            coEvery { sameSubnetHostTarget.getConnectHostInfo() } returns HostInfo(32, "same.local", lastSeen = 100L)

            val otherSubnetHostTarget = createMockSyncHandler("other-host", connectHostAddress = "other.local")
            val otherSubnetInfo =
                otherSubnetHostTarget.currentSyncRuntimeInfo.copy(
                    hostInfoList =
                        listOf(
                            HostInfo(32, "other.local", lastSeen = 100L),
                            HostInfo(24, "10.0.0.5", lastSeen = 200L),
                        ),
                )
            every { otherSubnetHostTarget.currentSyncRuntimeInfo } returns otherSubnetInfo
            coEvery { otherSubnetHostTarget.getConnectHostInfo() } returns HostInfo(32, "other.local", lastSeen = 100L)

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns createMockPasteData()
            coEvery { deps.syncManager.getSyncHandler("source-ip") } returns source
            coEvery { deps.syncManager.getSyncHandlers() } returns
                mapOf(
                    "source-ip" to source,
                    "same-host" to sameSubnetHostTarget,
                    "other-host" to otherSubnetHostTarget,
                )
            coEvery { deps.pasteClientApi.sendPaste(any(), any(), any(), any()) } returns SuccessResult()

            executor.doExecuteTask(task)

            coVerify(exactly = 0) { deps.pasteClientApi.sendPaste(any(), eq("same-host"), any(), any()) }
            coVerify(exactly = 1) { deps.pasteClientApi.sendPaste(any(), eq("other-host"), any(), any()) }
        }

    @Test
    fun doExecuteTask_relay_multiHomedHostnameTarget_relaysWhenActiveAddressIsCrossSubnet() =
        runTest {
            val deps = TestDeps()
            val executor =
                deps.createExecutor(
                    resolveHostname = { host ->
                        if (host == "multi.local") "10.20.0.20" else null
                    },
                )
            val task = createPasteTask(extraInfo = SyncExtraInfo(appInstanceId = "source-ip"))

            val source = createMockSyncHandler("source-ip", connectHostAddress = "192.168.1.10")
            coEvery { source.getConnectHostInfo() } returns HostInfo(24, "192.168.1.10")

            val multiHomedTarget = createMockSyncHandler("multi-target", connectHostAddress = "multi.local")
            val multiInfo =
                multiHomedTarget.currentSyncRuntimeInfo.copy(
                    hostInfoList =
                        listOf(
                            HostInfo(32, "multi.local", lastSeen = 100L),
                            HostInfo(24, "192.168.1.20", lastSeen = 200L),
                            HostInfo(24, "10.20.0.20", lastSeen = 200L),
                        ),
                )
            every { multiHomedTarget.currentSyncRuntimeInfo } returns multiInfo
            coEvery { multiHomedTarget.getConnectHostInfo() } returns HostInfo(32, "multi.local", lastSeen = 100L)

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns createMockPasteData()
            coEvery { deps.syncManager.getSyncHandler("source-ip") } returns source
            coEvery { deps.syncManager.getSyncHandlers() } returns
                mapOf(
                    "source-ip" to source,
                    "multi-target" to multiHomedTarget,
                )
            coEvery { deps.pasteClientApi.sendPaste(any(), any(), any(), any()) } returns SuccessResult()

            executor.doExecuteTask(task)

            coVerify(exactly = 1) { deps.pasteClientApi.sendPaste(any(), eq("multi-target"), any(), any()) }
        }

    @Test
    fun doExecuteTask_relay_multiHomedHostnameSource_usesActiveAddressMatchingPrefix() =
        runTest {
            val deps = TestDeps()
            val executor =
                deps.createExecutor(
                    resolveHostname = { host ->
                        if (host == "source.local") "192.168.1.10" else null
                    },
                )
            val task = createPasteTask(extraInfo = SyncExtraInfo(appInstanceId = "source-multi"))

            val source = createMockSyncHandler("source-multi", connectHostAddress = "source.local")
            val sourceInfo =
                source.currentSyncRuntimeInfo.copy(
                    hostInfoList =
                        listOf(
                            HostInfo(32, "source.local", lastSeen = 100L),
                            HostInfo(24, "10.20.0.10", lastSeen = 200L),
                            HostInfo(24, "192.168.1.10", lastSeen = 200L),
                        ),
                )
            every { source.currentSyncRuntimeInfo } returns sourceInfo
            coEvery { source.getConnectHostInfo() } returns HostInfo(32, "source.local", lastSeen = 100L)

            val sameAsActive = createMockSyncHandler("same-lan", connectHostAddress = "192.168.1.20")
            val sameAsUnused = createMockSyncHandler("other-lan", connectHostAddress = "10.20.0.20")

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns createMockPasteData()
            coEvery { deps.syncManager.getSyncHandler("source-multi") } returns source
            coEvery { deps.syncManager.getSyncHandlers() } returns
                mapOf(
                    "source-multi" to source,
                    "same-lan" to sameAsActive,
                    "other-lan" to sameAsUnused,
                )
            coEvery { deps.pasteClientApi.sendPaste(any(), any(), any(), any()) } returns SuccessResult()

            executor.doExecuteTask(task)

            coVerify(exactly = 0) { deps.pasteClientApi.sendPaste(any(), eq("same-lan"), any(), any()) }
            coVerify(exactly = 1) { deps.pasteClientApi.sendPaste(any(), eq("other-lan"), any(), any()) }
        }

    @Test
    fun doExecuteTask_relay_stalledHostnameLookupTimesOutAndStillRelaysToIpTarget() =
        runTest {
            val deps = TestDeps()
            val stalledLookup = CompletableDeferred<String?>()
            val executor =
                deps.createExecutor(
                    resolveHostname = { host ->
                        if (host == "stalled.local") stalledLookup.await() else null
                    },
                    relayHostnameResolveTimeoutMs = 50L,
                )
            val task = createPasteTask(extraInfo = SyncExtraInfo(appInstanceId = "source-ip"))

            val source = createMockSyncHandler("source-ip", connectHostAddress = "192.168.1.10")
            coEvery { source.getConnectHostInfo() } returns HostInfo(24, "192.168.1.10")

            val stalledTarget = createMockSyncHandler("stalled-host", connectHostAddress = "stalled.local")
            val stalledInfo =
                stalledTarget.currentSyncRuntimeInfo.copy(
                    hostInfoList =
                        listOf(
                            HostInfo(32, "stalled.local", lastSeen = 100L),
                            HostInfo(24, "192.168.1.30", lastSeen = 200L),
                        ),
                )
            every { stalledTarget.currentSyncRuntimeInfo } returns stalledInfo
            coEvery { stalledTarget.getConnectHostInfo() } returns HostInfo(32, "stalled.local", lastSeen = 100L)

            val ipTarget = createMockSyncHandler("direct-ip", connectHostAddress = "10.0.0.5")

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns createMockPasteData()
            coEvery { deps.syncManager.getSyncHandler("source-ip") } returns source
            coEvery { deps.syncManager.getSyncHandlers() } returns
                mapOf(
                    "source-ip" to source,
                    "stalled-host" to stalledTarget,
                    "direct-ip" to ipTarget,
                )
            coEvery { deps.pasteClientApi.sendPaste(any(), any(), any(), any()) } returns SuccessResult()

            // stalledLookup never completes; the bounded timeout falls back to the advertised IP
            // and dispatches to the cross-subnet IP target without hanging.
            executor.doExecuteTask(task)

            coVerify(exactly = 0) { deps.pasteClientApi.sendPaste(any(), eq("stalled-host"), any(), any()) }
            coVerify(exactly = 1) { deps.pasteClientApi.sendPaste(any(), eq("direct-ip"), any(), any()) }
        }

    @Test
    fun doExecuteTask_relay_multiHomedHostnameTarget_doesNotSkipOnDnsTimeout() =
        runTest {
            val deps = TestDeps()
            val stalledLookup = CompletableDeferred<String?>()
            val executor =
                deps.createExecutor(
                    resolveHostname = { host ->
                        if (host == "multi-slow.local") stalledLookup.await() else null
                    },
                    relayHostnameResolveTimeoutMs = 50L,
                )
            val task = createPasteTask(extraInfo = SyncExtraInfo(appInstanceId = "source-ip"))

            val source = createMockSyncHandler("source-ip", connectHostAddress = "192.168.1.10")
            coEvery { source.getConnectHostInfo() } returns HostInfo(24, "192.168.1.10")

            val multiHomedTarget = createMockSyncHandler("multi-target", connectHostAddress = "multi-slow.local")
            val multiInfo =
                multiHomedTarget.currentSyncRuntimeInfo.copy(
                    hostInfoList =
                        listOf(
                            HostInfo(32, "multi-slow.local", lastSeen = 100L),
                            HostInfo(24, "192.168.1.20", lastSeen = 200L),
                            HostInfo(24, "10.20.0.20", lastSeen = 200L),
                        ),
                )
            every { multiHomedTarget.currentSyncRuntimeInfo } returns multiInfo
            coEvery { multiHomedTarget.getConnectHostInfo() } returns HostInfo(32, "multi-slow.local", lastSeen = 100L)

            coEvery { deps.pasteDao.getNoDeletePasteData(any()) } returns createMockPasteData()
            coEvery { deps.syncManager.getSyncHandler("source-ip") } returns source
            coEvery { deps.syncManager.getSyncHandlers() } returns
                mapOf(
                    "source-ip" to source,
                    "multi-target" to multiHomedTarget,
                )
            coEvery { deps.pasteClientApi.sendPaste(any(), any(), any(), any()) } returns SuccessResult()

            executor.doExecuteTask(task)

            coVerify(exactly = 1) { deps.pasteClientApi.sendPaste(any(), eq("multi-target"), any(), any()) }
        }
}
