package com.crosspaste.net.routing

import com.crosspaste.app.AppControl
import com.crosspaste.app.AppInfo
import com.crosspaste.config.TestAppConfig
import com.crosspaste.config.TestConfigManager
import com.crosspaste.db.secure.MemorySecureIO
import com.crosspaste.dto.pull.PullFileRequest
import com.crosspaste.exception.StandardErrorCode
import com.crosspaste.net.PasteClient
import com.crosspaste.net.clientapi.FailResponse
import com.crosspaste.net.clientapi.PullClientApi
import com.crosspaste.net.clientapi.SuccessResult
import com.crosspaste.net.plugin.ClientDecryptPlugin
import com.crosspaste.net.plugin.ClientEncryptPlugin
import com.crosspaste.net.plugin.ServerDecryptionPluginFactory
import com.crosspaste.net.plugin.ServerEncryptPluginFactory
import com.crosspaste.paste.CacheManager
import com.crosspaste.paste.PasteCollection
import com.crosspaste.paste.PasteData
import com.crosspaste.paste.PasteState
import com.crosspaste.paste.PasteType
import com.crosspaste.paste.item.CreatePasteItemHelper.createFilesPasteItem
import com.crosspaste.presist.FileChunk
import com.crosspaste.presist.FilesChunk
import com.crosspaste.presist.FilesIndex
import com.crosspaste.secure.GeneralSecureStore
import com.crosspaste.secure.SecureKeyPairSerializer
import com.crosspaste.sync.PullTestStore
import com.crosspaste.sync.SyncHandler
import com.crosspaste.sync.SyncTestFixtures
import com.crosspaste.sync.pullTestPaste
import com.crosspaste.utils.CryptographyUtils
import com.crosspaste.utils.HEADER_APP_INSTANCE_ID
import com.crosspaste.utils.HEADER_TARGET_APP_INSTANCE_ID
import com.crosspaste.utils.getJsonUtils
import io.ktor.client.request.get
import io.ktor.client.request.header
import io.ktor.client.request.post
import io.ktor.client.request.setBody
import io.ktor.client.statement.bodyAsChannel
import io.ktor.client.statement.bodyAsText
import io.ktor.http.ContentType
import io.ktor.http.HeadersBuilder
import io.ktor.http.HttpStatusCode
import io.ktor.http.URLBuilder
import io.ktor.http.URLProtocol
import io.ktor.http.contentType
import io.ktor.serialization.kotlinx.json.json
import io.ktor.server.application.install
import io.ktor.server.plugins.contentnegotiation.ContentNegotiation
import io.ktor.server.response.header
import io.ktor.server.response.respondBytes
import io.ktor.server.routing.get
import io.ktor.server.routing.routing
import io.ktor.server.testing.testApplication
import io.ktor.util.reflect.TypeInfo
import io.ktor.utils.io.ByteReadChannel
import io.ktor.utils.io.readRemaining
import io.mockk.coEvery
import io.mockk.every
import io.mockk.mockk
import kotlinx.io.readByteArray
import kotlinx.serialization.builtins.ListSerializer
import okio.Path.Companion.toOkioPath
import java.nio.file.Files
import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
import kotlin.test.assertIs
import kotlin.test.assertTrue

class PullRoutingTest {

    private val json = getJsonUtils().JSON
    private val pasteDataListSerializer = ListSerializer(PasteData.serializer())

    @Test
    fun `paste batch limit defaults and stays within protocol bounds`() {
        assertEquals(10L, normalizePasteBatchLimit(null))
        assertEquals(10L, normalizePasteBatchLimit("invalid"))
        assertEquals(1L, normalizePasteBatchLimit("-1"))
        assertEquals(1L, normalizePasteBatchLimit("0"))
        assertEquals(1L, normalizePasteBatchLimit("1"))
        assertEquals(50L, normalizePasteBatchLimit("50"))
        assertEquals(50L, normalizePasteBatchLimit("51"))
    }

