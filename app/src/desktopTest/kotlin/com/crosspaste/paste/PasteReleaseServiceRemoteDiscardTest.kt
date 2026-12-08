package com.crosspaste.paste

import com.crosspaste.Database
import com.crosspaste.app.AppInfo
import com.crosspaste.config.AppConfig
import com.crosspaste.config.CommonConfigManager
import com.crosspaste.config.TestAppConfig
import com.crosspaste.db.TestDriverFactory
import com.crosspaste.db.createDatabase
import com.crosspaste.db.paste.PasteDao
import com.crosspaste.db.paste.SqlPasteDao
import com.crosspaste.db.sync.SyncRuntimeInfoDao
import com.crosspaste.notification.NotificationManager
import com.crosspaste.paste.item.CreatePasteItemHelper.createFilesPasteItem
import com.crosspaste.paste.item.CreatePasteItemHelper.createTextPasteItem
import com.crosspaste.paste.item.DefaultPasteItemReader
import com.crosspaste.paste.item.PasteCoordinate
import com.crosspaste.paste.item.PasteItemReader
import com.crosspaste.paste.item.TextPasteItem
import com.crosspaste.path.PlatformUserDataPathProvider
import com.crosspaste.path.UserDataPathProvider
import com.crosspaste.presist.SingleFileInfoTree
import com.crosspaste.sync.PastePullCursorManager
import com.crosspaste.task.TaskBuilder
import com.crosspaste.task.TaskSubmitter
import com.crosspaste.utils.DateUtils
import com.crosspaste.utils.getFileUtils
import com.crosspaste.utils.getJsonUtils
import io.mockk.coEvery
import io.mockk.coVerify
import io.mockk.every
import io.mockk.mockk
import io.mockk.verify
import kotlinx.coroutines.runBlocking
import okio.Path.Companion.toOkioPath
import org.junit.jupiter.api.io.TempDir
import java.io.File
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

class PasteReleaseServiceRemoteDiscardTest {

    @Suppress("unused")
    private val jsonUtils = getJsonUtils()

    private val maxSizeBytes = 8L * 1024 * 1024

    private fun configManager(maxNonFilePasteSize: Long = 8): CommonConfigManager {
        val configManager = mockk<CommonConfigManager>(relaxed = true)
        every { configManager.getCurrentConfig() } returns
            TestAppConfig(maxNonFilePasteSize = maxNonFilePasteSize)
        return configManager
    }

    private fun newService(
        commonConfigManager: CommonConfigManager = configManager(),
        notificationManager: NotificationManager = mockk(relaxed = true),
        pasteDao: PasteDao = mockk(relaxed = true),
        pastePullCursorManager: PastePullCursorManager = mockk(relaxed = true),
        syncRuntimeInfoDao: SyncRuntimeInfoDao = mockk(relaxed = true),
        taskSubmitter: TaskSubmitter = mockk(relaxed = true),
        userDataPathProvider: UserDataPathProvider = mockk(relaxed = true),
    ): PasteReleaseService =
        PasteReleaseService(
            commonConfigManager = commonConfigManager,
            currentPaste = mockk(relaxed = true),
            database = mockk<Database>(relaxed = true),
            notificationManager = notificationManager,
            pasteDao = pasteDao,
            pasteItemReader = mockk<PasteItemReader>(relaxed = true),
            pasteProcessPlugins = emptyList(),
            pastePullCursorManager = pastePullCursorManager,
            searchContentService = mockk(relaxed = true),
            syncRuntimeInfoDao = syncRuntimeInfoDao,
            taskSubmitter = taskSubmitter,
            userDataPathProvider = userDataPathProvider,
        )

    /** Runs the submitted block so the clipboard/release side effects actually happen. */
    private fun immediateSubmitter(): TaskSubmitter =
        mockk<TaskSubmitter>().also { submitter ->
            coEvery { submitter.submit(any()) } coAnswers {
                firstArg<suspend TaskBuilder.() -> Unit>().invoke(mockk(relaxed = true))
            }
        }

    private fun remotePasteData(item: TextPasteItem): PasteData =
        PasteData(
            appInstanceId = "remote-device",
            pasteAppearItem = item,
            pasteCollection = PasteCollection(emptyList()),
            pasteType = PasteType.TEXT_TYPE.type,
            source = null,
            size = item.size,
            hash = item.hash,
            remote = true,
        )

