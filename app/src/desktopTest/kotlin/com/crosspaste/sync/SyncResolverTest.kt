package com.crosspaste.sync

import com.crosspaste.app.AppInfo
import com.crosspaste.app.EndpointInfoFactory
import com.crosspaste.app.RatingPromptManager
import com.crosspaste.db.sync.HostInfo
import com.crosspaste.db.sync.SyncRuntimeInfo
import com.crosspaste.db.sync.SyncRuntimeInfoDao
import com.crosspaste.db.sync.SyncState
import com.crosspaste.dto.pairing.v3.PairingCommitAckV3
import com.crosspaste.dto.secure.KeyExchangeResponse
import com.crosspaste.dto.sync.SyncInfo
import com.crosspaste.exception.PasteException
import com.crosspaste.exception.StandardErrorCode
import com.crosspaste.net.NetworkInterfaceInfo
import com.crosspaste.net.NetworkInterfaceService
import com.crosspaste.net.PasteBonjourService
import com.crosspaste.net.Server
import com.crosspaste.net.SyncInfoFactory
import com.crosspaste.net.TelnetHelper
import com.crosspaste.net.TelnetResult
import com.crosspaste.net.VersionRelation
import com.crosspaste.net.clientapi.ConnectionRefused
import com.crosspaste.net.clientapi.DecryptFail
import com.crosspaste.net.clientapi.EncryptFail
import com.crosspaste.net.clientapi.FailureResult
import com.crosspaste.net.clientapi.SuccessResult
import com.crosspaste.net.clientapi.SyncClientApi
import com.crosspaste.net.clientapi.UnknownError
import com.crosspaste.net.ws.WsClientConnector
import com.crosspaste.net.ws.WsSessionManager
import com.crosspaste.pairing.v3.PairingReceiptCache
import com.crosspaste.platform.Platform
import com.crosspaste.secure.SecureKeyPair
import com.crosspaste.secure.SecureStore
import com.crosspaste.sync.SyncTestFixtures.createConnectedSyncRuntimeInfo
import com.crosspaste.sync.SyncTestFixtures.createConnectingSyncRuntimeInfo
import com.crosspaste.sync.SyncTestFixtures.createSyncRuntimeInfo
import com.crosspaste.sync.SyncTestFixtures.createUnverifiedSyncRuntimeInfo
import com.crosspaste.utils.CryptographyUtils
import com.crosspaste.utils.DeviceUtils
import io.mockk.coEvery
import io.mockk.coVerify
import io.mockk.every
import io.mockk.mockk
import io.mockk.slot
import io.mockk.verify
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import kotlin.coroutines.cancellation.CancellationException
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

class SyncResolverTest {

    private class TestDeps {
        val pasteBonjourService: PasteBonjourService = mockk(relaxed = true)
        val networkInterfaceService: NetworkInterfaceService =
            mockk(relaxed = true) {
                // Default to "online": discoverAndConnect now gates on having a usable
                // local interface, so the resolver must see at least one by default.
                // Tests covering the offline path override this to emptyList().
                every { getCurrentUseNetworkInterfaces() } returns
                    listOf(NetworkInterfaceInfo("en0", 24, "192.168.1.2"))
            }
        val pendingExchangeLedger: PendingExchangeLedger = PendingExchangeLedger()
        val ratingPromptManager: RatingPromptManager = mockk(relaxed = true)
        val secureKeyPairSerializer: com.crosspaste.secure.SecureKeyPairSerializer = mockk(relaxed = true)
        val secureStore: SecureStore = mockk(relaxed = true)
        val syncClientApi: SyncClientApi = mockk(relaxed = true)
        val syncDeviceManager: SyncDeviceManager = mockk(relaxed = true)
        val syncInfoFactory: SyncInfoFactory = mockk(relaxed = true)
        val syncRuntimeInfoDao: SyncRuntimeInfoDao = mockk(relaxed = true)
        val telnetHelper: TelnetHelper = mockk(relaxed = true)
        val tokenCache: FakeTokenCache = FakeTokenCache()
        val appInfo: AppInfo =
            mockk(relaxed = true) {
                every { appInstanceId } returns "local-test-id"
            }
        val localPlatform: Platform =
            mockk(relaxed = true) {
                every { isDesktop() } returns true
            }
        val wsClientConnector: WsClientConnector = mockk(relaxed = true)
        val wsSessionManager: WsSessionManager = mockk(relaxed = true)

        fun stubDbRead(syncRuntimeInfo: SyncRuntimeInfo) {
            coEvery { syncRuntimeInfoDao.getSyncRuntimeInfo(syncRuntimeInfo.appInstanceId) } returns syncRuntimeInfo
        }

        fun createResolver(
            syncInfoFactoryOverride: SyncInfoFactory = syncInfoFactory,
            pairingReceiptCacheOverride: PairingReceiptCache? = null,
            wsFallbackScope: CoroutineScope? = null,
            wsFallbackGraceMs: Long = SyncResolver.WS_FALLBACK_GRACE_MS,
        ): SyncResolver =
            if (wsFallbackScope != null) {
                SyncResolver(
                    appInfo = appInfo,
                    localPlatform = localPlatform,
                    lazyPasteBonjourService = lazy { pasteBonjourService },
                    networkInterfaceService = networkInterfaceService,
                    pendingExchangeLedger = pendingExchangeLedger,
                    ratingPromptManager = ratingPromptManager,
                    secureKeyPairSerializer = secureKeyPairSerializer,
                    secureStore = secureStore,
                    syncClientApi = syncClientApi,
                    syncDeviceManager = syncDeviceManager,
                    syncInfoFactory = syncInfoFactoryOverride,
                    syncRuntimeInfoDao = syncRuntimeInfoDao,
                    telnetHelper = telnetHelper,
                    tokenCache = tokenCache,
                    wsClientConnector = wsClientConnector,
                    wsSessionManager = wsSessionManager,
                    pairingReceiptCache = pairingReceiptCacheOverride,
                    wsFallbackScope = wsFallbackScope,
                    wsFallbackGraceMs = wsFallbackGraceMs,
                )
            } else {
                SyncResolver(
                    appInfo = appInfo,
                    localPlatform = localPlatform,
                    lazyPasteBonjourService = lazy { pasteBonjourService },
                    networkInterfaceService = networkInterfaceService,
                    pendingExchangeLedger = pendingExchangeLedger,
                    ratingPromptManager = ratingPromptManager,
                    secureKeyPairSerializer = secureKeyPairSerializer,
                    secureStore = secureStore,
                    syncClientApi = syncClientApi,
                    syncDeviceManager = syncDeviceManager,
                    syncInfoFactory = syncInfoFactoryOverride,
                    syncRuntimeInfoDao = syncRuntimeInfoDao,
                    telnetHelper = telnetHelper,
                    tokenCache = tokenCache,
                    wsClientConnector = wsClientConnector,
                    wsSessionManager = wsSessionManager,
                    pairingReceiptCache = pairingReceiptCacheOverride,
                )
            }
    }

    private class FakeTokenCache : TokenCacheApi {
        private val tokens = mutableMapOf<String, QrBearerToken>()

        override fun setToken(
            appInstanceId: String,
            token: QrBearerToken,
        ) {
            tokens[appInstanceId] = token
        }

        override fun getToken(appInstanceId: String): QrBearerToken? = tokens.remove(appInstanceId)
    }

    // ========== A. resolveDisconnected ==========

