package com.crosspaste.sync

import com.crosspaste.app.AppControl
import com.crosspaste.app.AppInfo
import com.crosspaste.config.AppConfig
import com.crosspaste.config.CommonConfigManager
import com.crosspaste.db.paste.PasteDao
import com.crosspaste.db.secure.MemorySecureIO
import com.crosspaste.db.sync.HostInfo
import com.crosspaste.db.sync.SyncRuntimeInfoDao
import com.crosspaste.db.sync.SyncState
import com.crosspaste.db.task.PasteTask
import com.crosspaste.db.task.PasteTaskExtraInfo
import com.crosspaste.db.task.SyncExtraInfo
import com.crosspaste.db.task.TaskType
import com.crosspaste.net.DesktopPasteServer
import com.crosspaste.net.DesktopServerFactory
import com.crosspaste.net.NetworkInterfaceInfo
import com.crosspaste.net.NetworkInterfaceService
import com.crosspaste.net.PasteClient
import com.crosspaste.net.ServerModule
import com.crosspaste.net.VersionRelation
import com.crosspaste.net.clientapi.PasteClientApi
import com.crosspaste.net.exception.DesktopExceptionHandler
import com.crosspaste.net.plugin.ClientDecryptPlugin
import com.crosspaste.net.plugin.ClientEncryptPlugin
import com.crosspaste.net.routing.SyncRoutingApi
import com.crosspaste.net.routing.wsRouting
import com.crosspaste.net.ws.WsClientConnector
import com.crosspaste.net.ws.WsMessageHandler
import com.crosspaste.net.ws.WsMessageType
import com.crosspaste.net.ws.WsSessionManager
import com.crosspaste.paste.CacheManager
import com.crosspaste.paste.PasteCollection
import com.crosspaste.paste.PasteData
import com.crosspaste.paste.PasteState
import com.crosspaste.paste.PasteboardService
import com.crosspaste.paste.item.CreatePasteItemHelper.createTextPasteItem
import com.crosspaste.path.UserDataPathProvider
import com.crosspaste.platform.Platform
import com.crosspaste.secure.GeneralSecureStore
import com.crosspaste.secure.SecureKeyPairSerializer
import com.crosspaste.sync.SyncTestFixtures.createSyncRuntimeInfo
import com.crosspaste.task.SuccessPasteTaskResult
import com.crosspaste.task.SyncPasteTaskExecutor
import com.crosspaste.test.IntegrationTest
import com.crosspaste.utils.CryptographyUtils
import com.crosspaste.utils.getJsonUtils
import io.ktor.client.HttpClient
import io.ktor.client.engine.cio.CIO
import io.ktor.client.plugins.websocket.WebSockets
import io.ktor.server.application.Application
import io.ktor.server.application.install
import io.ktor.server.routing.routing
import io.mockk.coEvery
import io.mockk.coVerify
import io.mockk.every
import io.mockk.mockk
import io.mockk.spyk
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlin.test.Test
import kotlin.test.assertTrue
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.seconds

/**
 * End-to-end proof of the reverse channel on loopback: the initiator (client) can dial the
 * responder (server), but the responder cannot dial the initiator back (simulated asymmetric
 * firewall by pointing the initiator's stored HTTP address at a closed port). The responder
 * must still mark the initiator CONNECTED via the inbound WebSocket and deliver a paste back
 * over that same connection.
 */
@IntegrationTest
class ReverseChannelIntegrationTest {

