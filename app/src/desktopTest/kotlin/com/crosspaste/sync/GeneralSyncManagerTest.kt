package com.crosspaste.sync

import com.crosspaste.db.sync.ConnectInfo
import com.crosspaste.db.sync.HostInfo
import com.crosspaste.db.sync.SyncRuntimeInfo
import com.crosspaste.db.sync.SyncRuntimeInfoDao
import com.crosspaste.db.sync.SyncState
import com.crosspaste.dto.sync.SyncInfo
import com.crosspaste.net.clientapi.RequestTimeout
import com.crosspaste.net.clientapi.SuccessResult
import com.crosspaste.net.clientapi.SyncClientApi
import com.crosspaste.net.ws.WsSession
import com.crosspaste.net.ws.WsSessionManager
import com.crosspaste.pairing.v3.PairingCapabilityFlag
import com.crosspaste.platform.Platform
import com.crosspaste.ui.devices.DeviceScopeFactory
import io.ktor.websocket.WebSocketSession
import io.mockk.coEvery
import io.mockk.coVerify
import io.mockk.every
import io.mockk.just
import io.mockk.mockk
import io.mockk.runs
import io.mockk.slot
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.job
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.yield
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

@OptIn(ExperimentalCoroutinesApi::class)
class GeneralSyncManagerTest {

    private companion object {
        // The ws tests put the sync handlers on the test dispatcher, which brings
        // SyncPollingManager's `while (isActive) { delay(...) }` loop onto virtual
        // time — advanceUntilIdle() would never return. Advance a bounded amount
        // instead: enough for the handler chain, short of the polling wall clock.
        const val SMALL_ADVANCE_MS = 100L
    }

    @Test
    fun pairingCredentialType_requiresBothPeersForV3() {
        assertEquals(PairingCredentialType.V3_PIN, selectPairingCredentialType(3, 3))
        assertEquals(PairingCredentialType.SAS_CODE, selectPairingCredentialType(3, 2))
        assertEquals(PairingCredentialType.SAS_CODE, selectPairingCredentialType(1, 2))
        assertEquals(PairingCredentialType.QR_BEARER_TOKEN, selectPairingCredentialType(1, 3))
        assertEquals(PairingCredentialType.QR_BEARER_TOKEN, selectPairingCredentialType(2, 3))
        assertEquals(PairingCredentialType.QR_BEARER_TOKEN, selectPairingCredentialType(3, 1))
        assertEquals(PairingCredentialType.QR_BEARER_TOKEN, selectPairingCredentialType(3, null))
    }

    /**
     * A handler scope on the test dispatcher: a child of [this] so the test's
     * childScope.cancel() stops the polling loops, but with its own Job so
     * SyncHandler.cancelScope() still only tears down that one handler.
     */
    private fun CoroutineScope.handlerScope(): CoroutineScope =
        CoroutineScope(coroutineContext + Job(coroutineContext.job))

    private fun createMocks(): Mocks =
        Mocks(
            deviceScopeFactory = mockk(relaxed = true),
            syncResolver = mockk(relaxed = true),
            syncRuntimeInfoDao = mockk(relaxed = true),
            syncClientApi = mockk(relaxed = true),
        )

    private fun createSyncManager(
        mocks: Mocks,
        scope: CoroutineScope,
        localPairingVersion: Int = 2,
        pendingExchangeLedger: PendingExchangeLedger = PendingExchangeLedger(),
    ): GeneralSyncManager =
        GeneralSyncManager(
            realTimeSyncScope = scope,
            pendingExchangeLedger = pendingExchangeLedger,
            syncResolver = mocks.syncResolver,
            syncRuntimeInfoDao = mocks.syncRuntimeInfoDao,
            syncClientApi = mocks.syncClientApi,
            wsSessionManager = WsSessionManager(),
            pairingCapabilityFlag = PairingCapabilityFlag(localPairingVersion),
        )