    private fun oversizedTextItem(): TextPasteItem =
        TextPasteItem(
            identifiers = listOf(),
            hash = "oversized",
            size = maxSizeBytes + 1,
            text = "oversized",
        )

    @Test
    fun `oversized remote non-file paste is skipped entirely with notification`() =
        runBlocking {
            val notificationManager = mockk<NotificationManager>(relaxed = true)
            val pasteDao = mockk<PasteDao>(relaxed = true)
            val pastePullCursorManager = mockk<PastePullCursorManager>(relaxed = true)
            val syncRuntimeInfoDao = mockk<SyncRuntimeInfoDao>(relaxed = true)
            coEvery { syncRuntimeInfoDao.getSyncRuntimeInfo("remote-device") } returns null
            val taskSubmitter = mockk<TaskSubmitter>(relaxed = true)
            val service =
                newService(
                    notificationManager = notificationManager,
                    pasteDao = pasteDao,
                    pastePullCursorManager = pastePullCursorManager,
                    syncRuntimeInfoDao = syncRuntimeInfoDao,
                    taskSubmitter = taskSubmitter,
                )

            var wrotePasteboard = false
            val result =
                service.releaseRemotePasteData(remotePasteData(oversizedTextItem())) {
                    wrotePasteboard = true
                }

            assertTrue(result.isSuccess)
            assertNull(result.getOrThrow())
            assertTrue(!wrotePasteboard)
            coVerify(exactly = 0) { taskSubmitter.submit(any()) }
            coVerify(exactly = 1) {
                pastePullCursorManager.settle(
                    appInstanceId = "remote-device",
                    remotePasteId = any(),
                )
            }
            verify(exactly = 1) { notificationManager.sendNotification(any(), any(), any(), any()) }
        }

    @Test
    fun `remote paste within limit is released normally`() =
        runBlocking {
            val notificationManager = mockk<NotificationManager>(relaxed = true)
            val taskSubmitter = immediateSubmitter()
            val service =
                newService(
                    notificationManager = notificationManager,
                    taskSubmitter = taskSubmitter,
                )

            var wrotePasteboard = false
            val result =
                service.releaseRemotePasteData(remotePasteData(createTextPasteItem(text = "small"))) {
                    wrotePasteboard = true
                }

            assertTrue(result.isSuccess)
            assertNotNull(result.getOrThrow())
            assertTrue(wrotePasteboard)
            coVerify(exactly = 1) { taskSubmitter.submit(any()) }
            verify(exactly = 0) { notificationManager.sendNotification(any(), any(), any(), any()) }
        }

    @Test
    fun `remote non-file paste is written to the pasteboard with its local id`() =
        runBlocking {
            val pasteDao = mockk<PasteDao>(relaxed = true)
            coEvery { pasteDao.createPasteData(any(), any()) } returns 42L
            val service = newService(pasteDao = pasteDao, taskSubmitter = immediateSubmitter())

            var writtenId: Long? = null
            service.releaseRemotePasteData(remotePasteData(createTextPasteItem(text = "small")).copy(id = 7L)) {
                writtenId = it.id
            }

            assertEquals(42L, writtenId)
        }

    @Test
    fun `raised limit releases previously oversized remote paste normally`() =
        runBlocking {
            val notificationManager = mockk<NotificationManager>(relaxed = true)
            val taskSubmitter = mockk<TaskSubmitter>(relaxed = true)
            val service =
                newService(
                    commonConfigManager = configManager(maxNonFilePasteSize = 64),
                    notificationManager = notificationManager,
                    taskSubmitter = taskSubmitter,
                )

            val result = service.releaseRemotePasteData(remotePasteData(oversizedTextItem())) {}

            assertTrue(result.isSuccess)
            assertNotNull(result.getOrThrow())
            coVerify(exactly = 1) { taskSubmitter.submit(any()) }
            verify(exactly = 0) { notificationManager.sendNotification(any(), any(), any(), any()) }
        }

