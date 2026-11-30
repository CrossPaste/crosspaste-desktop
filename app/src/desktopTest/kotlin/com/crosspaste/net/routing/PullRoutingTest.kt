package com.crosspaste.net.routing

import com.crosspaste.app.AppControl
import com.crosspaste.app.AppInfo
import com.crosspaste.config.TestAppConfig
import com.crosspaste.config.TestConfigManager
import com.crosspaste.dto.pull.PullFileRequest
import com.crosspaste.exception.StandardErrorCode
import com.crosspaste.net.clientapi.FailResponse
import com.crosspaste.paste.PasteCollection
import com.crosspaste.paste.PasteData
import com.crosspaste.paste.PasteState
import com.crosspaste.paste.PasteType
import com.crosspaste.paste.item.CreatePasteItemHelper.createFilesPasteItem
import com.crosspaste.sync.PullTestStore
import com.crosspaste.sync.SyncHandler
import com.crosspaste.sync.SyncTestFixtures
import com.crosspaste.sync.pullTestPaste
import com.crosspaste.utils.HEADER_APP_INSTANCE_ID
import com.crosspaste.utils.HEADER_TARGET_APP_INSTANCE_ID
import com.crosspaste.utils.getJsonUtils
import io.ktor.client.request.get
import io.ktor.client.request.header
import io.ktor.client.request.post
import io.ktor.client.request.setBody
import io.ktor.client.statement.bodyAsText
import io.ktor.http.ContentType
import io.ktor.http.HttpStatusCode
import io.ktor.http.contentType
import io.ktor.serialization.kotlinx.json.json
import io.ktor.server.application.install
import io.ktor.server.plugins.contentnegotiation.ContentNegotiation
import io.ktor.server.routing.routing
import io.ktor.server.testing.testApplication
import io.mockk.coEvery
import io.mockk.every
import io.mockk.mockk
import kotlinx.serialization.builtins.ListSerializer
import kotlin.test.Test
import kotlin.test.assertEquals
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
            val cacheManager = mockk<com.crosspaste.paste.CacheManager>()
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