    @Test
    fun exchangeKeysForPairing_recordsGenerationBeforeAsyncDispatch() =
        runTest {
            val mocks = createMocks()
            val syncRuntimeInfo =
                createTestSyncRuntimeInfo(
                    connectState = SyncState.UNVERIFIED,
                )
            every { mocks.syncRuntimeInfoDao.getAllSyncRuntimeInfosFlow() } returns
                MutableStateFlow(listOf(syncRuntimeInfo))
            coEvery { mocks.syncResolver.emitEvent(any()) } just runs
            val ledger = PendingExchangeLedger()
            val childScope = CoroutineScope(coroutineContext + Job())
            val syncManager =
                createSyncManager(
                    mocks = mocks,
                    scope = childScope,
                    pendingExchangeLedger = ledger,
                )
            syncManager.start()
            advanceUntilIdle()

            syncManager.exchangeKeysForPairing(syncRuntimeInfo.appInstanceId)

            val generation = ledger.current(syncRuntimeInfo.appInstanceId)
            assertNotNull(generation)
            advanceUntilIdle()
            coVerify(exactly = 1) {
                mocks.syncResolver.emitEvent(
                    match {
                        it is SyncEvent.ExchangeKeysForPairing &&
                            it.generation == generation
                    },
                )
            }
        }

    @Test
    fun wsSessionOpened_triggersImmediateForceResolve() =
        runTest {
            val mocks = createMocks()
            val syncRuntimeInfo =
                createTestSyncRuntimeInfo(
                    connectState = SyncState.DISCONNECTED,
                )
            every { mocks.syncRuntimeInfoDao.getAllSyncRuntimeInfosFlow() } returns
                MutableStateFlow(listOf(syncRuntimeInfo))
            coEvery { mocks.syncResolver.emitEvent(any()) } just runs
            val wsSessionManager = WsSessionManager()
            val childScope = CoroutineScope(coroutineContext + Job())
            val syncManager =
                GeneralSyncManager(
                    realTimeSyncScope = childScope,
                    pendingExchangeLedger = PendingExchangeLedger(),
                    syncResolver = mocks.syncResolver,
                    syncRuntimeInfoDao = mocks.syncRuntimeInfoDao,
                    syncClientApi = mocks.syncClientApi,
                    wsSessionManager = wsSessionManager,
                    pairingCapabilityFlag = PairingCapabilityFlag(2),
                    syncHandlerScopeFactory = { childScope.handlerScope() },
                )
            syncManager.start()
            advanceTimeBy(SMALL_ADVANCE_MS)

            val wsSession =
                WsSession(
                    mockk<WebSocketSession>(relaxed = true) {
                        every { coroutineContext } returns Job()
                    },
                    syncRuntimeInfo.appInstanceId,
                )
            wsSessionManager.registerSession(syncRuntimeInfo.appInstanceId, wsSession)
            advanceTimeBy(SMALL_ADVANCE_MS)

            coVerify(exactly = 1) {
                mocks.syncResolver.emitEvent(
                    match {
                        it is SyncEvent.ForceResolve &&
                            it.syncRuntimeInfo.appInstanceId == syncRuntimeInfo.appInstanceId
                    },
                )
            }
            childScope.cancel()
        }

    @Test
    fun wsSessionRegisteredBeforeHandlerCreation_stillTriggersForceResolve() =
        runTest {
            val mocks = createMocks()
            val syncRuntimeInfo =
                createTestSyncRuntimeInfo(
                    connectState = SyncState.DISCONNECTED,
                )
            every { mocks.syncRuntimeInfoDao.getAllSyncRuntimeInfosFlow() } returns
                MutableStateFlow(listOf(syncRuntimeInfo))
            coEvery { mocks.syncResolver.emitEvent(any()) } just runs
            val wsSessionManager = WsSessionManager()
            // Register the session BEFORE start(): the onSessionOpened hook is not
            // wired yet, so the open event is dropped — exactly the interleaving
            // where the peer's socket lands while its handler does not exist yet.
            val wsSession =
                WsSession(
                    mockk<WebSocketSession>(relaxed = true) {
                        every { coroutineContext } returns Job()
                    },
                    syncRuntimeInfo.appInstanceId,
                )
            wsSessionManager.registerSession(syncRuntimeInfo.appInstanceId, wsSession)

            val childScope = CoroutineScope(coroutineContext + Job())
            val syncManager =
                GeneralSyncManager(
                    realTimeSyncScope = childScope,
                    pendingExchangeLedger = PendingExchangeLedger(),
                    syncResolver = mocks.syncResolver,
                    syncRuntimeInfoDao = mocks.syncRuntimeInfoDao,
                    syncClientApi = mocks.syncClientApi,
                    wsSessionManager = wsSessionManager,
                    pairingCapabilityFlag = PairingCapabilityFlag(2),
                    syncHandlerScopeFactory = { childScope.handlerScope() },
                )
            syncManager.start()
            advanceTimeBy(SMALL_ADVANCE_MS)

            // The post-write isConnected re-check must fire even though the
            // opened callback never saw a handler.
            coVerify(exactly = 1) {
                mocks.syncResolver.emitEvent(
                    match {
                        it is SyncEvent.ForceResolve &&
                            it.syncRuntimeInfo.appInstanceId == syncRuntimeInfo.appInstanceId
                    },
                )
            }
            childScope.cancel()
        }