    @Test
    fun `responder syncs back over initiator inbound websocket when it cannot dial back`() =
        runBlocking {
            val serializer = SecureKeyPairSerializer()
            val serverKeys = CryptographyUtils.generateSecureKeyPair() // responder B
            val clientKeys = CryptographyUtils.generateSecureKeyPair() // initiator A
            val serverStore = GeneralSecureStore(serverKeys, serializer, MemorySecureIO())
            val clientStore = GeneralSecureStore(clientKeys, serializer, MemorySecureIO())
            val serverInfo = appInfo("reverse-server")
            val clientInfo = appInfo("reverse-client")
            serverStore.saveCryptPublicKey(
                clientInfo.appInstanceId,
                serializer.encodeCryptPublicKey(clientKeys.cryptKeyPair.publicKey),
            )
            clientStore.saveCryptPublicKey(
                serverInfo.appInstanceId,
                serializer.encodeCryptPublicKey(serverKeys.cryptKeyPair.publicKey),
            )

            val serverSessions = WsSessionManager()
            val clientSessions = WsSessionManager()

            // Initiator A: real handler so it ACKs heartbeats and ingests + ACKs reverse pastes.
            val clientHandler =
                spyk(
                    WsMessageHandler(
                        lazyAppControl =
                            lazy {
                                mockk<AppControl>(relaxed = true) {
                                    coEvery { isReceiveEnabled() } returns
                                        true
                                }
                            },
                        lazyCacheManager = lazy { mockk<CacheManager>(relaxed = true) },
                        lazyPasteDao = lazy { mockk<PasteDao>(relaxed = true) },
                        lazyPasteboardService =
                            lazy {
                                mockk<PasteboardService>(relaxed = true) {
                                    coEvery { tryWriteRemotePasteboard(any(), any()) } returns Result.success(Unit)
                                }
                            },
                        lazySyncRoutingApi =
                            lazy {
                                mockk<SyncRoutingApi>(relaxed = true) {
                                    every { getSyncHandler(any()) } returns
                                        mockk<SyncHandler>(relaxed = true) {
                                            every { currentSyncRuntimeInfo } returns
                                                createSyncRuntimeInfo(allowReceive = true)
                                        }
                                }
                            },
                        secureStore = clientStore,
                        userDataPathProvider = mockk<UserDataPathProvider>(relaxed = true),
                        wsSessionManager = clientSessions,
                    ),
                )
            // Responder B: real handler so it completes pending requests (heartbeat / paste ACKs).
            val serverHandler =
                WsMessageHandler(
                    lazyAppControl = lazy { mockk<AppControl>(relaxed = true) },
                    lazyCacheManager = lazy { mockk<CacheManager>(relaxed = true) },
                    lazyPasteDao = lazy { mockk<PasteDao>(relaxed = true) },
                    lazyPasteboardService = lazy { mockk<PasteboardService>(relaxed = true) },
                    lazySyncRoutingApi = lazy { mockk<SyncRoutingApi>(relaxed = true) },
                    secureStore = serverStore,
                    userDataPathProvider = mockk<UserDataPathProvider>(relaxed = true),
                    wsSessionManager = serverSessions,
                )

            val server =
                DesktopPasteServer(
                    com.crosspaste.config.TestReadWritePort(),
                    DesktopExceptionHandler(),
                    DesktopServerFactory(),
                    WsServerModule(serverInfo, serverStore, serverSessions, serverHandler),
                )
            val httpClient = HttpClient(CIO) { install(WebSockets) }
            val connector =
                WsClientConnector(
                    appInfo = clientInfo,
                    client = httpClient,
                    secureStore = clientStore,
                    wsSessionManager = clientSessions,
                    wsMessageHandler = clientHandler,
                )

            val closedPort = java.net.ServerSocket(0).use { it.localPort }
            val responderConfigManager =
                mockk<CommonConfigManager>(relaxed = true) {
                    val appConfig =
                        mockk<AppConfig>(relaxed = true) {
                            every { enableSyncText } returns true
                        }
                    every { config } returns kotlinx.coroutines.flow.MutableStateFlow(appConfig)
                    every { getCurrentConfig() } returns appConfig
                }
            val responderPasteClient =
                PasteClient(
                    appInfo = serverInfo,
                    clientEncryptPlugin = ClientEncryptPlugin(serverStore),
                    clientDecryptPlugin = ClientDecryptPlugin(serverStore),
                )
            val realPasteClientApi = PasteClientApi(responderPasteClient, responderConfigManager)

            try {
                server.start()
                // A dials B (allowed direction). B never dials A (firewalled).
                connector.connectAsync("127.0.0.1", server.port(), serverInfo.appInstanceId)
                withTimeout(5.seconds) {
                    while (!clientSessions.isConnected(serverInfo.appInstanceId) ||
                        !serverSessions.isConnected(clientInfo.appInstanceId)
                    ) {
                        delay(10.milliseconds)
                    }
                }

                // --- Responder resolver: inbound WS must mark A CONNECTED without dialing back.
                val captured = mutableListOf<com.crosspaste.db.sync.SyncRuntimeInfo>()
                val dao = mockk<SyncRuntimeInfoDao>(relaxed = true)
                coEvery { dao.updateConnectInfo(capture(captured)) } returns clientInfo.appInstanceId
                val telnet =
                    mockk<com.crosspaste.net.TelnetHelper>(relaxed = true) {
                        coEvery { telnet(any(), any(), any()) } returns null
                        coEvery { switchHost(any(), any(), any(), any()) } returns null
                    }
                val resolver =
                    SyncResolver(
                        appInfo = serverInfo,
                        localPlatform = mockk<Platform>(relaxed = true) { every { isDesktop() } returns true },
                        lazyPasteBonjourService = lazy { mockk(relaxed = true) },
                        networkInterfaceService =
                            mockk<NetworkInterfaceService>(relaxed = true) {
                                every { getCurrentUseNetworkInterfaces() } returns
                                    listOf(NetworkInterfaceInfo("en0", 24, "127.0.0.1"))
                            },
                        pendingExchangeLedger = PendingExchangeLedger(),
                        ratingPromptManager = mockk(relaxed = true),
                        secureKeyPairSerializer = serializer,
                        secureStore = serverStore,
                        syncClientApi = mockk(relaxed = true),
                        syncDeviceManager = mockk(relaxed = true),
                        syncInfoFactory = mockk(relaxed = true),
                        syncRuntimeInfoDao = dao,
                        telnetHelper = telnet,
                        tokenCache = mockk(relaxed = true),
                        wsClientConnector = mockk(relaxed = true),
                        wsSessionManager = serverSessions,
                    )
                // A's stored HTTP address is a CLOSED port: B cannot dial A back.
                val aRow =
                    createSyncRuntimeInfo(
                        appInstanceId = clientInfo.appInstanceId,
                        connectState = SyncState.DISCONNECTED,
                        connectHostAddress = "127.0.0.1",
                        port = closedPort,
                        hostInfoList = listOf(HostInfo(32, "127.0.0.1")),
                    )
                coEvery { dao.getSyncRuntimeInfo(clientInfo.appInstanceId) } returns aRow
                resolver.emitEvent(
                    SyncEvent.Resolve(aRow, ResolveCallback(updateVersionRelation = {}, onComplete = {})),
                )
                assertTrue(captured.any { it.connectState == SyncState.CONNECTED }, "inbound WS should mark CONNECTED")

                // --- Responder executor: real HTTP POST to A's closed port throws ConnectException;
                // must catch it and fall back to the authenticated inbound WebSocket.
                val pasteItem = createTextPasteItem(identifiers = listOf("text"), text = "reverse-channel-e2e")
                val pasteData =
                    PasteData(
                        appInstanceId = serverInfo.appInstanceId,
                        pasteAppearItem = pasteItem,
                        pasteCollection = PasteCollection(listOf()),
                        pasteType = pasteItem.getPasteType().type,
                        source = null,
                        size = pasteItem.size,
                        hash = pasteItem.hash,
                        pasteState = PasteState.LOADED,
                        createTime = 0L,
                    )
                val aHandler =
                    mockk<SyncHandler>(relaxed = true) {
                        every { currentSyncRuntimeInfo } returns
                            createSyncRuntimeInfo(
                                appInstanceId = clientInfo.appInstanceId,
                                connectState = SyncState.CONNECTED,
                                connectHostAddress = "127.0.0.1",
                                port = closedPort,
                            )
                        every { currentVersionRelation } returns VersionRelation.EQUAL_TO
                        coEvery { getConnectHostAddress() } returns "127.0.0.1"
                    }
                val executor =
                    SyncPasteTaskExecutor(
                        appControl = mockk<AppControl>(relaxed = true) { coEvery { isSendEnabled() } returns true },
                        appInfo = serverInfo,
                        configManager = responderConfigManager,
                        pasteDao =
                            mockk<PasteDao>(relaxed = true) {
                                coEvery { getNoDeletePasteData(any()) } returns
                                    pasteData
                            },
                        pasteClientApi = realPasteClientApi,
                        secureStore = serverStore,
                        syncManager =
                            mockk<SyncManager>(relaxed = true) {
                                every { getSyncHandlers() } returns
                                    mapOf(clientInfo.appInstanceId to aHandler)
                            },
                        wsSessionManager = serverSessions,
                    )
                val extraInfo = SyncExtraInfo(appInstanceId = serverInfo.appInstanceId)
                val task =
                    PasteTask(
                        taskId = 1L,
                        pasteDataId = 1L,
                        taskType = TaskType.SYNC_PASTE_TASK,
                        createTime = System.currentTimeMillis(),
                        modifyTime = System.currentTimeMillis(),
                        extraInfo = getJsonUtils().JSON.encodeToString(extraInfo as PasteTaskExtraInfo),
                    )
                val result = executor.doExecuteTask(task)
                assertTrue(result is SuccessPasteTaskResult, "reverse-channel WS send should succeed, got $result")
                coVerify(timeout = 5_000) {
                    clientHandler.handleMessage(
                        serverInfo.appInstanceId,
                        match { it.type == WsMessageType.PASTE_PUSH },
                    )
                }
            } finally {
                clientSessions.closeAll()
                serverSessions.closeAll()
                responderPasteClient.close()
                httpClient.close()
                server.stop()
            }
        }

    private fun appInfo(id: String): AppInfo =
        AppInfo(appInstanceId = id, appVersion = "test", appRevision = "test", userName = id, pairingVersion = null)
}

private class WsServerModule(
    private val appInfo: AppInfo,
    private val secureStore: com.crosspaste.secure.SecureStore,
    private val sessionManager: WsSessionManager,
    private val messageHandler: WsMessageHandler,
) : ServerModule {
    override fun installModules(): Application.() -> Unit =
        {
            install(io.ktor.server.websocket.WebSockets) {
                maxFrameSize = com.crosspaste.net.ws.WS_MAX_FRAME_SIZE
            }
            routing {
                wsRouting(appInfo, secureStore, sessionManager, messageHandler)
            }
        }
}