    @Test
    fun `remote paste with invalid content is discarded without touching the clipboard`() =
        runBlocking {
            val notificationManager = mockk<NotificationManager>(relaxed = true)
            val pastePullCursorManager = mockk<PastePullCursorManager>(relaxed = true)
            val taskSubmitter = immediateSubmitter()
            val service =
                newService(
                    notificationManager = notificationManager,
                    pastePullCursorManager = pastePullCursorManager,
                    taskSubmitter = taskSubmitter,
                )

            var wrotePasteboard = false
            val result =
                service.releaseRemotePasteData(
                    remotePasteData(createTextPasteItem(text = "")).copy(id = 100L),
                ) {
                    wrotePasteboard = true
                }

            assertTrue(result.isSuccess)
            assertNull(result.getOrThrow())
            assertTrue(!wrotePasteboard)
            coVerify(exactly = 0) { taskSubmitter.submit(any()) }
            coVerify(exactly = 1) { pastePullCursorManager.settle("remote-device", 100L) }
            verify(exactly = 0) { notificationManager.sendNotification(any(), any(), any(), any()) }
        }

    /**
     * Passes validateFileTransferMetadata (names match the tree, sizes add up) but a
     * zero-byte file fails PasteFiles.isValid(), so only the content check rejects it.
     */
    private fun contentInvalidFilePaste(): PasteData {
        val item =
            createFilesPasteItem(
                relativePathList = listOf("empty.bin"),
                fileInfoTreeMap = mapOf("empty.bin" to SingleFileInfoTree(0, "empty")),
            )
        return PasteData(
            appInstanceId = "remote-device",
            pasteAppearItem = item,
            pasteCollection = PasteCollection(emptyList()),
            pasteType = PasteType.FILE_TYPE.type,
            source = null,
            size = item.size,
            hash = item.hash,
            remote = true,
        ).copy(id = 100L)
    }

    @Test
    fun `pulled file paste with invalid content is discarded before any download`() =
        runBlocking {
            val pastePullCursorManager = mockk<PastePullCursorManager>(relaxed = true)
            val taskSubmitter = immediateSubmitter()
            val service =
                newService(
                    pastePullCursorManager = pastePullCursorManager,
                    taskSubmitter = taskSubmitter,
                )

            var wrotePasteboard = false
            val result =
                service.releaseRemotePasteData(contentInvalidFilePaste()) {
                    wrotePasteboard = true
                }

            assertTrue(result.isSuccess)
            assertNull(result.getOrThrow())
            assertTrue(!wrotePasteboard)
            coVerify(exactly = 0) { taskSubmitter.submit(any()) }
            coVerify(exactly = 1) { pastePullCursorManager.settle("remote-device", 100L) }
        }

    @Test
    fun `pushed file paste with invalid content is rejected before a row is created`() =
        runBlocking {
            val pasteDao = mockk<PasteDao>(relaxed = true)
            val pastePullCursorManager = mockk<PastePullCursorManager>(relaxed = true)
            coEvery { pastePullCursorManager.hasActiveReceive(any()) } returns false
            val service =
                newService(
                    pasteDao = pasteDao,
                    pastePullCursorManager = pastePullCursorManager,
                )

            val prepared = service.releaseRemotePasteDataForPush(contentInvalidFilePaste())

            assertNull(prepared)
            coVerify(exactly = 0) { pastePullCursorManager.reserve(any(), any()) }
            coVerify(exactly = 0) { pasteDao.createPasteData(any(), any()) }
        }

    @Test
    fun `invalid remote file paste is discarded and the batch continues`() =
        runBlocking {
            val notificationManager = mockk<NotificationManager>(relaxed = true)
            val pastePullCursorManager = mockk<PastePullCursorManager>(relaxed = true)
            val taskSubmitter = mockk<TaskSubmitter>(relaxed = true)
            val service =
                newService(
                    notificationManager = notificationManager,
                    pastePullCursorManager = pastePullCursorManager,
                    taskSubmitter = taskSubmitter,
                )
            val invalidFilePaste =
                PasteData(
                    appInstanceId = "remote-device",
                    pasteAppearItem =
                        createFilesPasteItem(
                            relativePathList = emptyList(),
                            fileInfoTreeMap = emptyMap(),
                        ),
                    pasteCollection = PasteCollection(emptyList()),
                    pasteType = PasteType.FILE_TYPE.type,
                    source = null,
                    size = 0L,
                    hash = "",
                    remote = true,
                ).copy(id = 100L, createTime = 5000000000000L)
            val laterTextPaste =
                remotePasteData(createTextPasteItem(text = "after")).copy(createTime = 200L)

            val result =
                service.releaseRemotePasteDataList(listOf(invalidFilePaste, laterTextPaste)) {
                    service.releaseRemotePasteData(it) { _ -> }
                }

            assertTrue(result.isSuccess)
            coVerify(exactly = 1) {
                pastePullCursorManager.settle(
                    appInstanceId = "remote-device",
                    remotePasteId = 100L,
                )
            }
            verify(exactly = 1) { notificationManager.sendNotification(any(), any(), any(), any()) }
            coVerify(exactly = 1) { taskSubmitter.submit(any()) }
        }