    private fun createTestSyncRuntimeInfo(
        appInstanceId: String = "test-app-1",
        deviceId: String = "test-device-1",
        connectState: Int = SyncState.CONNECTED,
    ): SyncRuntimeInfo =
        SyncRuntimeInfo(
            appInstanceId = appInstanceId,
            appVersion = "1.0.0",
            userName = "testUser",
            deviceId = deviceId,
            deviceName = "Test Device",
            platform =
                Platform(
                    name = "Desktop",
                    arch = "x86_64",
                    bitMode = 64,
                    version = "1.0.0",
                ),
            connectState = connectState,
            allowSend = true,
            allowReceive = true,
        )

    data class Mocks(
        val deviceScopeFactory: DeviceScopeFactory,
        val syncResolver: SyncResolverApi,
        val syncRuntimeInfoDao: SyncRuntimeInfoDao,
        val syncClientApi: SyncClientApi,
    )

    @Test
    fun testInitialState() =
        runTest {
            val mocks = createMocks()
            val childScope = CoroutineScope(coroutineContext + Job())
            val syncManager = createSyncManager(mocks, childScope)

            assertTrue(syncManager.realTimeSyncRuntimeInfos.value.isEmpty())
            assertTrue(syncManager.getSyncHandlers().isEmpty())
        }

    @Test
    fun testStartOnlyCallsOnce() =
        runTest {
            val mocks = createMocks()
            val testSyncRuntimeInfo = createTestSyncRuntimeInfo()
            every { mocks.syncRuntimeInfoDao.getAllSyncRuntimeInfosFlow() } returns
                MutableStateFlow(listOf(testSyncRuntimeInfo))

            coEvery { mocks.syncResolver.emitEvent(any()) } just runs

            val childScope = CoroutineScope(coroutineContext + Job())
            val syncManager = createSyncManager(mocks, childScope)

            syncManager.start()
            syncManager.start() // Second call should be ignored

            advanceUntilIdle()

            assertEquals(1, syncManager.getSyncHandlers().size)
        }

    @Test
    fun testCreateSyncHandler() =
        runTest {
            val mocks = createMocks()
            val childScope = CoroutineScope(coroutineContext + Job())
            val syncManager = createSyncManager(mocks, childScope)
            val testSyncInfo = createTestSyncRuntimeInfo()

            val handler = syncManager.createSyncHandler(testSyncInfo)

            assertNotNull(handler)
            assertEquals(testSyncInfo.appInstanceId, handler.currentSyncRuntimeInfo.appInstanceId)
        }

    @Test
    fun testRemoveSyncHandler() =
        runTest {
            val mocks = createMocks()
            val testSyncRuntimeInfo = createTestSyncRuntimeInfo()

            every { mocks.syncRuntimeInfoDao.getAllSyncRuntimeInfosFlow() } returns
                MutableStateFlow(listOf(testSyncRuntimeInfo))

            coEvery { mocks.syncResolver.emitEvent(any()) } just runs

            val childScope = CoroutineScope(coroutineContext + Job())
            val syncManager = createSyncManager(mocks, childScope)

            syncManager.start()

            advanceUntilIdle()

            syncManager.removeSyncHandler(testSyncRuntimeInfo.appInstanceId)

            advanceUntilIdle()

            coVerify { mocks.syncResolver.emitEvent(any()) }
        }