    @Test
    fun `paste batch keeps newest prefix within encoded byte limit`() {
        val pastes = listOf(pasteData("first"), pasteData("second"), pasteData("third"))
        val firstTwoSize = encodedSize(pastes.take(2))

        val batch = pastes.encodeJsonArrayWithinLimit(firstTwoSize)

        assertEquals(2, batch.count)
        assertEquals(listOf("first", "second"), decodeSources(batch))
        assertEquals(
            firstTwoSize,
            batch.json
                .encodeToByteArray()
                .size
                .toLong(),
        )
    }

    @Test
    fun `paste batch does not skip oversized middle item`() {
        val pastes = listOf(pasteData("first"), pasteData("x".repeat(100)), pasteData("third"))
        val firstSize = encodedSize(pastes.take(1))

        val batch = pastes.encodeJsonArrayWithinLimit(firstSize)

        assertEquals(listOf("first"), decodeSources(batch))
    }

    @Test
    fun `paste batch keeps one item when it exceeds batch limit`() {
        val first = pasteData("x".repeat(100))

        val batch = listOf(first, pasteData("second")).encodeJsonArrayWithinLimit(2)

        assertEquals(listOf(first.source), decodeSources(batch))
        assertTrue(batch.json.encodeToByteArray().size > 2)
    }

    @Test
    fun `paste batch leaves out types and file sizes this device does not sync`() {
        val appControl = mockk<AppControl>()
        every { appControl.isFileSizeSyncEnabled(any()) } answers { firstArg<Long>() <= 100L }
        val text = pasteData("text")
        val url = pasteData("url").copy(pasteType = PasteType.URL_TYPE.type)
        val smallFile = filePasteData("small", fileSize = 100L)
        val largeFile = filePasteData("large", fileSize = 101L)

        val allowed =
            listOf(text, url, smallFile, largeFile)
                .filterSyncAllowed(appControl, TestAppConfig(enableSyncUrl = false))

        assertEquals(listOf("text", "small"), allowed.map { it.source })
    }

    @Test
    fun `pull routes reject unencrypted requests when enableEncryptSync is enabled`() =
        testApplication {
            val store = PullTestStore()
            store.dao.createPasteData(pullTestPaste(1L, 1L), PasteState.LOADED)
            val handler = mockk<SyncHandler>()
            every { handler.currentSyncRuntimeInfo } returns
                SyncTestFixtures.createSyncRuntimeInfo(appInstanceId = "caller").copy(allowSend = true)
            val sync = mockk<SyncRoutingApi>()
            every { sync.getSyncHandler("caller") } returns handler
            val control = mockk<AppControl>()
            every { control.isFileSizeSyncEnabled(any()) } returns true
            val cacheManager = mockk<CacheManager>()
            coEvery { cacheManager.getFilesIndex(any()) } returns null

            application {
                install(ContentNegotiation) { json(json) }
                routing {
                    pullRouting(
                        control,
                        AppInfo("peer", "1", "1", "test"),
                        cacheManager,
                        TestConfigManager(TestAppConfig(enableEncryptSync = true)),
                        store.dao,
                        sync,
                        mockk(),
                    )
                }
            }

            fun assertDecryptFail(
                status: HttpStatusCode,
                body: String,
            ) {
                assertEquals(HttpStatusCode.BadRequest, status)
                assertEquals(
                    StandardErrorCode.DECRYPT_FAIL.toErrorCode().code,
                    json.decodeFromString<FailResponse>(body).errorCode,
                )
            }

            val batchUnencrypted =
                client.get("/pull/pasteBatch") {
                    header(HEADER_APP_INSTANCE_ID, "caller")
                    header(HEADER_TARGET_APP_INSTANCE_ID, "peer")
                }
            assertDecryptFail(batchUnencrypted.status, batchUnencrypted.bodyAsText())

            val batchByIdUnencrypted =
                client.get("/pull/pasteBatchById?afterId=0") {
                    header(HEADER_APP_INSTANCE_ID, "caller")
                    header(HEADER_TARGET_APP_INSTANCE_ID, "peer")
                }
            assertDecryptFail(batchByIdUnencrypted.status, batchByIdUnencrypted.bodyAsText())

            val latestUnencrypted =
                client.get("/pull/paste") {
                    header(HEADER_APP_INSTANCE_ID, "caller")
                    header(HEADER_TARGET_APP_INSTANCE_ID, "peer")
                }
            assertDecryptFail(latestUnencrypted.status, latestUnencrypted.bodyAsText())

            val fileUnencrypted =
                client.post("/pull/file") {
                    header(HEADER_APP_INSTANCE_ID, "caller")
                    header(HEADER_TARGET_APP_INSTANCE_ID, "peer")
                    contentType(ContentType.Application.Json)
                    setBody(json.encodeToString(PullFileRequest.serializer(), PullFileRequest(id = 1L, chunkIndex = 0)))
                }
            assertDecryptFail(fileUnencrypted.status, fileUnencrypted.bodyAsText())

            val batchEncrypted =
                client.get("/pull/pasteBatch") {
                    header(HEADER_APP_INSTANCE_ID, "caller")
                    header(HEADER_TARGET_APP_INSTANCE_ID, "peer")
                    header("secure", "1")
                }
            assertEquals(HttpStatusCode.OK, batchEncrypted.status)
            assertEquals(1, json.decodeFromString(pasteDataListSerializer, batchEncrypted.bodyAsText()).size)
        }