    @Test
    fun resolve_disconnected_switchHostEqualAndHeartbeatOk_setsConnected() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo =
                createSyncRuntimeInfo(
                    hostInfoList = listOf(HostInfo(24, "192.168.1.100")),
                )
            val hostInfo = HostInfo(24, "192.168.1.100")

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.telnetHelper.switchHost(any(), any(), any(), any()) } returns
                Pair(hostInfo, TelnetResult(VersionRelation.EQUAL_TO, null))
            coEvery { deps.secureStore.existCryptPublicKey(any()) } returns true
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns
                SuccessResult(VersionRelation.EQUAL_TO)

            val capturedInfos = mutableListOf<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfos)) } returns "test-app-1"

            val callback = createTestCallback()
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, callback))

            assertEquals(SyncState.CONNECTING, capturedInfos[0].connectState)
            assertEquals("192.168.1.100", capturedInfos[0].connectHostAddress)
            assertEquals(SyncState.CONNECTED, capturedInfos[1].connectState)
        }

    @Test
    fun resolveDisconnected_existingV2TrustSurvivesPeerCapabilityUpgrade() =
        runTest {
            // Pairing capability selects how NEW trust is established. A peer that was
            // paired under v2 already has a long-term crypt key, so an app upgrade must
            // authenticate that key directly instead of forcing a v3 pairing ceremony.
            // SyncRuntimeInfo intentionally has no pairing capability field: this pins
            // the resolver-layer invariant that persisted trust is capability-agnostic.
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo =
                createSyncRuntimeInfo(
                    hostInfoList = listOf(HostInfo(24, "192.168.1.100")),
                )
            val hostInfo = HostInfo(24, "192.168.1.100")

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.telnetHelper.switchHost(any(), any(), any(), any()) } returns
                Pair(hostInfo, TelnetResult(VersionRelation.EQUAL_TO, syncRuntimeInfo.appInstanceId))
            coEvery { deps.secureStore.existCryptPublicKey(syncRuntimeInfo.appInstanceId) } returns true
            coEvery { deps.syncClientApi.heartbeat(any(), syncRuntimeInfo.appInstanceId, any()) } returns
                SuccessResult(VersionRelation.EQUAL_TO)

            val capturedInfos = mutableListOf<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfos)) } returns
                syncRuntimeInfo.appInstanceId

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertEquals(SyncState.CONNECTED, capturedInfos.last().connectState)
            coVerify(exactly = 1) {
                deps.syncClientApi.heartbeat(any(), syncRuntimeInfo.appInstanceId, any())
            }
            coVerify(exactly = 0) {
                deps.secureStore.deleteCryptPublicKey(syncRuntimeInfo.appInstanceId)
            }
        }

    @Test
    fun resolveDisconnected_fastProbeIdentityMismatch_fallsThroughToCorrectHost() =
        runTest {
            // #4499 Phase A: a ghost squats on our last address (.108) advertising a
            // different identity. The fast probe must reject it and fall through to the
            // full-list probe, which finds the real peer that moved to .109.
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo =
                createSyncRuntimeInfo(
                    connectState = SyncState.DISCONNECTED,
                    connectHostAddress = "192.168.1.108",
                    hostInfoList =
                        listOf(
                            HostInfo(24, "192.168.1.108"),
                            HostInfo(24, "192.168.1.109"),
                        ),
                )

            deps.stubDbRead(syncRuntimeInfo)
            // Fast probe of .108 is reachable but returns a foreign identity.
            coEvery { deps.telnetHelper.telnet(any(), any(), any()) } returns
                TelnetResult(VersionRelation.EQUAL_TO, "ghost-app-id")
            // Full-list probe surfaces the real peer (identity-matched) at .109.
            coEvery { deps.telnetHelper.switchHost(any(), any(), any(), any()) } returns
                Pair(
                    HostInfo(24, "192.168.1.109"),
                    TelnetResult(VersionRelation.EQUAL_TO, syncRuntimeInfo.appInstanceId),
                )
            coEvery { deps.secureStore.existCryptPublicKey(any()) } returns true
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns
                SuccessResult(VersionRelation.EQUAL_TO)

            val capturedInfos = mutableListOf<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfos)) } returns "test-app-1"

            val callback = createTestCallback()
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, callback))

            // Never connected to the ghost .108; converged on the real .109.
            assertEquals(SyncState.CONNECTING, capturedInfos[0].connectState)
            assertEquals("192.168.1.109", capturedInfos[0].connectHostAddress)
            assertEquals(SyncState.CONNECTED, capturedInfos[1].connectState)
            assertEquals("192.168.1.109", capturedInfos[1].connectHostAddress)
            coVerify { deps.telnetHelper.switchHost(any(), any(), any(), any()) }
        }

    @Test
    fun resolveDisconnected_switchHostReturnsLowerThan_setsIncompatible() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createSyncRuntimeInfo()
            val hostInfo = HostInfo(24, "192.168.1.100")

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.telnetHelper.switchHost(any(), any(), any(), any()) } returns
                Pair(hostInfo, TelnetResult(VersionRelation.LOWER_THAN, null))

            val capturedInfo = slot<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfo)) } returns "test-app-1"

            val callback = createTestCallback()
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, callback))

            assertEquals(SyncState.INCOMPATIBLE, capturedInfo.captured.connectState)
        }

    @Test
    fun resolveDisconnected_switchHostReturnsHigherThan_setsIncompatible() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createSyncRuntimeInfo()
            val hostInfo = HostInfo(24, "192.168.1.100")

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.telnetHelper.switchHost(any(), any(), any(), any()) } returns
                Pair(hostInfo, TelnetResult(VersionRelation.HIGHER_THAN, null))

            val capturedInfo = slot<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfo)) } returns "test-app-1"

            val callback = createTestCallback()
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, callback))

            assertEquals(SyncState.INCOMPATIBLE, capturedInfo.captured.connectState)
        }

    @Test
    fun resolveDisconnected_switchHostReturnsNull_alreadyDisconnected_doesNotRewriteDb() =
        runTest {
            // Convergence guard: a device that is already DISCONNECTED and still has no
            // reachable host must NOT be re-persisted. Re-writing DISCONNECTED on every
            // poll bumps modifyTime, re-emits the DB flow, and churns the handler.
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createSyncRuntimeInfo(connectState = SyncState.DISCONNECTED)

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.telnetHelper.switchHost(any(), any(), any(), any()) } returns null

            val callback = createTestCallback()
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, callback))

            coVerify(exactly = 0) { deps.syncRuntimeInfoDao.updateConnectInfo(any()) }
        }

    @Test
    fun resolveDisconnected_switchHostReturnsNull_fromNonDisconnected_persistsDisconnected() =
        runTest {
            // When the device was NOT already DISCONNECTED, losing the host must still
            // persist the DISCONNECTED transition exactly once.
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createSyncRuntimeInfo(connectState = SyncState.INCOMPATIBLE)

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.telnetHelper.switchHost(any(), any(), any(), any()) } returns null

            val capturedInfo = slot<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfo)) } returns "test-app-1"

            val callback = createTestCallback()
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, callback))

            assertEquals(SyncState.DISCONNECTED, capturedInfo.captured.connectState)
        }

    @Test
    fun resolveDisconnected_emptyHostInfoList_switchHostCalledWithEmptyList() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createSyncRuntimeInfo(hostInfoList = emptyList())

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.telnetHelper.switchHost(any(), any(), any(), any()) } returns null

            val callback = createTestCallback()
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, callback))

            coVerify { deps.telnetHelper.switchHost(emptyList(), any(), any(), any()) }
            // Already DISCONNECTED with no host → no redundant DB write.
            coVerify(exactly = 0) { deps.syncRuntimeInfoDao.updateConnectInfo(any()) }
        }

    @Test
    fun discoverAndConnect_noLocalInterface_skipsProbingAndStaysDisconnected() =
        runTest {
            // #4509 phase 2: with no usable local interface, every telnet would fail and
            // spam "no reachable host". The gate must skip discovery entirely — no telnet,
            // no switchHost — and not re-persist an already-DISCONNECTED device.
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo =
                createSyncRuntimeInfo(
                    connectState = SyncState.DISCONNECTED,
                    hostInfoList = listOf(HostInfo(24, "192.168.1.100")),
                )

            deps.stubDbRead(syncRuntimeInfo)
            every { deps.networkInterfaceService.getCurrentUseNetworkInterfaces() } returns emptyList()
            every { deps.networkInterfaceService.getAllNetworkInterfaceInfo() } returns emptyList()

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            coVerify(exactly = 0) { deps.telnetHelper.telnet(any(), any(), any()) }
            coVerify(exactly = 0) { deps.telnetHelper.switchHost(any(), any(), any(), any()) }
            coVerify(exactly = 0) { deps.syncRuntimeInfoDao.updateConnectInfo(any()) }
        }

    @Test
    fun discoverAndConnect_noLocalInterface_fromNonDisconnected_persistsDisconnectedOnce() =
        runTest {
            // A device that was CONNECTED loses all local interfaces: the gate must still
            // record the DISCONNECTED transition exactly once (so the UI reflects reality)
            // without probing any host.
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo =
                createConnectedSyncRuntimeInfo(hostAddress = "192.168.1.108")

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.wsSessionManager.isConnected(any()) } returns false
            // Heartbeat on the current address fails → falls through to discoverAndConnect.
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns ConnectionRefused
            every { deps.networkInterfaceService.getCurrentUseNetworkInterfaces() } returns emptyList()
            every { deps.networkInterfaceService.getAllNetworkInterfaceInfo() } returns emptyList()

            val capturedInfo = slot<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfo)) } returns "test-app-1"

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertEquals(SyncState.DISCONNECTED, capturedInfo.captured.connectState)
            coVerify(exactly = 0) { deps.telnetHelper.switchHost(any(), any(), any(), any()) }
        }

    @Test
    fun discoverAndConnect_discoveryOffButOnline_stillProbesAndConnects() =
        runTest {
            // Discovery switched off empties the bound selection, but the machine is online.
            // The gate must NOT mistake discovery-off for offline: a paired peer must still be
            // probed and reconnected, otherwise one-sided pairing syncs only initiator→responder
            // (the responder never dials the initiator back).
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo =
                createSyncRuntimeInfo(
                    connectState = SyncState.DISCONNECTED,
                    hostInfoList = listOf(HostInfo(24, "192.168.1.100")),
                )
            val hostInfo = HostInfo(24, "192.168.1.100")

            deps.stubDbRead(syncRuntimeInfo)
            every { deps.networkInterfaceService.getCurrentUseNetworkInterfaces() } returns emptyList()
            every { deps.networkInterfaceService.getAllNetworkInterfaceInfo() } returns
                listOf(NetworkInterfaceInfo("en0", 24, "192.168.1.2"))
            coEvery { deps.telnetHelper.switchHost(any(), any(), any(), any()) } returns
                Pair(hostInfo, TelnetResult(VersionRelation.EQUAL_TO, null))
            coEvery { deps.secureStore.existCryptPublicKey(any()) } returns true
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns
                SuccessResult(VersionRelation.EQUAL_TO)

            val capturedInfos = mutableListOf<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfos)) } returns "test-app-1"

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            coVerify(atLeast = 1) { deps.telnetHelper.switchHost(any(), any(), any(), any()) }
            assertTrue(capturedInfos.any { it.connectState == SyncState.CONNECTED })
        }

    @Test
    fun resolve_disconnected_outboundUnreachableWithInboundWebSocket_fallsBackToConnected() =
        runTest {
            // Asymmetric firewall: outbound discovery fails, but the peer opened an
            // authenticated WebSocket to us. Fall back to marking the device CONNECTED
            // via that live reverse channel instead of leaving it DISCONNECTED.
            val deps = TestDeps()
            val resolver = deps.createResolver(wsFallbackScope = backgroundScope)
            val syncRuntimeInfo =
                createSyncRuntimeInfo(
                    connectState = SyncState.DISCONNECTED,
                    hostInfoList = listOf(HostInfo(24, "192.168.1.100")),
                )

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.telnetHelper.telnet(any(), any(), any()) } returns null
            coEvery { deps.telnetHelper.switchHost(any(), any(), any(), any()) } returns null
            coEvery { deps.wsSessionManager.isAuthenticatedSessionAlive(any()) } returns true

            val capturedInfos = mutableListOf<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfos)) } returns "test-app-1"

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertTrue(capturedInfos.any { it.connectState == SyncState.CONNECTED })
        }

    @Test
    fun resolve_disconnected_unauthenticatedLoopbackWebSocket_staysDisconnected() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver(wsFallbackScope = backgroundScope)
            val syncRuntimeInfo =
                createSyncRuntimeInfo(
                    connectState = SyncState.DISCONNECTED,
                    hostInfoList = listOf(HostInfo(24, "192.168.1.100")),
                )

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.telnetHelper.telnet(any(), any(), any()) } returns null
            coEvery { deps.telnetHelper.switchHost(any(), any(), any(), any()) } returns null
            every { deps.wsSessionManager.isConnected(any()) } returns true
            coEvery { deps.wsSessionManager.isAuthenticatedSessionAlive(any()) } returns false

            val capturedInfos = mutableListOf<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfos)) } returns "test-app-1"

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertTrue(capturedInfos.none { it.connectState == SyncState.CONNECTED })
        }

    @Test
    fun resolve_disconnected_symmetricPeerWithInboundWebSocket_stillDiscoversConnectHostAddress() =
        runTest {
            // Cross-subnet / VPN peer (connectHostAddress is null, observed IP in hostInfoList):
            // even if the peer's inbound WebSocket arrived first, outbound discovery must still
            // run so connectHostAddress is populated for HTTP file pulls and catch-up sync.
            val deps = TestDeps()
            val resolver = deps.createResolver(wsFallbackScope = backgroundScope)
            val syncRuntimeInfo =
                createSyncRuntimeInfo(
                    connectState = SyncState.DISCONNECTED,
                    connectHostAddress = null,
                    hostInfoList = listOf(HostInfo(32, "100.64.0.12")),
                )

            deps.stubDbRead(syncRuntimeInfo)
            every { deps.wsSessionManager.isConnected(any()) } returns true
            every { deps.wsSessionManager.supportsHeartbeatAck(any()) } returns false
            coEvery { deps.telnetHelper.telnet("100.64.0.12", any(), any()) } returns
                TelnetResult(VersionRelation.EQUAL_TO, syncRuntimeInfo.appInstanceId)
            coEvery { deps.secureStore.existCryptPublicKey(syncRuntimeInfo.appInstanceId) } returns true
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns
                SuccessResult(VersionRelation.EQUAL_TO)

            val capturedInfos = mutableListOf<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfos)) } returns "test-app-1"

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            val connectedWrite = capturedInfos.lastOrNull { it.connectState == SyncState.CONNECTED }
            assertNotNull(connectedWrite)
            assertEquals("100.64.0.12", connectedWrite.connectHostAddress)
        }

    // ========== A2. Phase E: recency-first probing + active switch ==========

    @Test
    fun discoverReachableHost_fastProbesFreshestAddressFirst() =
        runTest {
            // Two known addresses; .109 was advertised more recently than .108.
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo =
                createSyncRuntimeInfo(
                    connectState = SyncState.DISCONNECTED,
                    hostInfoList =
                        listOf(
                            HostInfo(24, "192.168.1.108", lastSeen = 1L),
                            HostInfo(24, "192.168.1.109", lastSeen = 100L),
                        ),
                )

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.telnetHelper.telnet(any(), any(), any()) } returns
                TelnetResult(VersionRelation.EQUAL_TO, syncRuntimeInfo.appInstanceId)
            coEvery { deps.secureStore.existCryptPublicKey(any()) } returns true
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns
                SuccessResult(VersionRelation.EQUAL_TO)

            val capturedInfos = mutableListOf<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfos)) } returns "test-app-1"

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            // Fresh .109 is the fast-probe target and the address we connect on.
            coVerify { deps.telnetHelper.telnet("192.168.1.109", any(), any()) }
            assertEquals(SyncState.CONNECTING, capturedInfos[0].connectState)
            assertEquals("192.168.1.109", capturedInfos[0].connectHostAddress)
        }

    @Test
    fun verifyConnection_currentAddressDead_activeSwitchesWithoutDisconnect() =
        runTest {
            // CONNECTED on .108; heartbeat there fails, but the peer is reachable at the
            // freshly-advertised .109. Must switch CONNECTED -> CONNECTING -> CONNECTED
            // with NO intervening DISCONNECTED write (#4499 weakness ①).
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo =
                createSyncRuntimeInfo(
                    connectState = SyncState.CONNECTED,
                    connectHostAddress = "192.168.1.108",
                    connectNetworkPrefixLength = 24,
                    hostInfoList =
                        listOf(
                            HostInfo(24, "192.168.1.108", lastSeen = 1L),
                            HostInfo(24, "192.168.1.109", lastSeen = 100L),
                        ),
                )

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.wsSessionManager.isConnected(any()) } returns false
            coEvery { deps.secureStore.existCryptPublicKey(any()) } returns true
            coEvery { deps.telnetHelper.telnet(any(), any(), any()) } returns
                TelnetResult(VersionRelation.EQUAL_TO, syncRuntimeInfo.appInstanceId)
            // First heartbeat (verify .108) fails; second (authenticate .109) succeeds.
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returnsMany
                listOf(ConnectionRefused, SuccessResult(VersionRelation.EQUAL_TO))

            val capturedInfos = mutableListOf<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfos)) } returns "test-app-1"

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertTrue(capturedInfos.none { it.connectState == SyncState.DISCONNECTED })
            assertEquals(SyncState.CONNECTING, capturedInfos[0].connectState)
            assertEquals("192.168.1.109", capturedInfos[0].connectHostAddress)
            assertEquals(SyncState.CONNECTED, capturedInfos.last().connectState)
            assertEquals("192.168.1.109", capturedInfos.last().connectHostAddress)
        }

    @Test
    fun verifyConnection_connectAddressNotInHostInfoList_butAlive_staysConnected() =
        runTest {
            // Intentional Phase E boundary: connectHostAddress may have been LRU-evicted
            // from hostInfoList (the peer broadcast newer addresses) yet still be alive.
            // verifyConnection must heartbeat it DIRECTLY and keep the connection — it must
            // NOT require connectHostAddress to be a member of hostInfoList. This guards
            // against a future refactor that only ever probes hostInfoList.
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo =
                createSyncRuntimeInfo(
                    connectState = SyncState.CONNECTED,
                    connectHostAddress = "192.168.1.5",
                    connectNetworkPrefixLength = 24,
                    // .5 is deliberately absent from the host list.
                    hostInfoList =
                        (1..HostInfo.MAX_RECENT_HOST_INFO).map { i ->
                            HostInfo(24, "192.168.9.$i", lastSeen = i.toLong())
                        },
                )

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.wsSessionManager.isConnected(any()) } returns false
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns
                SuccessResult(VersionRelation.EQUAL_TO)

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            // Heartbeat on the (off-list) connect address succeeded → still CONNECTED,
            // no state write at all.
            coVerify(exactly = 0) { deps.syncRuntimeInfoDao.updateConnectInfo(any()) }
        }

    @Test
    fun verifyConnection_currentAddressDeadAndNoReachableHost_setsDisconnected() =
        runTest {
            // CONNECTED, heartbeat fails, and re-discovery finds nothing reachable ->
            // the active-switch path falls through to DISCONNECTED.
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createConnectedSyncRuntimeInfo(hostAddress = "192.168.1.108")

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.wsSessionManager.isConnected(any()) } returns false
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns ConnectionRefused
            coEvery { deps.telnetHelper.telnet(any(), any(), any()) } returns null
            coEvery { deps.telnetHelper.switchHost(any(), any(), any(), any()) } returns null

            val capturedInfo = slot<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfo)) } returns "test-app-1"

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertEquals(SyncState.DISCONNECTED, capturedInfo.captured.connectState)
        }

    @Test
    fun verifyConnection_wsAbsentAndHeartbeatConnected_attemptsWebSocketUpgrade() =
        runTest {
            // Reproduces iOS resume after pause() closed all WS sessions while DB stayed
            // CONNECTED: ForceResolve/Resolve enters verifyConnection(), HTTP heartbeat
            // succeeds, and the mobile initiator must re-establish WebSocket instead of
            // staying permanently degraded to HTTP polling.
            val deps = TestDeps()
            every { deps.localPlatform.isDesktop() } returns false
            val resolver = deps.createResolver()
            val syncRuntimeInfo =
                createConnectedSyncRuntimeInfo(
                    appInstanceId = "desktop-peer",
                    hostAddress = "192.168.1.108",
                ).copy(
                    platform =
                        Platform(
                            name = Platform.MACOS,
                            arch = "arm64",
                            bitMode = 64,
                            version = "15.0",
                        ),
                )

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.wsSessionManager.isConnected(syncRuntimeInfo.appInstanceId) } returns false
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns
                SuccessResult(VersionRelation.EQUAL_TO)

            resolver.emitEvent(SyncEvent.ForceResolve(syncRuntimeInfo, createTestCallback()))

            coVerify(exactly = 1) {
                deps.wsClientConnector.connectAsync(
                    "192.168.1.108",
                    syncRuntimeInfo.port,
                    syncRuntimeInfo.appInstanceId,
                )
            }
            coVerify(exactly = 0) { deps.syncRuntimeInfoDao.updateConnectInfo(any()) }
        }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun verifyConnection_wsAbsent_nonInitiatorDoesNotAttemptWebSocketUpgrade() =
        runTest {
            val deps = TestDeps()
            every { deps.localPlatform.isDesktop() } returns true
            val resolver = deps.createResolver(wsFallbackScope = backgroundScope)
            val syncRuntimeInfo =
                createConnectedSyncRuntimeInfo(
                    appInstanceId = "mobile-peer",
                    hostAddress = "192.168.1.109",
                ).copy(
                    platform =
                        Platform(
                            name = Platform.IPHONE,
                            arch = "arm64",
                            bitMode = 64,
                            version = "18.0",
                        ),
                )

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.wsSessionManager.isConnected(syncRuntimeInfo.appInstanceId) } returns false
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns
                SuccessResult(VersionRelation.EQUAL_TO)

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))
            runCurrent()

            coVerify(exactly = 0) { deps.wsClientConnector.connectAsync(any(), any(), any()) }
        }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun verifyConnection_wsAbsent_nonInitiatorDialsLatestEndpointAfterGracePeriod() =
        runTest {
            val deps = TestDeps()
            every { deps.localPlatform.isDesktop() } returns true
            val resolver = deps.createResolver(wsFallbackScope = backgroundScope, wsFallbackGraceMs = 5_000L)
            val oldInfo =
                createConnectedSyncRuntimeInfo(
                    appInstanceId = "mobile-peer",
                    hostAddress = "192.168.1.109",
                ).copy(
                    port = 8080,
                    platform = Platform(Platform.IPHONE, "arm64", 64, "18.0"),
                )
            val newInfo = oldInfo.copy(connectHostAddress = "192.168.1.200", port = 9090)

            every { deps.wsSessionManager.isConnected("mobile-peer") } returns false
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns
                SuccessResult(VersionRelation.EQUAL_TO)

            deps.stubDbRead(oldInfo)
            resolver.emitEvent(SyncEvent.Resolve(oldInfo, createTestCallback()))
            advanceTimeBy(2_000L)
            runCurrent()
            coVerify(exactly = 0) { deps.wsClientConnector.connectAsync(any(), any(), any()) }

            // Endpoint changes within the grace period: must replace the pending timer and dial the new endpoint.
            deps.stubDbRead(newInfo)
            resolver.emitEvent(SyncEvent.Resolve(newInfo, createTestCallback()))
            advanceTimeBy(4_000L)
            runCurrent()
            coVerify(exactly = 0) { deps.wsClientConnector.connectAsync("192.168.1.109", 8080, "mobile-peer") }

            advanceTimeBy(1_000L)
            runCurrent()
            coVerify(exactly = 1) { deps.wsClientConnector.connectAsync("192.168.1.200", 9090, "mobile-peer") }
            coVerify(exactly = 0) { deps.wsClientConnector.connectAsync("192.168.1.109", 8080, "mobile-peer") }
        }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun verifyConnection_wsAbsent_nonInitiatorCancelsFallbackOnRemoveDevice() =
        runTest {
            val deps = TestDeps()
            every { deps.localPlatform.isDesktop() } returns true
            val resolver = deps.createResolver(wsFallbackScope = backgroundScope, wsFallbackGraceMs = 5_000L)
            val syncRuntimeInfo =
                createConnectedSyncRuntimeInfo(
                    appInstanceId = "mobile-peer",
                    hostAddress = "192.168.1.109",
                ).copy(
                    platform = Platform(Platform.IPHONE, "arm64", 64, "18.0"),
                )

            deps.stubDbRead(syncRuntimeInfo)
            every { deps.wsSessionManager.isConnected("mobile-peer") } returns false
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns
                SuccessResult(VersionRelation.EQUAL_TO)

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))
            advanceTimeBy(1_000L)
            runCurrent()

            resolver.emitEvent(SyncEvent.RemoveDevice(syncRuntimeInfo))
            advanceTimeBy(5_000L)
            runCurrent()

            coVerify(exactly = 0) { deps.wsClientConnector.connectAsync(any(), any(), any()) }
        }

    @Test
    fun verifyConnection_wsConnectedWithHeartbeatAckAndProbeFails_fallsBackToHttpAndReupgrades() =
        runTest {
            val deps = TestDeps()
            every { deps.localPlatform.isDesktop() } returns false
            val resolver = deps.createResolver()
            val syncRuntimeInfo =
                createConnectedSyncRuntimeInfo(
                    appInstanceId = "desktop-peer",
                    hostAddress = "192.168.1.108",
                ).copy(
                    platform =
                        Platform(
                            name = Platform.MACOS,
                            arch = "arm64",
                            bitMode = 64,
                            version = "15.0",
                        ),
                )

            deps.stubDbRead(syncRuntimeInfo)
            every { deps.wsSessionManager.isConnected(syncRuntimeInfo.appInstanceId) } returnsMany listOf(true, false)
            every { deps.wsSessionManager.supportsHeartbeatAck(syncRuntimeInfo.appInstanceId) } returns true
            coEvery { deps.wsSessionManager.probe(syncRuntimeInfo.appInstanceId) } returns false
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns
                SuccessResult(VersionRelation.EQUAL_TO)

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            coVerify(exactly = 1) { deps.wsSessionManager.probe(syncRuntimeInfo.appInstanceId) }
            coVerify(exactly = 1) { deps.syncClientApi.heartbeat(any(), syncRuntimeInfo.appInstanceId, any()) }
            coVerify(exactly = 1) {
                deps.wsClientConnector.connectAsync(
                    "192.168.1.108",
                    syncRuntimeInfo.port,
                    syncRuntimeInfo.appInstanceId,
                )
            }
        }

    @Test
    fun verifyConnection_wsConnectedWithHeartbeatAckAndProbeSucceeds_skipsHttpHeartbeat() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo =
                createConnectedSyncRuntimeInfo(
                    appInstanceId = "desktop-peer",
                    hostAddress = "192.168.1.108",
                )

            deps.stubDbRead(syncRuntimeInfo)
            every { deps.wsSessionManager.isConnected(syncRuntimeInfo.appInstanceId) } returns true
            every { deps.wsSessionManager.supportsHeartbeatAck(syncRuntimeInfo.appInstanceId) } returns true
            coEvery { deps.wsSessionManager.probe(syncRuntimeInfo.appInstanceId) } returns true

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            coVerify(exactly = 1) { deps.wsSessionManager.probe(syncRuntimeInfo.appInstanceId) }
            coVerify(exactly = 0) { deps.syncClientApi.heartbeat(any(), any(), any()) }
        }

    // ========== A2. steady-state heartbeat address advertise (#4509) ==========

    @Test
    fun verifyConnection_advertisesSubnetMatchedAddressOncePerChange() =
        runTest {
            // Steady state: the liveness heartbeat piggybacks our subnet-matched return
            // address so the peer learns it without waiting for mDNS — but only the first
            // time. A second heartbeat with the same local address must send GET (null
            // syncInfo) so the peer's trustSyncInfo isn't re-run every cycle.
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createConnectedSyncRuntimeInfo(hostAddress = "192.168.1.108")

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.wsSessionManager.isConnected(any()) } returns false
            every { deps.syncInfoFactory.createSyncInfoIfReady(any()) } returns mockk<SyncInfo>(relaxed = true)

            val advertised = mutableListOf<SyncInfo?>()
            coEvery {
                deps.syncClientApi.heartbeat(captureNullable(advertised), any(), any())
            } returns SuccessResult(VersionRelation.EQUAL_TO)

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertEquals(2, advertised.size)
            assertNotNull(advertised[0], "first heartbeat should advertise our address")
            assertNull(advertised[1], "unchanged address must not re-advertise")
        }

    @Test
    fun verifyConnection_localAddressChanges_reAdvertises() =
        runTest {
            // When our own interface address changes between heartbeats, the recomputed
            // subnet-matched list differs from what we last delivered, so we advertise again.
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createConnectedSyncRuntimeInfo(hostAddress = "192.168.1.108")

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.wsSessionManager.isConnected(any()) } returns false
            every { deps.syncInfoFactory.createSyncInfoIfReady(any()) } returns mockk<SyncInfo>(relaxed = true)

            var localInterfaces = listOf(NetworkInterfaceInfo("en0", 24, "192.168.1.2"))
            every { deps.networkInterfaceService.getCurrentUseNetworkInterfaces() } answers { localInterfaces }

            val advertised = mutableListOf<SyncInfo?>()
            coEvery {
                deps.syncClientApi.heartbeat(captureNullable(advertised), any(), any())
            } returns SuccessResult(VersionRelation.EQUAL_TO)

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))
            // Our IP moves within the peer's subnet.
            localInterfaces = listOf(NetworkInterfaceInfo("en0", 24, "192.168.1.3"))
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertEquals(2, advertised.size)
            assertNotNull(advertised[0], "first heartbeat advertises")
            assertNotNull(advertised[1], "changed local address must re-advertise")
        }

    @Test
    fun verifyConnection_crossSubnetPeer_advertisesOnceThenFallsBackToGet() =
        runTest {
            // No local interface shares the peer's subnet (e.g. Tailscale / VPN): the first
            // heartbeat still sends one authenticated POST /sync/heartbeat/syncInfo (with an
            // empty hostInfoList) so the peer can observe our real TCP source address, then
            // steady-state heartbeats drop back to plain GET.
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createConnectedSyncRuntimeInfo(hostAddress = "10.0.0.9")

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.wsSessionManager.isConnected(any()) } returns false
            every { deps.syncInfoFactory.createSyncInfoIfReady(emptyList()) } returns mockk<SyncInfo>(relaxed = true)
            every { deps.networkInterfaceService.getCurrentUseNetworkInterfaces() } returns
                listOf(NetworkInterfaceInfo("en0", 24, "192.168.1.2"))

            val advertised = mutableListOf<SyncInfo?>()
            coEvery {
                deps.syncClientApi.heartbeat(captureNullable(advertised), any(), any())
            } returns SuccessResult(VersionRelation.EQUAL_TO)

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertEquals(2, advertised.size)
            assertNotNull(advertised[0], "first cross-subnet heartbeat should send authenticated SyncInfo once")
            assertNull(advertised[1], "subsequent steady-state cross-subnet heartbeat should fall back to GET")
            verify(exactly = 1) { deps.syncInfoFactory.createSyncInfoIfReady(emptyList()) }
        }

    @Test
    fun verifyConnection_crossSubnetPeer_serverPortNotReady_sendsGetWithoutBlockingAndAdvertisesOnceReady() =
        runTest {
            // If the local inbound server has not bound a port yet (e.g. mobile foreground
            // resume before server.start() finishes, or after a bind failure), outbound
            // heartbeats must not suspend on portFlow while holding deviceMutex. They fall
            // back to plain GET and defer the authenticated SyncInfo advertisement until
            // a listening port is available.
            val deps = TestDeps()
            val portFlow = MutableStateFlow(0)
            val realSyncInfoFactory = createRealSyncInfoFactory(deps, portFlow)
            val resolver = deps.createResolver(syncInfoFactoryOverride = realSyncInfoFactory)
            val syncRuntimeInfo = createConnectedSyncRuntimeInfo(hostAddress = "100.64.0.9")

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.wsSessionManager.isConnected(any()) } returns false
            every { deps.networkInterfaceService.getCurrentUseNetworkInterfaces() } returns
                listOf(NetworkInterfaceInfo("en0", 24, "192.168.1.2"))

            val advertised = mutableListOf<SyncInfo?>()
            coEvery {
                deps.syncClientApi.heartbeat(captureNullable(advertised), any(), any())
            } returns SuccessResult(VersionRelation.EQUAL_TO)

            // Pass 1: server port is 0 — must complete immediately with plain GET.
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))
            // Pass 2: server binds a port — next heartbeat advertises our SyncInfo once.
            portFlow.value = 13129
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))
            // Pass 3: steady state returns to plain GET.
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertEquals(3, advertised.size)
            assertNull(advertised[0], "unready port must fall back to GET without suspending")
            val advertisedInfo = assertNotNull(advertised[1], "heartbeat must advertise once port becomes ready")
            assertEquals(13129, advertisedInfo.endpointInfo.port)
            assertEquals(emptyList(), advertisedInfo.endpointInfo.hostInfoList)
            assertNull(advertised[2], "steady-state heartbeat after advertise should return to GET")
        }

    @Test
    fun verifyConnection_sameSubnetPeer_serverPortNotReady_sendsGetWithoutBlockingAndAdvertisesOnceReady() =
        runTest {
            val deps = TestDeps()
            val portFlow = MutableStateFlow(0)
            val realSyncInfoFactory = createRealSyncInfoFactory(deps, portFlow)
            val resolver = deps.createResolver(syncInfoFactoryOverride = realSyncInfoFactory)
            val syncRuntimeInfo = createConnectedSyncRuntimeInfo(hostAddress = "192.168.1.108")

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.wsSessionManager.isConnected(any()) } returns false
            every { deps.networkInterfaceService.getCurrentUseNetworkInterfaces() } returns
                listOf(NetworkInterfaceInfo("en0", 24, "192.168.1.2"))

            val advertised = mutableListOf<SyncInfo?>()
            coEvery {
                deps.syncClientApi.heartbeat(captureNullable(advertised), any(), any())
            } returns SuccessResult(VersionRelation.EQUAL_TO)

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))
            portFlow.value = 13129
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertEquals(3, advertised.size)
            assertNull(advertised[0], "unready port must fall back to GET without suspending")
            val advertisedInfo = assertNotNull(advertised[1], "heartbeat must advertise once port becomes ready")
            assertEquals(13129, advertisedInfo.endpointInfo.port)
            assertEquals(listOf(HostInfo(24, "192.168.1.2")), advertisedInfo.endpointInfo.hostInfoList)
            assertNull(advertised[2], "steady-state heartbeat after advertise should return to GET")
        }

    @Test
    fun verifyConnection_wsUpgradesBeforePortReady_flushesDeferredAdvertiseOncePortReady() =
        runTest {
            // Reproduces mobile foreground resume: GET heartbeat succeeds while local server
            // port is still 0, triggering outbound WS upgrade to desktop. Once WS is healthy,
            // subsequent Resolve passes must avoid redundant GETs while port stays 0, flush
            // one authenticated POST once port becomes ready, and then stay quiet on WS.
            val deps = TestDeps()
            every { deps.localPlatform.isDesktop() } returns false
            val portFlow = MutableStateFlow(0)
            val resolver = deps.createResolver(syncInfoFactoryOverride = createRealSyncInfoFactory(deps, portFlow))
            val syncRuntimeInfo =
                createConnectedSyncRuntimeInfo(
                    appInstanceId = "desktop-peer",
                    hostAddress = "100.64.0.9",
                ).copy(
                    platform =
                        Platform(
                            name = Platform.MACOS,
                            arch = "arm64",
                            bitMode = 64,
                            version = "15.0",
                        ),
                )

            deps.stubDbRead(syncRuntimeInfo)
            every { deps.networkInterfaceService.getCurrentUseNetworkInterfaces() } returns
                listOf(NetworkInterfaceInfo("en0", 24, "192.168.1.2"))

            var wsConnected = false
            every { deps.wsSessionManager.isConnected(syncRuntimeInfo.appInstanceId) } answers { wsConnected }
            every { deps.wsSessionManager.supportsHeartbeatAck(syncRuntimeInfo.appInstanceId) } returns true
            coEvery { deps.wsSessionManager.probe(syncRuntimeInfo.appInstanceId) } returns true

            val advertised = mutableListOf<SyncInfo?>()
            coEvery {
                deps.syncClientApi.heartbeat(captureNullable(advertised), any(), any())
            } returns SuccessResult(VersionRelation.EQUAL_TO)

            // Pass 1: port == 0, WS disconnected -> fallback GET + WS upgrade attempt.
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))
            coVerify(exactly = 1) {
                deps.wsClientConnector.connectAsync("100.64.0.9", syncRuntimeInfo.port, syncRuntimeInfo.appInstanceId)
            }

            // WS is now healthy while local port is still 0 -> must not send redundant GET.
            wsConnected = true
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))
            assertEquals(1, advertised.size, "healthy WS must not send extra GET while port is still 0")

            // Local server finishes binding -> next Resolve flushes one authenticated POST.
            portFlow.value = 13129
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))
            // Steady state after flush -> stays quiet on healthy WS.
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertEquals(2, advertised.size)
            assertNull(advertised[0], "initial pass with port == 0 must send plain GET")
            val flushed = assertNotNull(advertised[1], "deferred advertisement must flush once port is ready")
            assertEquals(13129, flushed.endpointInfo.port)
            assertEquals(emptyList(), flushed.endpointInfo.hostInfoList)
        }

    @Test
    fun authenticate_wsUpgradesBeforePortReady_retriesDeferredAdvertiseOnTransientFailure() =
        runTest {
            // Reproduces reconnect from DISCONNECTED via authenticate(): fallback GET succeeds
            // and upgrades WS while port == 0. After port binds, a transient POST failure must
            // keep the peer CONNECTED over healthy WS and retry on the next Resolve until success.
            val deps = TestDeps()
            every { deps.localPlatform.isDesktop() } returns false
            val portFlow = MutableStateFlow(0)
            val resolver = deps.createResolver(syncInfoFactoryOverride = createRealSyncInfoFactory(deps, portFlow))
            val disconnected =
                createSyncRuntimeInfo(
                    appInstanceId = "desktop-peer",
                    connectState = SyncState.DISCONNECTED,
                    hostInfoList = listOf(HostInfo(32, "100.64.0.9")),
                ).copy(
                    platform =
                        Platform(
                            name = Platform.MACOS,
                            arch = "arm64",
                            bitMode = 64,
                            version = "15.0",
                        ),
                )
            val connected =
                disconnected.copy(
                    connectState = SyncState.CONNECTED,
                    connectHostAddress = "100.64.0.9",
                    connectNetworkPrefixLength = 32,
                )

            deps.stubDbRead(disconnected)
            coEvery { deps.telnetHelper.switchHost(any(), any(), any(), any()) } returns
                Pair(HostInfo(32, "100.64.0.9"), TelnetResult(VersionRelation.EQUAL_TO, disconnected.appInstanceId))
            coEvery { deps.secureStore.existCryptPublicKey(disconnected.appInstanceId) } returns true
            every { deps.networkInterfaceService.getCurrentUseNetworkInterfaces() } returns
                listOf(NetworkInterfaceInfo("en0", 24, "192.168.1.2"))

            var wsConnected = false
            every { deps.wsSessionManager.isConnected(disconnected.appInstanceId) } answers { wsConnected }
            every { deps.wsSessionManager.supportsHeartbeatAck(disconnected.appInstanceId) } returns true
            coEvery { deps.wsSessionManager.probe(disconnected.appInstanceId) } returns true

            val advertised = mutableListOf<SyncInfo?>()
            coEvery {
                deps.syncClientApi.heartbeat(captureNullable(advertised), any(), any())
            } returnsMany
                listOf(
                    SuccessResult(VersionRelation.EQUAL_TO),
                    ConnectionRefused,
                    SuccessResult(VersionRelation.EQUAL_TO),
                )

            // Pass 1: DISCONNECTED -> authenticate() with port == 0 sends GET and upgrades WS.
            resolver.emitEvent(SyncEvent.Resolve(disconnected, createTestCallback()))
            wsConnected = true
            deps.stubDbRead(connected)
            portFlow.value = 13129

            // Pass 2: flush POST transiently fails -> healthy WS stays intact, pending flag kept.
            resolver.emitEvent(SyncEvent.Resolve(connected, createTestCallback()))
            // Pass 3: ForceResolve retries POST and succeeds.
            resolver.emitEvent(SyncEvent.ForceResolve(connected, createTestCallback()))
            // Pass 4: steady state stays quiet.
            resolver.emitEvent(SyncEvent.Resolve(connected, createTestCallback()))

            assertEquals(3, advertised.size)
            assertNull(advertised[0], "initial authenticate() pass with port == 0 must send GET")
            assertEquals(13129, assertNotNull(advertised[1]).endpointInfo.port)
            assertEquals(13129, assertNotNull(advertised[2]).endpointInfo.port)
        }

    @Test
    fun verifyConnection_noLocalInterface_advertisesNothing() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createConnectedSyncRuntimeInfo(hostAddress = "10.0.0.9")

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.wsSessionManager.isConnected(any()) } returns false
            every { deps.networkInterfaceService.getCurrentUseNetworkInterfaces() } returns emptyList()
            every { deps.networkInterfaceService.getAllNetworkInterfaceInfo() } returns emptyList()

            val advertised = mutableListOf<SyncInfo?>()
            coEvery {
                deps.syncClientApi.heartbeat(captureNullable(advertised), any(), any())
            } returns SuccessResult(VersionRelation.EQUAL_TO)

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertEquals(1, advertised.size)
            assertNull(advertised[0], "truly offline machine must not advertise SyncInfo")
            verify(exactly = 0) { deps.syncInfoFactory.createSyncInfoIfReady(any()) }
        }

    @Test
    fun verifyConnection_discoveryOffButOnline_advertisesOnceThenFallsBackToGet() =
        runTest {
            // Discovery switched off empties the bound selection, but the machine is online.
            // Authenticated heartbeats to an already-paired peer must still advertise our
            // return address once so the peer learns our address (or observes our source IP),
            // then drop back to plain GET in steady state.
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createConnectedSyncRuntimeInfo(hostAddress = "192.168.1.100")

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.wsSessionManager.isConnected(any()) } returns false
            every { deps.networkInterfaceService.getCurrentUseNetworkInterfaces() } returns emptyList()
            every { deps.networkInterfaceService.getAllNetworkInterfaceInfo() } returns
                listOf(NetworkInterfaceInfo("en0", 24, "192.168.1.2"))

            val expectedHost = listOf(HostInfo(24, "192.168.1.2"))
            val expectedSyncInfo = SyncTestFixtures.createSyncInfo(hostInfoList = expectedHost)
            every { deps.syncInfoFactory.createSyncInfoIfReady(expectedHost) } returns expectedSyncInfo

            val advertised = mutableListOf<SyncInfo?>()
            coEvery {
                deps.syncClientApi.heartbeat(captureNullable(advertised), any(), any())
            } returns SuccessResult(VersionRelation.EQUAL_TO)

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertEquals(2, advertised.size)
            assertEquals(expectedSyncInfo, advertised[0])
            assertNull(advertised[1], "steady-state heartbeat must return to GET")
            verify(exactly = 1) { deps.syncInfoFactory.createSyncInfoIfReady(expectedHost) }
        }

    @Test
    fun verifyConnection_discoveryOffPortReadyAfterWsUpgrade_flushesPendingAdvertise() =
        runTest {
            // Same deferred-port scenario with discovery switched off: initial authenticate()
            // with port == 0 falls back to GET and records pendingHeartbeatAdvertise; once
            // the local port binds and WS is active, verifyConnection() must still flush one
            // authenticated POST using the live interface fallback.
            val deps = TestDeps()
            val portFlow = MutableStateFlow(0)
            val resolver = deps.createResolver(syncInfoFactoryOverride = createRealSyncInfoFactory(deps, portFlow))

            val connecting = createConnectingSyncRuntimeInfo(hostAddress = "192.168.1.100")
            deps.stubDbRead(connecting)
            coEvery { deps.secureStore.existCryptPublicKey(any()) } returns true
            every { deps.networkInterfaceService.getCurrentUseNetworkInterfaces() } returns emptyList()
            every { deps.networkInterfaceService.getAllNetworkInterfaceInfo() } returns
                listOf(NetworkInterfaceInfo("en0", 24, "192.168.1.2"))
            every { deps.wsSessionManager.isConnected(any()) } returns false

            val advertised = mutableListOf<SyncInfo?>()
            coEvery {
                deps.syncClientApi.heartbeat(captureNullable(advertised), any(), any())
            } returns SuccessResult(VersionRelation.EQUAL_TO)

            // Pass 1: port == 0 -> GET heartbeat, pending flag set.
            resolver.emitEvent(SyncEvent.Resolve(connecting, createTestCallback()))

            val connected = createConnectedSyncRuntimeInfo(hostAddress = "192.168.1.100")
            deps.stubDbRead(connected)
            every { deps.wsSessionManager.isConnected(any()) } returns true
            every { deps.wsSessionManager.supportsHeartbeatAck(any()) } returns false
            portFlow.value = 13129

            // Pass 2: WS active + port ready -> flushes one POST with the subnet-matched host.
            resolver.emitEvent(SyncEvent.Resolve(connected, createTestCallback()))
            // Pass 3: already flushed -> no further POST.
            resolver.emitEvent(SyncEvent.Resolve(connected, createTestCallback()))

            assertEquals(2, advertised.size)
            assertNull(advertised[0], "initial pass with port == 0 must send GET")
            val flushed = assertNotNull(advertised[1])
            assertEquals(13129, flushed.endpointInfo.port)
            assertEquals(listOf(HostInfo(24, "192.168.1.2")), flushed.endpointInfo.hostInfoList)
        }

    @Test
    fun verifyConnection_postPairingCommitRace_preservesKeyAndConvergesOnRetry() =
        runTest {
            // Responder just accepted a Pairing v3 commit and trustSyncInfo wrote CONNECTED on
            // the same subnet. The responder's immediate verification heartbeat reaches the
            // initiator before it finishes processing the commit ACK and persisting our key, so
            // the first heartbeat gets DECRYPT_FAIL. During commit grace the responder must NOT
            // delete the freshly paired key — it retries and converges to CONNECTED once the
            // initiator saves the key.
            var now = 1_000L
            val receiptCache = PairingReceiptCache(nowEpochMillis = { now })
            val ack =
                PairingCommitAckV3(
                    sessionId = ByteArray(16) { 1 },
                    transcriptHash = ByteArray(32) { 2 },
                    receiptMac = ByteArray(32) { 3 },
                )
            val deps = TestDeps()
            val resolver = deps.createResolver(pairingReceiptCacheOverride = receiptCache)
            val syncRuntimeInfo = createConnectedSyncRuntimeInfo(hostAddress = "192.168.1.100")

            receiptCache.recordOrLookup("s1", syncRuntimeInfo.appInstanceId, "mac-1", ack)
            deps.stubDbRead(syncRuntimeInfo)
            every { deps.wsSessionManager.isConnected(any()) } returns false
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returnsMany
                listOf(
                    FailureResult(PasteException(StandardErrorCode.DECRYPT_FAIL.toErrorCode(), "key not saved yet")),
                    SuccessResult(VersionRelation.EQUAL_TO),
                )

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            coVerify(exactly = 0) { deps.secureStore.deleteCryptPublicKey(any()) }
            coVerify(exactly = 2) { deps.syncClientApi.heartbeat(any(), eq(syncRuntimeInfo.appInstanceId), any()) }
            coVerify(exactly = 0) { deps.syncRuntimeInfoDao.updateConnectInfo(any()) }
        }

    @Test
    fun authenticate_postPairingCommitRace_lostAckDelayedManualRetryConvergesWithoutDeletingKey() =
        runTest {
            // Regression for delayed manual Retry Commit (receipt TTL = 10 min > 15s burst grace):
            // 1. Responder accepts commit, ACK is lost on the wire.
            // 2. Well past the 15s burst grace (at 2 min), a normal resolver poll gets DECRYPT_FAIL
            //    from the initiator. The responder must NOT delete the freshly saved key while the
            //    commit receipt is still retryable (and should not waste burst retries past 15s).
            // 3. At 3 min the user clicks Retry Commit (hitting PairingReceiptCache), the initiator
            //    saves our key, and the next poll converges to CONNECTED with the key still intact.
            // 4. Once authenticated, a subsequent DECRYPT_FAIL immediately resumes normal key
            //    cleanup (UNVERIFIED) even though the 10-min receipt has not yet expired.
            var now = 1_000L
            val receiptTtlMillis = 600_000L
            val receiptCache = PairingReceiptCache(ttlMillis = receiptTtlMillis, nowEpochMillis = { now })
            val ack =
                PairingCommitAckV3(
                    sessionId = ByteArray(16) { 1 },
                    transcriptHash = ByteArray(32) { 2 },
                    receiptMac = ByteArray(32) { 3 },
                )
            val deps = TestDeps()
            val resolver = deps.createResolver(pairingReceiptCacheOverride = receiptCache)
            val connecting = createConnectingSyncRuntimeInfo(hostAddress = "192.168.1.100")

            receiptCache.recordOrLookup("s1", connecting.appInstanceId, "mac-1", ack)
            deps.stubDbRead(connecting)
            coEvery { deps.secureStore.existCryptPublicKey(connecting.appInstanceId) } returns true
            coEvery { deps.telnetHelper.telnet(any(), any(), any()) } returns
                TelnetResult(VersionRelation.EQUAL_TO, connecting.appInstanceId)

            val captured = mutableListOf<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(captured)) } returns connecting.appInstanceId

            // Step 1: 2 minutes after commit (past 15s burst grace, still within 10-min receipt TTL).
            now += 120_000L
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns
                FailureResult(PasteException(StandardErrorCode.DECRYPT_FAIL.toErrorCode(), "key not saved yet"))

            resolver.emitEvent(SyncEvent.Resolve(connecting, createTestCallback()))

            coVerify(exactly = 0) { deps.secureStore.deleteCryptPublicKey(any()) }
            coVerify(exactly = 1) { deps.syncClientApi.heartbeat(any(), eq(connecting.appInstanceId), any()) }
            assertEquals(SyncState.DISCONNECTED, captured.last().connectState)

            // Step 2: At 3 minutes the user clicks Retry Commit; responder returns cached ACK and
            // initiator saves our key. Next poll succeeds and clears unconfirmed-commit protection.
            now += 60_000L
            receiptCache.lookup("s1", connecting.appInstanceId, "mac-1")
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns
                SuccessResult(VersionRelation.EQUAL_TO)

            resolver.emitEvent(SyncEvent.Resolve(connecting, createTestCallback()))

            coVerify(exactly = 0) { deps.secureStore.deleteCryptPublicKey(any()) }
            assertEquals(SyncState.CONNECTED, captured.last().connectState)

            // Step 3: Even 2 seconds later (still well within 10-min receipt TTL), a real key
            // mismatch must immediately clear the key and transition to UNVERIFIED.
            now += 2_000L
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns
                FailureResult(PasteException(StandardErrorCode.DECRYPT_FAIL.toErrorCode(), "peer unpaired"))

            resolver.emitEvent(SyncEvent.Resolve(connecting, createTestCallback()))

            coVerify(exactly = 1) { deps.secureStore.deleteCryptPublicKey(connecting.appInstanceId) }
            assertEquals(SyncState.UNVERIFIED, captured.last().connectState)
        }

    @Test
    fun authenticate_postPairingCommitRace_afterReceiptTtlExpires_resumesKeyDeletion() =
        runTest {
            // If the initiator never retries commit and the receipt TTL expires, DECRYPT_FAIL must
            // resume normal stale-key deletion and move to UNVERIFIED.
            var now = 1_000L
            val receiptTtlMillis = 600_000L
            val receiptCache = PairingReceiptCache(ttlMillis = receiptTtlMillis, nowEpochMillis = { now })
            val ack =
                PairingCommitAckV3(
                    sessionId = ByteArray(16) { 1 },
                    transcriptHash = ByteArray(32) { 2 },
                    receiptMac = ByteArray(32) { 3 },
                )
            val deps = TestDeps()
            val resolver = deps.createResolver(pairingReceiptCacheOverride = receiptCache)
            val connecting = createConnectingSyncRuntimeInfo(hostAddress = "192.168.1.100")

            receiptCache.recordOrLookup("s1", connecting.appInstanceId, "mac-1", ack)
            deps.stubDbRead(connecting)
            coEvery { deps.secureStore.existCryptPublicKey(connecting.appInstanceId) } returns true
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns
                FailureResult(PasteException(StandardErrorCode.DECRYPT_FAIL.toErrorCode(), "missing key"))
            coEvery { deps.telnetHelper.telnet(any(), any(), any()) } returns
                TelnetResult(VersionRelation.EQUAL_TO, connecting.appInstanceId)

            val captured = mutableListOf<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(captured)) } returns connecting.appInstanceId

            now += receiptTtlMillis + 1L
            resolver.emitEvent(SyncEvent.Resolve(connecting, createTestCallback()))

            coVerify(exactly = 1) { deps.secureStore.deleteCryptPublicKey(connecting.appInstanceId) }
            assertEquals(SyncState.UNVERIFIED, captured.last().connectState)
        }

    @Test
    fun verifyConnection_postPairingCommitRetryRefreshesGrace_preservesKey() =
        runTest {
            // After the initial grace expires, an authenticated commit retry (`lookup` hit)
            // re-arms the grace window so a subsequent premature DECRYPT_FAIL still retries
            // instead of wiping the key.
            var now = 1_000L
            val receiptCache = PairingReceiptCache(nowEpochMillis = { now })
            val ack =
                PairingCommitAckV3(
                    sessionId = ByteArray(16) { 1 },
                    transcriptHash = ByteArray(32) { 2 },
                    receiptMac = ByteArray(32) { 3 },
                )
            val deps = TestDeps()
            val resolver = deps.createResolver(pairingReceiptCacheOverride = receiptCache)
            val connected = createConnectedSyncRuntimeInfo(hostAddress = "192.168.1.100")

            receiptCache.recordOrLookup("s1", connected.appInstanceId, "mac-1", ack)
            now += SyncResolver.POST_PAIRING_COMMIT_GRACE_MILLIS + 1_000L
            // Authenticated commit retry refreshes grace.
            receiptCache.lookup("s1", connected.appInstanceId, "mac-1")

            deps.stubDbRead(connected)
            every { deps.wsSessionManager.isConnected(any()) } returns false
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returnsMany
                listOf(
                    FailureResult(PasteException(StandardErrorCode.DECRYPT_FAIL.toErrorCode(), "key not saved yet")),
                    SuccessResult(VersionRelation.EQUAL_TO),
                )

            resolver.emitEvent(SyncEvent.Resolve(connected, createTestCallback()))

            coVerify(exactly = 0) { deps.secureStore.deleteCryptPublicKey(any()) }
            coVerify(exactly = 2) { deps.syncClientApi.heartbeat(any(), eq(connected.appInstanceId), any()) }
        }

    @Test
    fun verifyConnection_crossSubnetLocalVpnAddressChanges_reAdvertisesOnce() =
        runTest {
            // /32 tunnel interfaces never subnet-match the peer, so advertiseHostInfo stays
            // empty before and after a VPN IP change. The dedup key must still notice the
            // local interface change and send one authenticated SyncInfo heartbeat.
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createConnectedSyncRuntimeInfo(hostAddress = "100.64.0.9")

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.wsSessionManager.isConnected(any()) } returns false
            every { deps.syncInfoFactory.createSyncInfoIfReady(emptyList()) } returns mockk<SyncInfo>(relaxed = true)

            var localInterfaces = listOf(NetworkInterfaceInfo("utun4", 32, "100.64.0.1"))
            every { deps.networkInterfaceService.getCurrentUseNetworkInterfaces() } answers { localInterfaces }

            val advertised = mutableListOf<SyncInfo?>()
            coEvery {
                deps.syncClientApi.heartbeat(captureNullable(advertised), any(), any())
            } returns SuccessResult(VersionRelation.EQUAL_TO)

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))
            localInterfaces = listOf(NetworkInterfaceInfo("utun4", 32, "100.64.0.3"))
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertEquals(3, advertised.size)
            assertNotNull(advertised[0], "initial cross-subnet heartbeat should advertise")
            assertNotNull(advertised[1], "changed /32 VPN address should re-advertise even when matched list is empty")
            assertNull(advertised[2], "steady-state heartbeat after re-advertise should return to GET")
        }

    @Test
    fun forceResolve_crossSubnetPeer_reAdvertisesEvenWhenInterfacesUnchanged() =
        runTest {
            // When a WebSocket session closes or the user refreshes, ForceResolve must clear
            // the advertisement cache so a cross-subnet peer can re-observe our source IP even
            // if the selected LAN interface list did not change (e.g. an unselected VPN NIC rotated IP).
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createConnectedSyncRuntimeInfo(hostAddress = "100.64.0.9")

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.wsSessionManager.isConnected(any()) } returns false
            every { deps.syncInfoFactory.createSyncInfoIfReady(emptyList()) } returns mockk<SyncInfo>(relaxed = true)
            every { deps.networkInterfaceService.getCurrentUseNetworkInterfaces() } returns
                listOf(NetworkInterfaceInfo("en0", 24, "192.168.1.2"))

            val advertised = mutableListOf<SyncInfo?>()
            coEvery {
                deps.syncClientApi.heartbeat(captureNullable(advertised), any(), any())
            } returns SuccessResult(VersionRelation.EQUAL_TO)

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))
            resolver.emitEvent(SyncEvent.ForceResolve(syncRuntimeInfo, createTestCallback()))
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertEquals(3, advertised.size)
            assertNotNull(advertised[0], "initial cross-subnet heartbeat should advertise")
            assertNotNull(advertised[1], "ForceResolve should re-advertise so peer observes current source IP")
            assertNull(advertised[2], "subsequent steady-state Resolve should return to GET")
        }

    @Test
    fun verifyConnection_crossSubnetUnselectedVpnAddressChanges_reAdvertisesOnRegularPoll() =
        runTest {
            // Only the LAN interface is selected for discovery, while traffic to the peer
            // uses an unselected VPN interface over HTTP-only polling. When the unselected
            // VPN address changes, the next regular poll must re-advertise once and then
            // return to plain GET.
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createConnectedSyncRuntimeInfo(hostAddress = "100.64.0.9")

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.wsSessionManager.isConnected(any()) } returns false
            every { deps.syncInfoFactory.createSyncInfoIfReady(emptyList()) } returns mockk<SyncInfo>(relaxed = true)

            val lanInterface = NetworkInterfaceInfo("en0", 24, "192.168.1.2")
            var allInterfaces = listOf(lanInterface, NetworkInterfaceInfo("utun4", 32, "100.64.0.1"))
            every { deps.networkInterfaceService.getCurrentUseNetworkInterfaces() } returns listOf(lanInterface)
            every { deps.networkInterfaceService.getAllNetworkInterfaceInfo() } answers { allInterfaces }

            val advertised = mutableListOf<SyncInfo?>()
            coEvery {
                deps.syncClientApi.heartbeat(captureNullable(advertised), any(), any())
            } returns SuccessResult(VersionRelation.EQUAL_TO)

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))
            allInterfaces = listOf(lanInterface, NetworkInterfaceInfo("utun4", 32, "100.64.0.3"))
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertEquals(3, advertised.size)
            assertNotNull(advertised[0], "initial cross-subnet heartbeat should advertise")
            assertNotNull(advertised[1], "changed unselected VPN address should re-advertise on regular poll")
            assertNull(advertised[2], "steady-state poll after re-advertise should return to GET")
        }

    @Test
    fun verifyConnection_failedHeartbeatReAdvertisesOnReconnect() =
        runTest {
            // A non-success heartbeat must forget what we advertised, so the next successful
            // heartbeat (after a reconnect) re-advertises even though the address is unchanged.
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createConnectedSyncRuntimeInfo(hostAddress = "192.168.1.108")

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.wsSessionManager.isConnected(any()) } returns false
            every { deps.syncInfoFactory.createSyncInfoIfReady(any()) } returns mockk<SyncInfo>(relaxed = true)
            // Reconnect probes (after the failure) find nothing, so the pass settles without
            // changing the device we re-read from the DB on the next pass.
            coEvery { deps.telnetHelper.telnet(any(), any(), any()) } returns null
            coEvery { deps.telnetHelper.switchHost(any(), any(), any(), any()) } returns null

            val advertised = mutableListOf<SyncInfo?>()
            coEvery {
                deps.syncClientApi.heartbeat(captureNullable(advertised), any(), any())
            } returnsMany
                listOf(
                    SuccessResult(VersionRelation.EQUAL_TO),
                    ConnectionRefused,
                    SuccessResult(VersionRelation.EQUAL_TO),
                )

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertEquals(3, advertised.size)
            assertNotNull(advertised[0], "first heartbeat advertises")
            assertNull(advertised[1], "address unchanged → failing heartbeat was a plain GET")
            assertNotNull(advertised[2], "failure cleared the marker → re-advertise on recovery")
        }

    @Test
    fun markExit_clearsAdvertiseMarker_soReconnectReAdvertises() =
        runTest {
            // A graceful exit removes the dedup marker; otherwise no heartbeat would ever
            // come to evict it. After exit, a reconnect re-advertises even though our address
            // never changed (without the cleanup the second heartbeat would be a silent GET).
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createConnectedSyncRuntimeInfo(hostAddress = "192.168.1.108")

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.wsSessionManager.isConnected(any()) } returns false
            every { deps.syncInfoFactory.createSyncInfoIfReady(any()) } returns mockk<SyncInfo>(relaxed = true)

            val advertised = mutableListOf<SyncInfo?>()
            coEvery {
                deps.syncClientApi.heartbeat(captureNullable(advertised), any(), any())
            } returns SuccessResult(VersionRelation.EQUAL_TO)

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))
            resolver.emitEvent(SyncEvent.MarkExit(syncRuntimeInfo))
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertEquals(2, advertised.size)
            assertNotNull(advertised[0], "first heartbeat advertises")
            assertNotNull(advertised[1], "exit cleared the marker → reconnect re-advertises")
        }

    private fun createRealSyncInfoFactory(
        deps: TestDeps,
        portFlow: MutableStateFlow<Int>,
    ): SyncInfoFactory {
        val deviceUtils =
            mockk<DeviceUtils> {
                every { getDeviceName() } returns "Local Test Device"
                every { getDeviceId() } returns "local-device-id"
            }
        val server =
            mockk<Server>(relaxed = true) {
                every { this@mockk.portFlow } returns portFlow
                every { port() } answers { portFlow.value }
            }
        return SyncInfoFactory(
            appInfo = deps.appInfo,
            endpointInfoFactory = EndpointInfoFactory(deviceUtils, lazy { server }, deps.localPlatform),
        )
    }

    @Test
    fun trustHandshake_recordsAdvertiseMarker_soNextHeartbeatStaysQuiet() =
        runTest {
            // A fresh pairing (trustByTokenCache) sends our SyncInfo as part of the handshake.
            // It must record what it advertised, so the very next steady-state heartbeat does
            // NOT redundantly re-send the same address (map would otherwise still be empty).
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val connecting = createConnectingSyncRuntimeInfo(hostAddress = "192.168.1.108")

            deps.stubDbRead(connecting)
            deps.tokenCache.setToken(connecting.appInstanceId, QrBearerToken(123456))
            coEvery { deps.secureStore.existCryptPublicKey(any()) } returns false
            coEvery { deps.syncClientApi.trust(any(), any(), any(), any()) } returns SuccessResult(true)
            coEvery { deps.wsSessionManager.isConnected(any()) } returns false
            coEvery { deps.syncInfoFactory.createSyncInfo(any()) } returns mockk<SyncInfo>(relaxed = true)

            val advertised = mutableListOf<SyncInfo?>()
            coEvery {
                deps.syncClientApi.heartbeat(captureNullable(advertised), any(), any())
            } returns SuccessResult(VersionRelation.EQUAL_TO)

            // Pass 1: pairing via token cache → handshake heartbeat carries our address.
            resolver.emitEvent(SyncEvent.Resolve(connecting, createTestCallback()))

            // Pass 2: now CONNECTED → steady-state liveness heartbeat on the same address.
            deps.stubDbRead(createConnectedSyncRuntimeInfo(hostAddress = "192.168.1.108"))
            resolver.emitEvent(SyncEvent.Resolve(connecting, createTestCallback()))

            assertEquals(2, advertised.size)
            assertNotNull(advertised[0], "pairing handshake advertises our address")
            assertNull(advertised[1], "handshake recorded the marker → steady heartbeat is a GET")
        }

    // ========== B. resolveConnecting ==========

    @Test
    fun resolveConnecting_hasCryptoKeyAndHeartbeatConnected_setsConnected() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createConnectingSyncRuntimeInfo()

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.secureStore.existCryptPublicKey(any()) } returns true
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns
                SuccessResult(VersionRelation.EQUAL_TO)

            val capturedInfo = slot<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfo)) } returns "test-app-1"

            val callback = createTestCallback()
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, callback))

            assertEquals(SyncState.CONNECTED, capturedInfo.captured.connectState)
            verify { deps.ratingPromptManager.trackSignificantAction() }
        }

    @Test
    fun resolveConnecting_hasCryptoKeyAndHeartbeatUnmatched_deletesKeyAndTriesTokenCache() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createConnectingSyncRuntimeInfo()

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.secureStore.existCryptPublicKey(any()) } returns true
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns DecryptFail

            // No token cached, telnet returns null -> DISCONNECTED
            coEvery { deps.telnetHelper.telnet(any(), any(), any()) } returns null

            val capturedInfos = mutableListOf<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfos)) } returns "test-app-1"

            val callback = createTestCallback()
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, callback))

            coVerify { deps.secureStore.deleteCryptPublicKey(syncRuntimeInfo.appInstanceId) }
        }

    @Test
    fun resolveConnecting_hasCryptoKeyAndHeartbeatIncompatible_setsIncompatible() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createConnectingSyncRuntimeInfo()

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.secureStore.existCryptPublicKey(any()) } returns true
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns
                SuccessResult(VersionRelation.LOWER_THAN)

            val capturedInfo = slot<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfo)) } returns "test-app-1"

            val callback = createTestCallback()
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, callback))

            assertEquals(SyncState.INCOMPATIBLE, capturedInfo.captured.connectState)
        }

    @Test
    fun resolveConnecting_heartbeatConnectionRefused_setsDisconnected() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createConnectingSyncRuntimeInfo()

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.secureStore.existCryptPublicKey(any()) } returns true
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns ConnectionRefused

            val capturedInfo = slot<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfo)) } returns "test-app-1"

            val callback = createTestCallback()
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, callback))

            assertEquals(SyncState.DISCONNECTED, capturedInfo.captured.connectState)
        }

    // ========== C. heartbeat result mapping ==========

    @Test
    fun heartbeat_successWithHigherThan_returnsIncompatible() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createConnectingSyncRuntimeInfo()

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.secureStore.existCryptPublicKey(any()) } returns true
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns
                SuccessResult(VersionRelation.HIGHER_THAN)

            val capturedInfo = slot<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfo)) } returns "test-app-1"

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertEquals(SyncState.INCOMPATIBLE, capturedInfo.captured.connectState)
        }

    @Test
    fun heartbeat_successWithNull_returnsDisconnected() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createConnectingSyncRuntimeInfo()

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.secureStore.existCryptPublicKey(any()) } returns true
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns
                SuccessResult(null)

            val capturedInfo = slot<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfo)) } returns "test-app-1"

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertEquals(SyncState.DISCONNECTED, capturedInfo.captured.connectState)
        }

    @Test
    fun heartbeat_failureNotMatchAppInstanceId_returnsDisconnected() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createConnectingSyncRuntimeInfo()

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.secureStore.existCryptPublicKey(any()) } returns true
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns
                FailureResult(
                    PasteException(
                        StandardErrorCode.NOT_MATCH_APP_INSTANCE_ID.toErrorCode(),
                        "not match",
                    ),
                )

            val capturedInfo = slot<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfo)) } returns "test-app-1"

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertEquals(SyncState.DISCONNECTED, capturedInfo.captured.connectState)
        }

    @Test
    fun heartbeat_failureDecryptFail_returnsUnmatched() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createConnectingSyncRuntimeInfo()

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.secureStore.existCryptPublicKey(any()) } returns true
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns
                FailureResult(
                    PasteException(
                        StandardErrorCode.DECRYPT_FAIL.toErrorCode(),
                        "decrypt fail",
                    ),
                )

            // After UNMATCHED: deletes key, tries token cache
            coEvery { deps.telnetHelper.telnet(any(), any(), any()) } returns null

            val capturedInfos = mutableListOf<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfos)) } returns "test-app-1"

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            coVerify { deps.secureStore.deleteCryptPublicKey(any()) }
        }

    @Test
    fun heartbeat_encryptFail_returnsUnmatched() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createConnectingSyncRuntimeInfo()

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.secureStore.existCryptPublicKey(any()) } returns true
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns EncryptFail

            coEvery { deps.telnetHelper.telnet(any(), any(), any()) } returns null

            val capturedInfos = mutableListOf<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfos)) } returns "test-app-1"

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            coVerify { deps.secureStore.deleteCryptPublicKey(any()) }
        }

    @Test
    fun heartbeat_unknownError_returnsDisconnected() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createConnectingSyncRuntimeInfo()

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.secureStore.existCryptPublicKey(any()) } returns true
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns UnknownError

            val capturedInfo = slot<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfo)) } returns "test-app-1"

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertEquals(SyncState.DISCONNECTED, capturedInfo.captured.connectState)
        }

    // ========== D. tryUseTokenCache ==========

    @Test
    fun tryUseTokenCache_tokenCachedAndTrustSucceeds_setsConnected() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createConnectingSyncRuntimeInfo()

            deps.stubDbRead(syncRuntimeInfo)
            deps.tokenCache.setToken(syncRuntimeInfo.appInstanceId, QrBearerToken(123456))

            coEvery { deps.secureStore.existCryptPublicKey(any()) } returns false
            coEvery { deps.syncClientApi.trust(any(), any(), any(), any()) } returns SuccessResult(true)
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns
                SuccessResult(VersionRelation.EQUAL_TO)
            coEvery { deps.syncInfoFactory.createSyncInfo(any()) } returns
                SyncTestFixtures.createSyncInfo()
            coEvery { deps.networkInterfaceService.getCurrentUseNetworkInterfaces() } returns emptyList()

            val capturedInfo = slot<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfo)) } returns "test-app-1"

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertEquals(SyncState.CONNECTED, capturedInfo.captured.connectState)
            verify { deps.ratingPromptManager.trackSignificantAction() }
        }

    @Test
    fun tryUseTokenCache_tokenCachedButTrustFails_fallsBackToTelnet() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createConnectingSyncRuntimeInfo()

            deps.stubDbRead(syncRuntimeInfo)
            deps.tokenCache.setToken(syncRuntimeInfo.appInstanceId, QrBearerToken(123456))

            coEvery { deps.secureStore.existCryptPublicKey(any()) } returns false
            coEvery { deps.syncClientApi.trust(any(), any(), any(), any()) } returns
                FailureResult(PasteException(StandardErrorCode.TOKEN_INVALID.toErrorCode(), "invalid"))
            coEvery { deps.telnetHelper.telnet(any(), any(), any()) } returns
                TelnetResult(VersionRelation.EQUAL_TO, null)

            val capturedInfo = slot<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfo)) } returns "test-app-1"

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertEquals(SyncState.UNVERIFIED, capturedInfo.captured.connectState)
        }

    @Test
    fun tryUseTokenCache_noTokenAndTelnetEqualTo_setsUnverified() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createConnectingSyncRuntimeInfo()

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.secureStore.existCryptPublicKey(any()) } returns false
            coEvery { deps.telnetHelper.telnet(any(), any(), any()) } returns
                TelnetResult(VersionRelation.EQUAL_TO, null)

            val capturedInfo = slot<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfo)) } returns "test-app-1"

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertEquals(SyncState.UNVERIFIED, capturedInfo.captured.connectState)
        }

    @Test
    fun tryUseTokenCache_noTokenAndTelnetNonEqual_setsIncompatible() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createConnectingSyncRuntimeInfo()

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.secureStore.existCryptPublicKey(any()) } returns false
            coEvery { deps.telnetHelper.telnet(any(), any(), any()) } returns
                TelnetResult(VersionRelation.LOWER_THAN, null)

            val capturedInfo = slot<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfo)) } returns "test-app-1"

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertEquals(SyncState.INCOMPATIBLE, capturedInfo.captured.connectState)
        }

    @Test
    fun tryUseTokenCache_noTokenAndTelnetNull_setsDisconnected() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createConnectingSyncRuntimeInfo()

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.secureStore.existCryptPublicKey(any()) } returns false
            coEvery { deps.telnetHelper.telnet(any(), any(), any()) } returns null

            val capturedInfo = slot<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfo)) } returns "test-app-1"

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertEquals(SyncState.DISCONNECTED, capturedInfo.captured.connectState)
        }

    @Test
    fun tryUseTokenCache_noConnectHostAddress_setsDisconnected() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo =
                createSyncRuntimeInfo(
                    connectState = SyncState.CONNECTING,
                    connectHostAddress = null,
                )

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.secureStore.existCryptPublicKey(any()) } returns false
            coEvery { deps.telnetHelper.switchHost(any(), any(), any(), any()) } returns null

            val capturedInfo = slot<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfo)) } returns "test-app-1"

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertEquals(SyncState.DISCONNECTED, capturedInfo.captured.connectState)
        }

    // ========== E. trustByBearerToken ==========

    @Test
    fun trustByBearerToken_unverifiedAndTrustSucceeds_callbackTrueAndConnected() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createUnverifiedSyncRuntimeInfo()

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.syncClientApi.trust(any(), any(), any(), any()) } returns SuccessResult(true)
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns
                SuccessResult(VersionRelation.EQUAL_TO)
            coEvery { deps.syncInfoFactory.createSyncInfo(any()) } returns SyncTestFixtures.createSyncInfo()
            coEvery { deps.networkInterfaceService.getCurrentUseNetworkInterfaces() } returns emptyList()

            val capturedInfo = slot<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfo)) } returns "test-app-1"

            var callbackResult: Boolean? = null
            resolver.emitEvent(
                SyncEvent.TrustByBearerToken(syncRuntimeInfo, QrBearerToken(123456)) { callbackResult = it },
            )

            assertEquals(true, callbackResult)
            assertEquals(SyncState.CONNECTED, capturedInfo.captured.connectState)
            verify { deps.ratingPromptManager.trackSignificantAction() }
        }

    @Test
    fun trustByBearerToken_unverifiedAndTrustFails_callbackFalse() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createUnverifiedSyncRuntimeInfo()

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.syncClientApi.trust(any(), any(), any(), any()) } returns
                FailureResult(PasteException(StandardErrorCode.TOKEN_INVALID.toErrorCode(), "invalid"))

            var callbackResult: Boolean? = null
            resolver.emitEvent(
                SyncEvent.TrustByBearerToken(syncRuntimeInfo, QrBearerToken(123456)) { callbackResult = it },
            )

            assertEquals(false, callbackResult)
        }

    @Test
    fun trustByBearerToken_notUnverified_callbackFalse() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createConnectedSyncRuntimeInfo()

            deps.stubDbRead(syncRuntimeInfo)

            var callbackResult: Boolean? = null
            resolver.emitEvent(
                SyncEvent.TrustByBearerToken(syncRuntimeInfo, QrBearerToken(123456)) { callbackResult = it },
            )

            assertEquals(false, callbackResult)
        }

    @Test
    fun trustByBearerToken_unverifiedNoConnectHostAddress_callbackFalse() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo =
                createSyncRuntimeInfo(
                    connectState = SyncState.UNVERIFIED,
                    connectHostAddress = null,
                )

            deps.stubDbRead(syncRuntimeInfo)

            var callbackResult: Boolean? = null
            resolver.emitEvent(
                SyncEvent.TrustByBearerToken(syncRuntimeInfo, QrBearerToken(123456)) { callbackResult = it },
            )

            assertEquals(false, callbackResult)
        }

    @Test
    fun resolveUnverified_cryptoKeyAddedByPairing_authenticatesAndConnects() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createUnverifiedSyncRuntimeInfo()

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.secureStore.existCryptPublicKey(syncRuntimeInfo.appInstanceId) } returns true
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns
                SuccessResult(VersionRelation.EQUAL_TO)

            val capturedInfo = slot<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfo)) } returns "test-app-1"

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertEquals(SyncState.CONNECTED, capturedInfo.captured.connectState)
            coVerify { deps.syncClientApi.heartbeat(any(), syncRuntimeInfo.appInstanceId, any()) }
        }

    // ========== F. trustBySasCode ==========

    @Test
    fun trustBySasCode_matchingCode_confirmsAndConnects() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createUnverifiedSyncRuntimeInfo()
            val localKey = byteArrayOf(1, 2, 3)
            val remoteKey = byteArrayOf(4, 5, 6)
            val sasCode = CryptographyUtils.computeSAS(localKey, remoteKey)
            val response = createKeyExchangeResponse(remoteKey)
            val secureKeyPair = mockk<SecureKeyPair>()

            deps.stubDbRead(syncRuntimeInfo)
            every { deps.secureStore.secureKeyPair } returns secureKeyPair
            coEvery { secureKeyPair.getCryptPublicKeyBytes(any()) } returns localKey
            coEvery { deps.syncClientApi.exchangeKeys(any(), any(), any()) } returns SuccessResult(response)
            coEvery { deps.syncClientApi.trustV2Confirm(any(), any(), any()) } returns SuccessResult(true)
            coEvery { deps.syncInfoFactory.createSyncInfo(any()) } returns SyncTestFixtures.createSyncInfo()
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns
                SuccessResult(VersionRelation.EQUAL_TO)

            val capturedInfo = slot<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfo)) } returns "test-app-1"

            var callbackResult: Boolean? = null
            resolver.emitEvent(
                SyncEvent.TrustBySasCode(syncRuntimeInfo, SasCode(sasCode)) { callbackResult = it },
            )

            assertEquals(true, callbackResult)
            assertEquals(SyncState.CONNECTED, capturedInfo.captured.connectState)
            coVerify { deps.syncClientApi.trustV2Confirm(syncRuntimeInfo.appInstanceId, any(), any()) }
            coVerify { deps.secureStore.saveCryptPublicKey(syncRuntimeInfo.appInstanceId, remoteKey) }
            // The confirm consumed the responder's exchange: the ledger record
            // must be cleared so a later dialog dismissal cancels nothing.
            assertNull(deps.pendingExchangeLedger.current(syncRuntimeInfo.appInstanceId))
            verify { deps.ratingPromptManager.trackSignificantAction() }
        }

    @Test
    fun trustBySasCode_mismatch_doesNotConfirmOrSaveKey() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createUnverifiedSyncRuntimeInfo()
            val localKey = byteArrayOf(1, 2, 3)
            val remoteKey = byteArrayOf(4, 5, 6)
            val matchingCode = CryptographyUtils.computeSAS(localKey, remoteKey)
            val secureKeyPair = mockk<SecureKeyPair>()

            deps.stubDbRead(syncRuntimeInfo)
            every { deps.secureStore.secureKeyPair } returns secureKeyPair
            coEvery { secureKeyPair.getCryptPublicKeyBytes(any()) } returns localKey
            coEvery { deps.syncClientApi.exchangeKeys(any(), any(), any()) } returns
                SuccessResult(createKeyExchangeResponse(remoteKey))

            var callbackResult: Boolean? = null
            resolver.emitEvent(
                SyncEvent.TrustBySasCode(syncRuntimeInfo, SasCode((matchingCode + 1) % 1_000_000)) {
                    callbackResult = it
                },
            )

            assertEquals(false, callbackResult)
            coVerify(exactly = 0) { deps.syncClientApi.trustV2Confirm(any(), any(), any()) }
            coVerify(exactly = 0) { deps.secureStore.saveCryptPublicKey(any(), any()) }
            // The mismatched exchange still exists on the responder: keep its
            // ledger record so abandoning the dialog can cancel it.
            assertNotNull(deps.pendingExchangeLedger.current(syncRuntimeInfo.appInstanceId))
        }

    @Test
    fun trustBySasCode_exchangeFailure_returnsFalseWithoutConfirming() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createUnverifiedSyncRuntimeInfo()

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.syncClientApi.exchangeKeys(any(), any(), any()) } returns
                FailureResult(PasteException(StandardErrorCode.EXCHANGE_FAIL.toErrorCode(), "exchange failed"))

            var callbackResult: Boolean? = null
            resolver.emitEvent(
                SyncEvent.TrustBySasCode(syncRuntimeInfo, SasCode(123456)) { callbackResult = it },
            )

            assertEquals(false, callbackResult)
            coVerify(exactly = 0) { deps.syncClientApi.trustV2Confirm(any(), any(), any()) }
        }

    @Test
    fun trustBySasCode_confirmFailure_returnsFalseWithoutSavingKey() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createUnverifiedSyncRuntimeInfo()
            val localKey = byteArrayOf(1, 2, 3)
            val remoteKey = byteArrayOf(4, 5, 6)
            val sasCode = CryptographyUtils.computeSAS(localKey, remoteKey)
            val secureKeyPair = mockk<SecureKeyPair>()

            deps.stubDbRead(syncRuntimeInfo)
            every { deps.secureStore.secureKeyPair } returns secureKeyPair
            coEvery { secureKeyPair.getCryptPublicKeyBytes(any()) } returns localKey
            coEvery { deps.syncClientApi.exchangeKeys(any(), any(), any()) } returns
                SuccessResult(createKeyExchangeResponse(remoteKey))
            coEvery { deps.syncClientApi.trustV2Confirm(any(), any(), any()) } returns
                FailureResult(PasteException(StandardErrorCode.TRUST_FAIL.toErrorCode(), "confirm failed"))

            var callbackResult: Boolean? = null
            resolver.emitEvent(
                SyncEvent.TrustBySasCode(syncRuntimeInfo, SasCode(sasCode)) { callbackResult = it },
            )

            assertEquals(false, callbackResult)
            coVerify(exactly = 0) { deps.secureStore.saveCryptPublicKey(any(), any()) }
        }

    @Test
    fun cancelPairing_dispatchesToSyncDeviceManager() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createUnverifiedSyncRuntimeInfo()

            deps.stubDbRead(syncRuntimeInfo)

            resolver.emitEvent(SyncEvent.CancelPairing(syncRuntimeInfo, generation = 123L))

            coVerify(exactly = 1) { deps.syncDeviceManager.cancelPairing(syncRuntimeInfo, 123L) }
        }

    // ========== G. Event dispatch and callback ==========

    @Test
    fun resolve_connecting_callsAuthenticateNotSwitchHost() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createConnectingSyncRuntimeInfo()

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.secureStore.existCryptPublicKey(any()) } returns false
            coEvery { deps.telnetHelper.telnet(any(), any(), any()) } returns null

            val capturedInfo = slot<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(capturedInfo)) } returns "test-app-1"

            val callback = createTestCallback()
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, callback))

            // resolveConnecting path is taken, which calls telnet (not switchHost)
            coVerify(exactly = 0) { deps.telnetHelper.switchHost(any(), any(), any(), any()) }
        }

    @Test
    fun forceResolve_callsRefreshThenResolve() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createSyncRuntimeInfo(connectState = SyncState.DISCONNECTED)

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.telnetHelper.switchHost(any(), any(), any(), any()) } returns null
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(any()) } returns "test-app-1"

            val callback = createTestCallback()
            resolver.emitEvent(SyncEvent.ForceResolve(syncRuntimeInfo, callback))

            verify { deps.pasteBonjourService.refreshTarget(any(), any()) }
            coVerify { deps.telnetHelper.switchHost(any(), any(), any(), any()) }
        }

    @Test
    fun refreshSyncInfo_delegatesToBonjour() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val hostInfoList = listOf(HostInfo(24, "192.168.1.100"))

            resolver.emitEvent(SyncEvent.RefreshSyncInfo("test-app-1", hostInfoList))

            verify { deps.pasteBonjourService.refreshTarget("test-app-1", hostInfoList) }
        }

    @Test
    fun callbackEvent_onCompleteCalledEvenOnException() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createSyncRuntimeInfo()

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.telnetHelper.switchHost(any(), any(), any(), any()) } throws RuntimeException("test error")
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(any()) } returns "test-app-1"

            var onCompleteCalled = false
            val callback =
                ResolveCallback(
                    updateVersionRelation = {},
                    onComplete = { onCompleteCalled = true },
                )

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, callback))

            assertTrue(onCompleteCalled)
        }

    @Test
    fun processEvent_cancellationException_propagatesNotSwallowed() =
        runTest {
            // Regression guard for the resolver infinite-loop: a CancellationException
            // raised while resolving (e.g. scope teardown / shutdown) MUST propagate out
            // of processEvent instead of being caught-and-logged. Swallowing it broke
            // structured-concurrency cancellation and let buffered Resolve events
            // re-process endlessly ("Failed to process event" flood).
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createSyncRuntimeInfo(connectState = SyncState.DISCONNECTED)

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.telnetHelper.switchHost(any(), any(), any(), any()) } throws
                CancellationException("scope cancelled")

            assertFailsWith<CancellationException> {
                resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))
            }
        }

    @Test
    fun processEvent_nonCancellationException_swallowedAndLogged() =
        runTest {
            // Counterpart to the cancellation test: ordinary failures must still be
            // caught (not propagated), so one bad device cannot tear down the pipeline.
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createSyncRuntimeInfo(connectState = SyncState.DISCONNECTED)

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.telnetHelper.switchHost(any(), any(), any(), any()) } throws
                RuntimeException("boom")

            // Should NOT throw — the runtime exception is swallowed.
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))
        }

    @Test
    fun callbackEvent_updatesVersionRelation() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createSyncRuntimeInfo()
            val hostInfo = HostInfo(24, "192.168.1.100")

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.telnetHelper.switchHost(any(), any(), any(), any()) } returns
                Pair(hostInfo, TelnetResult(VersionRelation.EQUAL_TO, null))
            coEvery { deps.secureStore.existCryptPublicKey(any()) } returns true
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns
                SuccessResult(VersionRelation.EQUAL_TO)
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(any()) } returns "test-app-1"

            var capturedRelation: VersionRelation? = null
            val callback =
                ResolveCallback(
                    updateVersionRelation = { capturedRelation = it },
                    onComplete = {},
                )

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, callback))

            assertEquals(VersionRelation.EQUAL_TO, capturedRelation)
        }

    // ========== E2. polling backoff settlement (R2-06-001) ==========

    private class FailureCounter {
        var calls = 0
        val callback = ResolveCallback(updateVersionRelation = {}, markPollFailure = { calls++ })
    }

    private fun TestDeps.stubUnreachable() {
        coEvery { telnetHelper.telnet(any(), any(), any()) } returns null
        coEvery { telnetHelper.switchHost(any(), any(), any(), any()) } returns null
    }

    @Test
    fun pollingResolve_disconnectedNoReachableHost_marksPollFailureOnce() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createSyncRuntimeInfo()
            deps.stubDbRead(syncRuntimeInfo)
            deps.stubUnreachable()

            val counter = FailureCounter()
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, counter.callback))

            assertEquals(1, counter.calls)
        }

    @Test
    fun pollingResolve_connectingHeartbeatRefused_marksPollFailureOnce() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createConnectingSyncRuntimeInfo()
            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.secureStore.existCryptPublicKey(any()) } returns true
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns ConnectionRefused

            val captured = slot<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(captured)) } returns
                syncRuntimeInfo.appInstanceId

            val counter = FailureCounter()
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, counter.callback))

            assertEquals(SyncState.DISCONNECTED, captured.captured.connectState)
            assertEquals(1, counter.calls)
        }

    @Test
    fun pollingResolve_connectedHeartbeatAndRediscoveryFail_countsOneFailure() =
        runTest {
            // verifyConnection falls through to discoverAndConnect in the same pass;
            // the two failed stages must still settle as a single poll failure.
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createConnectedSyncRuntimeInfo()
            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.wsSessionManager.isConnected(any()) } returns false
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns ConnectionRefused
            deps.stubUnreachable()

            val counter = FailureCounter()
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, counter.callback))

            assertEquals(1, counter.calls)
        }

    @Test
    fun pollingResolve_reconnects_doesNotMarkPollFailure() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createSyncRuntimeInfo()
            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.telnetHelper.telnet(any(), any(), any()) } returns null
            coEvery { deps.telnetHelper.switchHost(any(), any(), any(), any()) } returns
                Pair(HostInfo(24, "192.168.1.100"), TelnetResult(VersionRelation.EQUAL_TO, null))
            coEvery { deps.secureStore.existCryptPublicKey(any()) } returns true
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns
                SuccessResult(VersionRelation.EQUAL_TO)

            val counter = FailureCounter()
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, counter.callback))

            assertEquals(0, counter.calls)
        }

    @Test
    fun pollingResolve_unverifiedStillReachable_doesNotMarkPollFailure() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createUnverifiedSyncRuntimeInfo()
            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.secureStore.existCryptPublicKey(any()) } returns false
            coEvery { deps.telnetHelper.telnet(any(), any(), any()) } returns
                TelnetResult(VersionRelation.EQUAL_TO, null)

            val counter = FailureCounter()
            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, counter.callback))

            assertEquals(0, counter.calls)
        }

    @Test
    fun forceResolve_unreachable_doesNotMarkPollFailure() =
        runTest {
            // Discovery/UI-driven refreshes must not escalate the polling backoff.
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createSyncRuntimeInfo()
            deps.stubDbRead(syncRuntimeInfo)
            deps.stubUnreachable()

            val counter = FailureCounter()
            resolver.emitEvent(SyncEvent.ForceResolve(syncRuntimeInfo, counter.callback))

            assertEquals(0, counter.calls)
        }

    @Test
    fun forceResolve_unreachable_invokesOnReconnectFailureWithoutMarkingPollFailure() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createSyncRuntimeInfo()
            deps.stubDbRead(syncRuntimeInfo)
            deps.stubUnreachable()

            var pollFailures = 0
            var reconnectFailures = 0
            val callback =
                ResolveCallback(
                    updateVersionRelation = {},
                    markPollFailure = { pollFailures++ },
                    onReconnectFailure = { reconnectFailures++ },
                )
            resolver.emitEvent(SyncEvent.ForceResolve(syncRuntimeInfo, callback))

            assertEquals(0, pollFailures)
            assertEquals(1, reconnectFailures)
        }

    @Test
    fun forceResolve_reconnects_doesNotInvokeOnReconnectFailure() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createSyncRuntimeInfo()
            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.telnetHelper.telnet(any(), any(), any()) } returns null
            coEvery { deps.telnetHelper.switchHost(any(), any(), any(), any()) } returns
                Pair(HostInfo(24, "192.168.1.100"), TelnetResult(VersionRelation.EQUAL_TO, null))
            coEvery { deps.secureStore.existCryptPublicKey(any()) } returns true
            coEvery { deps.syncClientApi.heartbeat(any(), any(), any()) } returns
                SuccessResult(VersionRelation.EQUAL_TO)

            var reconnectFailures = 0
            val callback =
                ResolveCallback(
                    updateVersionRelation = {},
                    onReconnectFailure = { reconnectFailures++ },
                )
            resolver.emitEvent(SyncEvent.ForceResolve(syncRuntimeInfo, callback))

            assertEquals(0, reconnectFailures)
        }

    // ========== F. resolveExtension ==========

    @Test
    fun resolveExtension_connected_probeSucceeds_staysConnected() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createExtensionSyncRuntimeInfo(connectState = SyncState.CONNECTED)

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.wsSessionManager.probe(syncRuntimeInfo.appInstanceId) } returns true

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            coVerify(exactly = 0) { deps.syncRuntimeInfoDao.updateConnectInfo(any()) }
        }

    @Test
    fun resolveExtension_connected_probeFails_setsDisconnected() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createExtensionSyncRuntimeInfo(connectState = SyncState.CONNECTED)

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.wsSessionManager.probe(syncRuntimeInfo.appInstanceId) } returns false

            val captured = slot<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(captured)) } returns
                syncRuntimeInfo.appInstanceId

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            assertEquals(SyncState.DISCONNECTED, captured.captured.connectState)
        }

    @Test
    fun resolveExtension_disconnected_wsConnected_setsConnected() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createExtensionSyncRuntimeInfo(connectState = SyncState.DISCONNECTED)

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.wsSessionManager.probe(syncRuntimeInfo.appInstanceId) } returns true

            val captured = slot<SyncRuntimeInfo>()
            coEvery { deps.syncRuntimeInfoDao.updateConnectInfo(capture(captured)) } returns
                syncRuntimeInfo.appInstanceId

            var capturedRelation: VersionRelation? = null
            val callback =
                ResolveCallback(
                    updateVersionRelation = { capturedRelation = it },
                )

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, callback))

            assertEquals(SyncState.CONNECTED, captured.captured.connectState)
            assertEquals(VersionRelation.EQUAL_TO, capturedRelation)
        }

    @Test
    fun resolveExtension_disconnected_wsNotConnected_invokesMarkPollFailure() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createExtensionSyncRuntimeInfo(connectState = SyncState.DISCONNECTED)

            deps.stubDbRead(syncRuntimeInfo)
            coEvery { deps.wsSessionManager.probe(syncRuntimeInfo.appInstanceId) } returns false

            var failureCalls = 0
            val callback =
                ResolveCallback(
                    updateVersionRelation = {},
                    markPollFailure = { failureCalls++ },
                )

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, callback))

            assertEquals(1, failureCalls)
            coVerify(exactly = 0) { deps.syncRuntimeInfoDao.updateConnectInfo(any()) }
        }

    @Test
    fun resolveExtension_unexpectedState_noOp() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createExtensionSyncRuntimeInfo(connectState = SyncState.UNVERIFIED)

            deps.stubDbRead(syncRuntimeInfo)

            var failureCalls = 0
            val callback =
                ResolveCallback(
                    updateVersionRelation = {},
                    markPollFailure = { failureCalls++ },
                )

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, callback))

            assertEquals(0, failureCalls)
            coVerify(exactly = 0) { deps.syncRuntimeInfoDao.updateConnectInfo(any()) }
            coVerify(exactly = 0) { deps.wsSessionManager.probe(any()) }
        }

    @Test
    fun showPairingCode_completesAfterRemoteRequestIsProcessed() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createUnverifiedSyncRuntimeInfo()
            val event = SyncEvent.ShowPairingCode(syncRuntimeInfo)
            deps.stubDbRead(syncRuntimeInfo)
            coEvery {
                deps.syncDeviceManager.showPairingCode(syncRuntimeInfo)
            } returns ShowPairingCodeResult.SHOWN

            resolver.emitEvent(event)

            coVerify(exactly = 1) { deps.syncDeviceManager.showPairingCode(syncRuntimeInfo) }
            assertEquals(ShowPairingCodeResult.SHOWN, event.completionSignal.await())
        }

    @Test
    fun showPairingCode_reportsNotAcceptingWhenRemoteWindowWasNotOpened() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createUnverifiedSyncRuntimeInfo()
            val event = SyncEvent.ShowPairingCode(syncRuntimeInfo)
            deps.stubDbRead(syncRuntimeInfo)
            coEvery {
                deps.syncDeviceManager.showPairingCode(syncRuntimeInfo)
            } returns ShowPairingCodeResult.NOT_ACCEPTING

            resolver.emitEvent(event)

            assertEquals(ShowPairingCodeResult.NOT_ACCEPTING, event.completionSignal.await())
        }

    @Test
    fun showPairingCode_resolverCancellationCompletesUnavailableWithoutCancellingCaller() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createUnverifiedSyncRuntimeInfo()
            val event = SyncEvent.ShowPairingCode(syncRuntimeInfo)
            deps.stubDbRead(syncRuntimeInfo)
            coEvery {
                deps.syncDeviceManager.showPairingCode(syncRuntimeInfo)
            } throws CancellationException("resolver cancelled")

            assertFailsWith<CancellationException> {
                resolver.emitEvent(event)
            }

            assertEquals(ShowPairingCodeResult.UNAVAILABLE, event.completionSignal.await())
        }

    @Test
    fun showPairingCode_reportsIncompleteWhenPeerRecordDisappears() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo = createUnverifiedSyncRuntimeInfo()
            val event = SyncEvent.ShowPairingCode(syncRuntimeInfo)
            coEvery {
                deps.syncRuntimeInfoDao.getSyncRuntimeInfo(syncRuntimeInfo.appInstanceId)
            } returns null

            resolver.emitEvent(event)

            coVerify(exactly = 0) { deps.syncDeviceManager.showPairingCode(any()) }
            assertEquals(ShowPairingCodeResult.UNAVAILABLE, event.completionSignal.await())
        }

    @Test
    fun discoverReachableHost_prefersHostnameCandidateAheadOfNewerIp() =
        runTest {
            val deps = TestDeps()
            val resolver = deps.createResolver()
            val syncRuntimeInfo =
                createSyncRuntimeInfo(
                    connectState = SyncState.DISCONNECTED,
                    connectHostAddress = null,
                    hostInfoList =
                        listOf(
                            HostInfo(24, "192.168.1.50", lastSeen = 200L),
                            HostInfo(32, "myhost.local", lastSeen = 100L),
                        ),
                )

            deps.stubDbRead(syncRuntimeInfo)
            coEvery {
                deps.telnetHelper.telnet("myhost.local", syncRuntimeInfo.port, TelnetHelper.FAST_TIMEOUT)
            } returns TelnetResult(VersionRelation.EQUAL_TO, syncRuntimeInfo.appInstanceId)
            coEvery { deps.secureStore.existCryptPublicKey(syncRuntimeInfo.appInstanceId) } returns false
            val captured = mutableListOf<SyncRuntimeInfo>()
            coEvery {
                deps.syncRuntimeInfoDao.updateConnectInfo(capture(captured))
            } returns syncRuntimeInfo.appInstanceId

            resolver.emitEvent(SyncEvent.Resolve(syncRuntimeInfo, createTestCallback()))

            coVerify(atLeast = 1) {
                deps.telnetHelper.telnet("myhost.local", syncRuntimeInfo.port, TelnetHelper.FAST_TIMEOUT)
            }
            coVerify(exactly = 0) {
                deps.telnetHelper.telnet("192.168.1.50", any(), any())
            }
            assertEquals("myhost.local", captured.last().connectHostAddress)
        }

    private fun extensionPlatform(): Platform =
        Platform(
            name = Platform.CHROME_EXTENSION,
            arch = "any",
            bitMode = 64,
            version = "1.0.0",
        )

    private fun createExtensionSyncRuntimeInfo(
        appInstanceId: String = "chrome-ext-1",
        connectState: Int = SyncState.CONNECTED,
    ): SyncRuntimeInfo =
        createSyncRuntimeInfo(
            appInstanceId = appInstanceId,
            platform = extensionPlatform(),
            connectState = connectState,
        )

    private fun createTestCallback(): ResolveCallback =
        ResolveCallback(
            updateVersionRelation = {},
            onComplete = {},
        )

    private fun createKeyExchangeResponse(remoteKey: ByteArray): KeyExchangeResponse =
        KeyExchangeResponse(
            signPublicKey = byteArrayOf(7, 8, 9),
            cryptPublicKey = remoteKey,
            timestamp = 1L,
            signature = byteArrayOf(10, 11, 12),
        )
}