    @Test
    fun automaticSyncInfoWrites_droppedWhileRemovalInFlight_allowedAfterRowDeleted() =
        runTest {
            // R2-06-002: removal notifies the peer before deleting the row, so an mDNS
            // refresh or inbound trust landing in between must not re-insert the device.
            val mocks = createMocks()
            val runtimeInfo = createTestSyncRuntimeInfo()
            val syncInfo = SyncTestFixtures.createSyncInfo(appInstanceId = runtimeInfo.appInstanceId)
            val dbFlow = MutableStateFlow(listOf(runtimeInfo))
            every { mocks.syncRuntimeInfoDao.getAllSyncRuntimeInfosFlow() } returns dbFlow
            // RemoveDevice is still "notifying the peer": the resolver never deletes here.
            coEvery { mocks.syncResolver.emitEvent(any()) } just runs

            val childScope = CoroutineScope(coroutineContext + Job())
            val syncManager = createSyncManager(mocks, childScope)
            syncManager.start()
            advanceUntilIdle()

            syncManager.removeSyncHandler(runtimeInfo.appInstanceId)
            advanceUntilIdle()

            syncManager.updateSyncInfo(syncInfo)
            syncManager.trustSyncInfo(syncInfo, "192.168.1.100")
            advanceUntilIdle()

            coVerify(exactly = 0) { mocks.syncRuntimeInfoDao.insertOrUpdateSyncInfo(any(), any()) }

            // Row deleted: the DB flow drops it and the device can be added again.
            dbFlow.value = emptyList()
            advanceUntilIdle()

            syncManager.updateSyncInfo(syncInfo)
            advanceUntilIdle()

            coVerify(exactly = 1) { mocks.syncRuntimeInfoDao.insertOrUpdateSyncInfo(syncInfo, any()) }
            childScope.cancel()
        }

    @Test
    fun testTrustByTokenWithNonExistentHandler() =
        runTest {
            val mocks = createMocks()
            val childScope = CoroutineScope(coroutineContext + Job())
            val syncManager = createSyncManager(mocks, childScope)

            // Should not throw exception when handler doesn't exist
            syncManager.trustByBearerToken("non-existent", QrBearerToken(123456)) {
                // Callback should be called with false
                assertEquals(false, it)
            }
        }

    @Test
    fun testUpdateSyncInfoNewInstance() =
        runTest {
            val mocks = createMocks()
            val syncInfo = SyncTestFixtures.createSyncInfo(pairingVersion = 2)

            coEvery { mocks.syncRuntimeInfoDao.insertOrUpdateSyncInfo(any<SyncInfo>()) } just runs

            val childScope = CoroutineScope(coroutineContext + Job())
            val syncManager = createSyncManager(mocks, childScope)
            syncManager.start()

            syncManager.updateSyncInfo(syncInfo)

            assertEquals(
                PairingCredentialType.SAS_CODE,
                syncManager.pairingCredentialTypes.value[syncInfo.appInfo.appInstanceId],
            )
            advanceUntilIdle()

            coVerify { mocks.syncRuntimeInfoDao.insertOrUpdateSyncInfo(syncInfo) }
        }

    @Test
    fun updateSyncInfo_v3PeerUsesPinWhenLocalCapabilityIsEnabled() =
        runTest {
            val mocks = createMocks()
            val syncInfo = SyncTestFixtures.createSyncInfo(pairingVersion = 3)
            val childScope = CoroutineScope(coroutineContext + Job())
            val syncManager = createSyncManager(mocks, childScope, localPairingVersion = 3)

            syncManager.updateSyncInfo(syncInfo)

            assertEquals(
                PairingCredentialType.V3_PIN,
                syncManager.pairingCredentialTypes.value[syncInfo.appInfo.appInstanceId],
            )
        }

    @Test
    fun updateSyncInfo_legacyPeerWithoutPairingVersionUsesBearerToken() =
        runTest {
            val mocks = createMocks()
            val syncInfo = SyncTestFixtures.createSyncInfo(pairingVersion = null)

            coEvery { mocks.syncRuntimeInfoDao.insertOrUpdateSyncInfo(any<SyncInfo>()) } just runs

            val childScope = CoroutineScope(coroutineContext + Job())
            val syncManager = createSyncManager(mocks, childScope)

            syncManager.updateSyncInfo(syncInfo)

            assertEquals(
                PairingCredentialType.QR_BEARER_TOKEN,
                syncManager.pairingCredentialTypes.value[syncInfo.appInfo.appInstanceId],
            )
        }