    @Test
    fun `batch stops before a later discard when an earlier paste fails`() =
        runBlocking {
            val pastePullCursorManager = mockk<PastePullCursorManager>(relaxed = true)
            val taskSubmitter = mockk<TaskSubmitter>(relaxed = true)
            coEvery { taskSubmitter.submit(any()) } throws IllegalStateException("database write failed")
            val service =
                newService(
                    pastePullCursorManager = pastePullCursorManager,
                    taskSubmitter = taskSubmitter,
                )
            val normalPaste =
                remotePasteData(
                    createTextPasteItem(text = "small"),
                ).copy(id = 100L, createTime = 5000000000000L)
            val laterDiscard = remotePasteData(oversizedTextItem()).copy(createTime = 200L)

            val result =
                service.releaseRemotePasteDataList(listOf(normalPaste, laterDiscard)) {
                    service.releaseRemotePasteData(it) { _ -> }
                }

            assertTrue(result.isFailure)
            coVerify(exactly = 0) { pastePullCursorManager.settle(any(), any()) }
        }

    @Test
    fun `a remote non-file paste that lands durably advances the persisted pull cursor`() =
        runBlocking {
            val pastePullCursorManager = mockk<PastePullCursorManager>(relaxed = true)
            val taskSubmitter = mockk<TaskSubmitter>()
            coEvery { taskSubmitter.submit(any()) } coAnswers {
                firstArg<suspend TaskBuilder.() -> Unit>().invoke(mockk(relaxed = true))
            }
            val service =
                newService(
                    pastePullCursorManager = pastePullCursorManager,
                    taskSubmitter = taskSubmitter,
                )
            val pasteData =
                remotePasteData(
                    createTextPasteItem(text = "small"),
                ).copy(id = 100L, createTime = 5000000000000L)

            val result = service.releaseRemotePasteData(pasteData) { _ -> }

            assertTrue(result.isSuccess)
            // Durable, so deleting the paste later cannot rewind the cursor and pull it back
            coVerify(exactly = 1) { pastePullCursorManager.settle("remote-device", 100L) }
        }

    @Test
    fun `receives interrupted by the last shutdown are discarded and orphaned deleted rows queued for reclamation`() =
        runBlocking {
            val pasteDao = mockk<PasteDao>(relaxed = true)
            val queuedDeletes = mutableListOf<Long>()
            val taskSubmitter =
                mockk<TaskSubmitter>().also { submitter ->
                    coEvery { submitter.submit(any()) } coAnswers {
                        val builder =
                            mockk<TaskBuilder>(relaxed = true).also { b ->
                                every { b.addDeletePasteTasks(any()) } answers {
                                    queuedDeletes += firstArg<List<Long>>()
                                    b
                                }
                            }
                        firstArg<suspend TaskBuilder.() -> Unit>().invoke(builder)
                    }
                }
            coEvery { pasteDao.getDeletedPasteIds() } returns listOf(1L, 2L)
            coEvery { pasteDao.getRemoteLoadingPasteIds() } returns listOf(3L, 5L)
            coEvery { pasteDao.markDeleteFailedReceive(any()) } returns Result.success(Unit)
            val service = newService(pasteDao = pasteDao, taskSubmitter = taskSubmitter)

            service.discardInterruptedReceives()

            assertEquals(listOf(1L, 2L), queuedDeletes)
            coVerify(exactly = 0) { pasteDao.deletePasteData(any()) }
            coVerify(exactly = 1) { pasteDao.markDeleteFailedReceive(3L) }
            coVerify(exactly = 1) { pasteDao.markDeleteFailedReceive(5L) }
            // The pre-allocated files outside managed storage are looked up per row
            coVerify(exactly = 1) { pasteDao.getLoadingPasteData(3L) }
            coVerify(exactly = 1) { pasteDao.getLoadingPasteData(5L) }
        }