    @Test
    fun `pull client transparently retries with encryption and caches peer requirement when only source enables it`() =
        testApplication {
            val serializer = SecureKeyPairSerializer()
            val serverKeys = CryptographyUtils.generateSecureKeyPair()
            val clientKeys = CryptographyUtils.generateSecureKeyPair()
            val serverStore = GeneralSecureStore(serverKeys, serializer, MemorySecureIO())
            val clientStore = GeneralSecureStore(clientKeys, serializer, MemorySecureIO())
            serverStore.saveCryptPublicKey("caller", clientKeys.getCryptPublicKeyBytes(serializer))
            clientStore.saveCryptPublicKey("peer", serverKeys.getCryptPublicKeyBytes(serializer))

            val store = PullTestStore()
            val pasteId = store.dao.createPasteData(pullTestPaste(1L, 1L), PasteState.LOADED)
            val filePayload = "encrypted-file-chunk-payload".encodeToByteArray()
            val tempFile = Files.createTempFile("pull-encrypt-test-", ".bin")
            Files.write(tempFile, filePayload)

            try {
                val filesIndex =
                    mockk<FilesIndex>().also {
                        every { it.getChunk(0) } returns
                            FilesChunk(
                                listOf(
                                    FileChunk(
                                        offset = 0L,
                                        size = filePayload.size.toLong(),
                                        path = tempFile.toOkioPath(),
                                    ),
                                ),
                            )
                    }
                val cacheManager =
                    mockk<CacheManager>().also {
                        coEvery { it.getFilesIndex(pasteId) } returns filesIndex
                    }
                val handler = mockk<SyncHandler>()
                every { handler.currentSyncRuntimeInfo } returns
                    SyncTestFixtures.createSyncRuntimeInfo(appInstanceId = "caller").copy(allowSend = true)
                val sync = mockk<SyncRoutingApi>()
                every { sync.getSyncHandler("caller") } returns handler
                val control = mockk<AppControl>()
                every { control.isFileSizeSyncEnabled(any()) } returns true

                application {
                    install(ContentNegotiation) { json(json) }
                    install(ServerEncryptPluginFactory(serverStore).createPlugin())
                    install(ServerDecryptionPluginFactory(serverStore).createPlugin())
                    routing {
                        pullRouting(
                            control,
                            AppInfo("peer", "1", "1", "test"),
                            cacheManager,
                            TestConfigManager(TestAppConfig(enableEncryptSync = true)),
                            store.dao,
                            sync,
                            mockk(),
                        )
                    }
                }

                val encryptedClient =
                    createClient {
                        install(io.ktor.client.plugins.contentnegotiation.ContentNegotiation) { json(json) }
                        install(ClientEncryptPlugin(clientStore))
                        install(ClientDecryptPlugin(clientStore))
                    }

                var getRequests = 0
                var postRequests = 0
                val observedResponseSecureHeaders = mutableListOf<String?>()
                val transport = mockk<PasteClient>()
                coEvery { transport.get(any(), any(), any()) } coAnswers {
                    getRequests++
                    val headers = secondArg<HeadersBuilder.() -> Unit>()
                    val url = URLBuilder().apply(thirdArg<URLBuilder.() -> Unit>()).build()
                    encryptedClient
                        .get(url.toString()) {
                            header(HEADER_APP_INSTANCE_ID, "caller")
                            this.headers.apply(headers)
                        }.also { response ->
                            if (response.status == HttpStatusCode.OK) {
                                observedResponseSecureHeaders.add(response.headers["secure"])
                            }
                        }
                }
                coEvery { transport.post<Any>(any(), any(), any(), any(), any()) } coAnswers {
                    postRequests++
                    val message = firstArg<Any>()
                    val messageType = secondArg<TypeInfo>()
                    val headers = arg<HeadersBuilder.() -> Unit>(3)
                    val url = URLBuilder().apply(arg<URLBuilder.() -> Unit>(4)).build()
                    encryptedClient
                        .post(url.toString()) {
                            header(HEADER_APP_INSTANCE_ID, "caller")
                            this.headers.apply(headers)
                            contentType(ContentType.Application.Json)
                            setBody(message, messageType)
                        }.also { response ->
                            if (response.status == HttpStatusCode.OK) {
                                observedResponseSecureHeaders.add(response.headers["secure"])
                            }
                        }
                }

                val localhostUrl: URLBuilder.() -> Unit = {
                    protocol = URLProtocol.HTTP
                    host = "localhost"
                }

                // Caller has enableEncryptSync = false while source has enableEncryptSync = true.
                val callerConfig = TestConfigManager(TestAppConfig(enableEncryptSync = false))
                val pullApi = PullClientApi(transport, callerConfig, mockk(relaxed = true))

                // First call probes plaintext -> receives DECRYPT_FAIL -> retries encrypted.
                val batchResult = pullApi.pullPasteBatch("peer", null, 10, localhostUrl)
                assertIs<SuccessResult>(batchResult)
                assertEquals(listOf(pasteId), batchResult.getResult<List<PasteData>>().map { it.id })
                assertEquals(2, getRequests)

                // Subsequent calls for the same peer reuse the cached encryption requirement (1 request each).
                val byIdResult = pullApi.pullPasteBatchById("peer", 0L, 10, localhostUrl)
                assertIs<SuccessResult>(byIdResult)
                assertEquals(listOf(pasteId), byIdResult.getResult<List<PasteData>>().map { it.id })
                assertEquals(3, getRequests)

                val latestResult = pullApi.pullLatestPaste("peer", localhostUrl)
                assertIs<SuccessResult>(latestResult)
                assertEquals(pasteId, latestResult.getResult<PasteData>().id)
                assertEquals(4, getRequests)

                // A fresh PullClientApi also transparently retries POST /pull/file with encrypted body & chunked response.
                val coldFileApi = PullClientApi(transport, callerConfig, mockk(relaxed = true))
                val fileResult = coldFileApi.pullFile(PullFileRequest(pasteId, 0), "peer", localhostUrl)
                assertIs<SuccessResult>(fileResult)
                val pulledBytes = fileResult.getResult<ByteReadChannel>().readRemaining().readByteArray()
                assertContentEquals(filePayload, pulledBytes)
                assertEquals(2, postRequests)

                // Second chunk pull on the same peer skips the plaintext probe.
                val secondFileResult = coldFileApi.pullFile(PullFileRequest(pasteId, 0), "peer", localhostUrl)
                assertIs<SuccessResult>(secondFileResult)
                assertContentEquals(
                    filePayload,
                    secondFileResult.getResult<ByteReadChannel>().readRemaining().readByteArray(),
                )
                assertEquals(3, postRequests)

                // Every encrypted response carried the self-describing response header.
                assertTrue(observedResponseSecureHeaders.isNotEmpty())
                assertTrue(observedResponseSecureHeaders.all { it == "1" })
            } finally {
                Files.deleteIfExists(tempFile)
            }
        }