    @Test
    fun refreshPairingCredentialType_fetchesPersistedUnverifiedDeviceMetadata() =
        runTest {
            val mocks = createMocks()
            val appInstanceId = "test-app-1"
            val syncInfosFlow =
                MutableStateFlow(
                    listOf(
                        createTestSyncRuntimeInfo(
                            appInstanceId = appInstanceId,
                            connectState = SyncState.UNVERIFIED,
                        ).copy(connectHostAddress = "192.168.1.100"),
                    ),
                )
            val syncInfo = SyncTestFixtures.createSyncInfo(appInstanceId = appInstanceId, pairingVersion = 2)

            every { mocks.syncRuntimeInfoDao.getAllSyncRuntimeInfosFlow() } returns syncInfosFlow
            coEvery { mocks.syncClientApi.syncInfo(any()) } returns SuccessResult(syncInfo)

            val childScope = CoroutineScope(coroutineContext + Job())
            val syncManager = createSyncManager(mocks, childScope)
            syncManager.start()
            advanceUntilIdle()

            val result = syncManager.refreshPairingCredentialType(appInstanceId)

            assertEquals(PairingCredentialRefreshResult.Resolved(PairingCredentialType.SAS_CODE), result)
            assertEquals(
                PairingCredentialType.SAS_CODE,
                syncManager.pairingCredentialTypes.value[appInstanceId],
            )
        }

    @Test
    fun refreshPairingCredentialType_rejectsMismatchedDeviceIdentity() =
        runTest {
            val mocks = createMocks()
            val appInstanceId = "test-app-1"
            val syncInfosFlow =
                MutableStateFlow(
                    listOf(
                        createTestSyncRuntimeInfo(
                            appInstanceId = appInstanceId,
                            connectState = SyncState.UNVERIFIED,
                        ).copy(connectHostAddress = "192.168.1.100"),
                    ),
                )
            val wrongDevice = SyncTestFixtures.createSyncInfo(appInstanceId = "different-app", pairingVersion = 2)

            every { mocks.syncRuntimeInfoDao.getAllSyncRuntimeInfosFlow() } returns syncInfosFlow
            coEvery { mocks.syncClientApi.syncInfo(any()) } returns SuccessResult(wrongDevice)

            val childScope = CoroutineScope(coroutineContext + Job())
            val syncManager = createSyncManager(mocks, childScope)
            syncManager.start()
            advanceUntilIdle()

            val result = syncManager.refreshPairingCredentialType(appInstanceId)

            assertEquals(PairingCredentialRefreshResult.IdentityMismatch, result)
            assertNull(syncManager.pairingCredentialTypes.value[appInstanceId])
        }

    @Test
    fun refreshPairingCredentialType_networkFailureIsRetryable() =
        runTest {
            val mocks = createMocks()
            val appInstanceId = "test-app-1"
            every { mocks.syncRuntimeInfoDao.getAllSyncRuntimeInfosFlow() } returns
                MutableStateFlow(
                    listOf(
                        createTestSyncRuntimeInfo(
                            appInstanceId = appInstanceId,
                            connectState = SyncState.UNVERIFIED,
                        ).copy(connectHostAddress = "192.168.1.100"),
                    ),
                )
            coEvery { mocks.syncClientApi.syncInfo(any()) } returns RequestTimeout

            val childScope = CoroutineScope(coroutineContext + Job())
            val syncManager = createSyncManager(mocks, childScope)
            syncManager.start()
            advanceUntilIdle()

            val result = syncManager.refreshPairingCredentialType(appInstanceId)

            assertEquals(PairingCredentialRefreshResult.RetryableFailure, result)
            assertNull(syncManager.pairingCredentialTypes.value[appInstanceId])
        }