    @Test
    fun `startup sweep reschedules unexpired cut rows and queues expired ones for background deletion`() =
        runBlocking {
            val pasteDao = mockk<PasteDao>(relaxed = true)
            val now = DateUtils.nowEpochMilliseconds()
            val queuedDeletes = mutableListOf<Long>()
            val rescheduled = mutableListOf<Pair<Long, Long>>()
            val taskSubmitter =
                mockk<TaskSubmitter>().also { submitter ->
                    coEvery { submitter.submit(any()) } coAnswers {
                        val builder =
                            mockk<TaskBuilder>(relaxed = true).also { b ->
                                every { b.addDeletePasteTasks(any()) } answers {
                                    queuedDeletes += firstArg<List<Long>>()
                                    b
                                }
                                every { b.addDelayedDeletePasteTask(any(), any()) } answers {
                                    rescheduled += firstArg<Long>() to secondArg<Long>()
                                    b
                                }
                            }
                        firstArg<suspend TaskBuilder.() -> Unit>().invoke(builder)
                    }
                }
            coEvery { pasteDao.getDeletedPasteIds() } returns listOf(1L, 2L, 3L)
            coEvery { pasteDao.getPendingDelayedDeleteDeadlines(listOf(1L, 2L, 3L)) } returns
                mapOf(
                    1L to now + 30_000L,
                    2L to now - 1_000L,
                )
            coEvery { pasteDao.getRemoteLoadingPasteIds() } returns emptyList()
            val service = newService(pasteDao = pasteDao, taskSubmitter = taskSubmitter)

            service.discardInterruptedReceives()

            coVerify(exactly = 0) { pasteDao.deletePasteData(any()) }
            assertEquals(listOf(2L, 3L), queuedDeletes)
            assertEquals(1, rescheduled.size)
            assertEquals(1L, rescheduled.single().first)
            assertTrue(
                rescheduled.single().second in 1L..30_000L,
                "Expected remaining delay in (0, 30_000], got ${rescheduled.single().second}",
            )
        }

    @Test
    fun `remote file receive inserts placeholder loading row without sender paths before binding`() =
        runBlocking {
            val created = mutableListOf<PasteData>()
            val updated = mutableListOf<PasteData>()
            val pasteDao = mockk<PasteDao>(relaxed = true)
            coEvery { pasteDao.createPasteData(capture(created), PasteState.LOADING) } returns 99L
            coEvery { pasteDao.updateFilePath(capture(updated)) } returns Unit
            val service = newService(pasteDao = pasteDao, taskSubmitter = immediateSubmitter())

            val senderFiles =
                createFilesPasteItem(
                    relativePathList = listOf("remote-device/2026-12-08/1/doc.pdf"),
                    fileInfoTreeMap = mapOf("doc.pdf" to SingleFileInfoTree(size = 128L, hash = "h-doc")),
                )
            val remoteFilePaste =
                PasteData(
                    id = 1L,
                    appInstanceId = "remote-device",
                    pasteAppearItem = senderFiles,
                    pasteCollection = PasteCollection(emptyList()),
                    pasteType = PasteType.FILE_TYPE.type,
                    source = null,
                    size = 128L,
                    hash = senderFiles.hash,
                    remote = true,
                )

            val result = service.releaseRemotePasteData(remoteFilePaste) {}

            assertTrue(result.isSuccess)
            assertEquals(1, created.size)
            assertNull(created.single().pasteAppearItem, "Initial LOADING row must not persist sender file paths")
            assertTrue(
                created
                    .single()
                    .pasteCollection.pasteItems
                    .isEmpty(),
            )
            assertEquals(1, updated.size)
            assertEquals(99L, updated.single().id)
            assertNotNull(updated.single().pasteAppearItem)
            Unit
        }