    @Test
    fun `client decrypts response from response secure header even when request omits secure header`() =
        testApplication {
            val serializer = SecureKeyPairSerializer()
            val serverKeys = CryptographyUtils.generateSecureKeyPair()
            val clientKeys = CryptographyUtils.generateSecureKeyPair()
            val serverStore = GeneralSecureStore(serverKeys, serializer, MemorySecureIO())
            val clientStore = GeneralSecureStore(clientKeys, serializer, MemorySecureIO())
            serverStore.saveCryptPublicKey("caller", clientKeys.getCryptPublicKeyBytes(serializer))
            clientStore.saveCryptPublicKey("peer", serverKeys.getCryptPublicKeyBytes(serializer))

            val jsonPlaintext = """{"ok":true}"""
            val binaryPlaintext = "chunk-bytes-decrypted-via-response-header".encodeToByteArray()

            application {
                routing {
                    get("/test/encrypted-json") {
                        val encrypted =
                            serverStore
                                .getMessageProcessor("caller")
                                .encrypt(jsonPlaintext.encodeToByteArray())
                        call.response.header("secure", "1")
                        call.respondBytes(encrypted, ContentType.Application.Json, HttpStatusCode.OK)
                    }
                    get("/test/encrypted-binary") {
                        val encryptedChunk = serverStore.getMessageProcessor("caller").encrypt(binaryPlaintext)
                        val framed =
                            java.io.ByteArrayOutputStream().use { out ->
                                java.io.DataOutputStream(out).use { dataOut ->
                                    dataOut.writeInt(encryptedChunk.size)
                                    dataOut.write(encryptedChunk)
                                }
                                out.toByteArray()
                            }
                        call.response.header("secure", "1")
                        call.respondBytes(framed, ContentType.Application.OctetStream, HttpStatusCode.OK)
                    }
                }
            }

            val decryptingClient =
                createClient {
                    install(ClientDecryptPlugin(clientStore))
                }

            val jsonResponse =
                decryptingClient.get("/test/encrypted-json") {
                    header(HEADER_TARGET_APP_INSTANCE_ID, "peer")
                }
            assertEquals(HttpStatusCode.OK, jsonResponse.status)
            assertEquals("1", jsonResponse.headers["secure"])
            assertEquals(jsonPlaintext, jsonResponse.bodyAsText())

            val binaryResponse =
                decryptingClient.get("/test/encrypted-binary") {
                    header(HEADER_TARGET_APP_INSTANCE_ID, "peer")
                }
            assertEquals(HttpStatusCode.OK, binaryResponse.status)
            assertEquals("1", binaryResponse.headers["secure"])
            assertContentEquals(
                binaryPlaintext,
                binaryResponse.bodyAsChannel().readRemaining().readByteArray(),
            )
        }

    private fun filePasteData(
        source: String,
        fileSize: Long,
    ): PasteData {
        val item =
            createFilesPasteItem(relativePathList = emptyList(), fileInfoTreeMap = emptyMap())
                .copy(size = fileSize)
        return pasteData(source).copy(
            pasteAppearItem = item,
            pasteType = PasteType.FILE_TYPE.type,
            size = fileSize,
        )
    }

    private fun encodedSize(pasteData: List<PasteData>): Long =
        json
            .encodeToString(pasteDataListSerializer, pasteData)
            .encodeToByteArray()
            .size
            .toLong()

    // createTime is not serialized, so compare by source instead of whole objects.
    private fun decodeSources(batch: EncodedPasteBatch): List<String> =
        json.decodeFromString(pasteDataListSerializer, batch.json).map { it.source.orEmpty() }

    private fun pasteData(source: String): PasteData =
        PasteData(
            appInstanceId = "local",
            pasteCollection = PasteCollection(emptyList()),
            pasteType = PasteType.TEXT_TYPE.type,
            source = source,
            size = source.length.toLong(),
            hash = source,
        )
}