    @Test
    fun refreshPairingCredentialType_deviceRemovedDuringRequestDropsMetadata() =
        runTest {
            val mocks = createMocks()
            val appInstanceId = "test-app-1"
            val syncInfosFlow =
                MutableStateFlow(
                    listOf(
                        createTestSyncRuntimeInfo(
                            appInstanceId = appInstanceId,
                            connectState = SyncState.UNVERIFIED,
                        ).copy(connectHostAddress = "192.168.1.100"),
                    ),
                )
            val syncInfo = SyncTestFixtures.createSyncInfo(appInstanceId = appInstanceId, pairingVersion = 2)

            every { mocks.syncRuntimeInfoDao.getAllSyncRuntimeInfosFlow() } returns syncInfosFlow
            coEvery { mocks.syncClientApi.syncInfo(any()) } coAnswers {
                syncInfosFlow.value = emptyList()
                yield()
                SuccessResult(syncInfo)
            }

            val childScope = CoroutineScope(coroutineContext + Job())
            val syncManager = createSyncManager(mocks, childScope)
            syncManager.start()
            advanceUntilIdle()

            val result = syncManager.refreshPairingCredentialType(appInstanceId)

            assertEquals(PairingCredentialRefreshResult.DeviceUnavailable, result)
            assertNull(syncManager.pairingCredentialTypes.value[appInstanceId])
        }

    @Test
    fun testRefreshDoesNotThrowException() =
        runTest {
            val mocks = createMocks()
            val testSyncRuntimeInfo = createTestSyncRuntimeInfo()

            every { mocks.syncRuntimeInfoDao.getAllSyncRuntimeInfosFlow() } returns
                MutableStateFlow(listOf(testSyncRuntimeInfo))

            coEvery { mocks.syncResolver.emitEvent(any()) } just runs

            val childScope = CoroutineScope(coroutineContext + Job())
            val syncManager = createSyncManager(mocks, childScope)

            syncManager.start()

            // Test that refresh methods don't throw exceptions
            syncManager.refresh(callback = { })
            advanceUntilIdle()

            coVerify { mocks.syncResolver.emitEvent(any()) }

            syncManager.refresh(listOf("test-app-1"), callback = { })
            advanceUntilIdle()

            coVerify { mocks.syncResolver.emitEvent(any()) }
        }

    @Test
    fun testStop() =
        runTest {
            val mocks = createMocks()
            every { mocks.syncRuntimeInfoDao.getAllSyncRuntimeInfosFlow() } returns
                MutableStateFlow(emptyList())

            val childScope = CoroutineScope(coroutineContext + Job())
            val syncManager = createSyncManager(mocks, childScope)

            syncManager.start()
            advanceTimeBy(100)
            syncManager.stop()

            // stop() must tear down the real-time scope it started with.
            assertTrue(childScope.coroutineContext[Job]!!.isCancelled)

            // A second stop() is a no-op and must not undo the teardown.
            syncManager.stop()
            assertTrue(childScope.coroutineContext[Job]!!.isCancelled)
        }

    @Test
    fun testStartInitializesFromDatabaseEmptyList() =
        runTest {
            val mocks = createMocks()
            val syncInfosFlow = MutableStateFlow<List<SyncRuntimeInfo>>(emptyList())

            every { mocks.syncRuntimeInfoDao.getAllSyncRuntimeInfosFlow() } returns syncInfosFlow

            val childScope = CoroutineScope(coroutineContext + Job())
            val syncManager = createSyncManager(mocks, childScope)
            syncManager.start()

            advanceUntilIdle()

            assertEquals(0, syncManager.realTimeSyncRuntimeInfos.value.size)
            assertEquals(0, syncManager.getSyncHandlers().size)

            syncManager.stop()
        }

    @Test
    fun testCreateSyncHandlerWithMultipleRuntimeInfos() =
        runTest {
            val mocks = createMocks()

            val testSyncInfo1 = createTestSyncRuntimeInfo("app-1", "device-1")
            val testSyncInfo2 = createTestSyncRuntimeInfo("app-2", "device-2")

            val syncInfosFlow = MutableStateFlow<List<SyncRuntimeInfo>>(emptyList())

            every { mocks.syncRuntimeInfoDao.getAllSyncRuntimeInfosFlow() } returns syncInfosFlow

            val childScope = CoroutineScope(coroutineContext + Job())
            val syncManager = createSyncManager(mocks, childScope)
            syncManager.start()

            syncInfosFlow.value = listOf(testSyncInfo1, testSyncInfo2)

            advanceUntilIdle()

            // Test createSyncHandler functionality directly
            val handler1 = syncManager.getSyncHandler(testSyncInfo1.appInstanceId)
            val handler2 = syncManager.getSyncHandler(testSyncInfo2.appInstanceId)

            // Verify handlers are created correctly
            assertNotNull(handler1)
            assertNotNull(handler2)
            assertEquals("app-1", handler1.currentSyncRuntimeInfo.appInstanceId)
            assertEquals("app-2", handler2.currentSyncRuntimeInfo.appInstanceId)
            assertEquals("device-1", handler1.currentSyncRuntimeInfo.deviceId)
            assertEquals("device-2", handler2.currentSyncRuntimeInfo.deviceId)
        }