    @Test
    fun `reclaiming legacy deleted receive row preserves active history file with colliding sender path`(
        @TempDir storage: File,
    ) = runBlocking {
        val appConfig = mockk<AppConfig>()
        every { appConfig.useDefaultStoragePath } returns true
        val storageConfigManager = mockk<CommonConfigManager>()
        every { storageConfigManager.getCurrentConfig() } returns appConfig
        val platformProvider = mockk<PlatformUserDataPathProvider>()
        every { platformProvider.getUserDefaultStoragePath() } returns storage.toOkioPath()
        val pathProvider = UserDataPathProvider(storageConfigManager, platformProvider)

        val driverFactory = TestDriverFactory()
        val database = createDatabase(driverFactory)
        try {
            val queuedDeletes = mutableListOf<Long>()
            val taskSubmitter =
                mockk<TaskSubmitter>().also { submitter ->
                    coEvery { submitter.submit(any()) } coAnswers {
                        val builder =
                            mockk<TaskBuilder>(relaxed = true).also { b ->
                                every { b.addDeletePasteTasks(any()) } answers {
                                    queuedDeletes += firstArg<List<Long>>()
                                    b
                                }
                            }
                        firstArg<suspend TaskBuilder.() -> Unit>().invoke(builder)
                    }
                }
            val realDao =
                SqlPasteDao(
                    appInfo = AppInfo("local-device", "1.0.0", "rev", "tester"),
                    database = database,
                    pasteItemReader = DefaultPasteItemReader(),
                    searchContentService = mockk(relaxed = true),
                    taskSubmitter = taskSubmitter,
                    userDataPathProvider = pathProvider,
                )
            val service =
                newService(
                    pasteDao = realDao,
                    taskSubmitter = taskSubmitter,
                    userDataPathProvider = pathProvider,
                )

            val day = 1_700_000_000_000L
            val activeRelPath =
                getFileUtils().createPasteRelativePath(
                    PasteCoordinate(id = 1L, appInstanceId = "remote-device", createTime = day),
                    "doc.pdf",
                )
            val activeFile =
                storage.resolve("files").resolve(activeRelPath).also {
                    it.parentFile.mkdirs()
                    it.writeText("keep-me")
                }

            val activeItem =
                createFilesPasteItem(
                    relativePathList = listOf(activeRelPath),
                    fileInfoTreeMap = mapOf("doc.pdf" to SingleFileInfoTree(size = 7L, hash = "h-doc")),
                )
            val activeId =
                realDao.createPasteData(
                    PasteData(
                        appInstanceId = "remote-device",
                        pasteAppearItem = activeItem,
                        pasteCollection = PasteCollection(emptyList()),
                        pasteType = PasteType.FILE_TYPE.type,
                        size = 7L,
                        hash = activeItem.hash,
                        createTime = day,
                        remote = true,
                    ),
                    PasteState.LOADED,
                )
            assertEquals(1L, activeId)

            // Simulate a pre-upgrade remote receive whose bind failed before updateFilePath and
            // exited while still in DELETED state, leaving the sender's colliding path persisted.
            val legacyDeletedId =
                realDao.createPasteData(
                    PasteData(
                        appInstanceId = "remote-device",
                        pasteAppearItem = activeItem,
                        pasteCollection = PasteCollection(emptyList()),
                        pasteType = PasteType.FILE_TYPE.type,
                        size = 7L,
                        hash = activeItem.hash,
                        createTime = day,
                        remote = true,
                    ),
                    PasteState.DELETED,
                )
            assertEquals(2L, legacyDeletedId)

            service.discardInterruptedReceives()

            assertEquals(listOf(legacyDeletedId), queuedDeletes)
            queuedDeletes.forEach { realDao.deletePasteData(it) }

            assertTrue(realDao.getDeletedPasteIds().isEmpty())
            assertNull(realDao.getDeletePasteData(legacyDeletedId))
            assertNotNull(realDao.getLoadedPasteDataBlock(activeId))
            assertTrue(activeFile.exists(), "Active history file must not be deleted by legacy DELETED row sweep")
            assertEquals("keep-me", activeFile.readText())
        } finally {
            driverFactory.sqlDriver?.close()
        }
    }

    @Test
    fun `deleteUnfinishedReceiveFiles falls back to deleted row if already marked deleted`() =
        runBlocking {
            val pasteDao = mockk<PasteDao>(relaxed = true)
            val provider = mockk<UserDataPathProvider>(relaxed = true)
            val remotePaste = remotePasteData(oversizedTextItem())
            coEvery { pasteDao.getLoadingPasteData(42L) } returns null
            coEvery { pasteDao.getDeletePasteData(42L) } returns remotePaste

            deleteUnfinishedReceiveFiles(pasteDao, provider, 42L)

            verify(exactly = 1) { provider.deleteReceivedFilesOutsideStorage(remotePaste) }
        }
}