    @Test
    fun trustSyncInfo_prependsObservedRemoteAddressWhenCrossSubnet() =
        runTest {
            val mocks = createMocks()
            val syncInfo =
                SyncTestFixtures.createSyncInfo(
                    appInstanceId = "tailscale-peer",
                    hostInfoList = listOf(HostInfo(24, "192.168.1.10")),
                    port = 13129,
                )
            val savedSyncInfo = slot<SyncInfo>()
            val savedConnectInfo = mutableListOf<ConnectInfo?>()
            coEvery {
                mocks.syncRuntimeInfoDao.insertOrUpdateSyncInfo(
                    capture(savedSyncInfo),
                    captureNullable(savedConnectInfo),
                )
            } just runs

            val childScope = CoroutineScope(coroutineContext + Job())
            val syncManager = createSyncManager(mocks, childScope)

            syncManager.trustSyncInfo(
                syncInfo = syncInfo,
                host = "100.64.0.2",
                observedRemoteAddress = "::ffff:100.64.0.1",
            )
            advanceUntilIdle()

            assertEquals(
                listOf(HostInfo(32, "100.64.0.1"), HostInfo(24, "192.168.1.10")),
                savedSyncInfo.captured.endpointInfo.hostInfoList,
            )
            assertEquals(listOf<ConnectInfo?>(null), savedConnectInfo)
            childScope.cancel()
        }

    @Test
    fun trustSyncInfo_ignoresLoopbackAndExtensionObservedRemoteAddress() =
        runTest {
            val mocks = createMocks()
            val desktopSyncInfo =
                SyncTestFixtures.createSyncInfo(
                    appInstanceId = "desktop-peer",
                    hostInfoList = listOf(HostInfo(24, "192.168.1.10")),
                    port = 13129,
                )
            val extensionBase =
                SyncTestFixtures.createSyncInfo(
                    appInstanceId = "ext-peer",
                    hostInfoList = emptyList(),
                    port = 13129,
                )
            val extensionSyncInfo =
                extensionBase.copy(
                    endpointInfo =
                        extensionBase.endpointInfo.copy(
                            platform = Platform(Platform.CHROME_EXTENSION, "web", 64, "1.0"),
                        ),
                )
            val zeroPortSyncInfo =
                SyncTestFixtures.createSyncInfo(
                    appInstanceId = "zero-port-peer",
                    hostInfoList = emptyList(),
                    port = 0,
                )
            val saved = mutableListOf<SyncInfo>()
            coEvery { mocks.syncRuntimeInfoDao.insertOrUpdateSyncInfo(capture(saved), any()) } just runs

            val childScope = CoroutineScope(coroutineContext + Job())
            val syncManager = createSyncManager(mocks, childScope)

            syncManager.trustSyncInfo(desktopSyncInfo, host = "127.0.0.1", observedRemoteAddress = "127.0.0.1")
            syncManager.trustSyncInfo(extensionSyncInfo, host = "100.64.0.2", observedRemoteAddress = "100.64.0.1")
            syncManager.trustSyncInfo(zeroPortSyncInfo, host = "100.64.0.2", observedRemoteAddress = "100.64.0.1")
            advanceUntilIdle()

            assertEquals(3, saved.size)
            assertEquals(listOf(HostInfo(24, "192.168.1.10")), saved[0].endpointInfo.hostInfoList)
            assertTrue(saved[1].endpointInfo.hostInfoList.isEmpty())
            assertTrue(saved[2].endpointInfo.hostInfoList.isEmpty())
            childScope.cancel()
        }

    @Test
    fun trustSyncInfo_triggersFastReconnectWhenDisconnectedPeerGainsObservedAddress() =
        runTest {
            val mocks = createMocks()
            val runtimeInfo =
                createTestSyncRuntimeInfo(
                    appInstanceId = "tailscale-peer",
                    connectState = SyncState.DISCONNECTED,
                ).copy(hostInfoList = listOf(HostInfo(24, "192.168.1.10")))
            val syncInfo =
                SyncTestFixtures.createSyncInfo(
                    appInstanceId = "tailscale-peer",
                    hostInfoList = emptyList(),
                    port = 13129,
                )
            val dbFlow = MutableStateFlow(listOf(runtimeInfo))
            every { mocks.syncRuntimeInfoDao.getAllSyncRuntimeInfosFlow() } returns dbFlow
            val emittedEvents = mutableListOf<SyncEvent>()
            coEvery { mocks.syncResolver.emitEvent(capture(emittedEvents)) } just runs

            val childScope = CoroutineScope(coroutineContext + Job())
            val syncManager = createSyncManager(mocks, childScope)
            syncManager.start()
            advanceTimeBy(SMALL_ADVANCE_MS)
            emittedEvents.clear()

            syncManager.trustSyncInfo(
                syncInfo = syncInfo,
                host = "100.64.0.2",
                observedRemoteAddress = "100.64.0.1",
            )
            advanceTimeBy(SMALL_ADVANCE_MS)

            assertTrue(
                emittedEvents.any {
                    it is SyncEvent.ForceResolve && it.syncRuntimeInfo.appInstanceId == "tailscale-peer"
                },
                "Expected ForceResolve when a DISCONNECTED peer learns a new observed remote address",
            )

            // Once the observed address is already stored on the handler, a repeat heartbeat
            // must not keep triggering ForceResolve (e.g. if an SNAT source is unroutable).
            dbFlow.value = listOf(runtimeInfo.copy(hostInfoList = listOf(HostInfo(32, "100.64.0.1"))))
            advanceTimeBy(SMALL_ADVANCE_MS)
            emittedEvents.clear()

            syncManager.trustSyncInfo(
                syncInfo = syncInfo,
                host = "100.64.0.2",
                observedRemoteAddress = "100.64.0.1",
            )
            advanceTimeBy(SMALL_ADVANCE_MS)

            assertTrue(
                emittedEvents.none { it is SyncEvent.ForceResolve },
                "Must not re-trigger ForceResolve when the observed address is already known",
            )
            childScope.cancel()
        }

    @Test
    fun updateSyncInfoAndReconnect_triggersFastReconnectForExistingDisconnectedDevice() =
        runTest {
            val mocks = createMocks()
            val runtimeInfo =
                createTestSyncRuntimeInfo(
                    appInstanceId = "manual-peer",
                    connectState = SyncState.DISCONNECTED,
                )
            val updatedSyncInfo =
                SyncTestFixtures.createSyncInfo(
                    appInstanceId = "manual-peer",
                    hostInfoList = listOf(HostInfo(32, "100.64.0.2")),
                    port = 13129,
                )
            every { mocks.syncRuntimeInfoDao.getAllSyncRuntimeInfosFlow() } returns
                MutableStateFlow(listOf(runtimeInfo))
            val emittedEvents = mutableListOf<SyncEvent>()
            coEvery { mocks.syncResolver.emitEvent(capture(emittedEvents)) } just runs

            val childScope = CoroutineScope(coroutineContext + Job())
            val syncManager = createSyncManager(mocks, childScope)
            syncManager.start()
            advanceTimeBy(SMALL_ADVANCE_MS)
            emittedEvents.clear()

            syncManager.updateSyncInfoAndReconnect(updatedSyncInfo)
            advanceTimeBy(SMALL_ADVANCE_MS)

            coVerify(exactly = 1) { mocks.syncRuntimeInfoDao.insertOrUpdateSyncInfo(updatedSyncInfo) }
            assertTrue(
                emittedEvents.any {
                    it is SyncEvent.ForceResolve && it.syncRuntimeInfo.appInstanceId == "manual-peer"
                },
                "Expected ForceResolve after manually updating a DISCONNECTED paired device",
            )
            childScope.cancel()
        }
}
