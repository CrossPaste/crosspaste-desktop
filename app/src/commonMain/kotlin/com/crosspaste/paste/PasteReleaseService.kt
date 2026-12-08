package com.crosspaste.paste

import com.crosspaste.Database
import com.crosspaste.config.CommonConfigManager
import com.crosspaste.config.resolveLargeFileDestinationForReceive
import com.crosspaste.db.paste.PasteDao
import com.crosspaste.db.sync.SyncRuntimeInfoDao
import com.crosspaste.notification.MessageType
import com.crosspaste.notification.NotificationManager
import com.crosspaste.paste.item.PasteFiles
import com.crosspaste.paste.item.PasteItem
import com.crosspaste.paste.item.PasteItemProperties
import com.crosspaste.paste.item.PasteItemReader
import com.crosspaste.paste.item.applyRenameMap
import com.crosspaste.paste.item.bindItem
import com.crosspaste.paste.item.clear
import com.crosspaste.paste.item.getFilePaths
import com.crosspaste.paste.plugin.process.DiscardOversizedNonFilePlugin
import com.crosspaste.paste.plugin.process.PasteProcessPlugin
import com.crosspaste.path.UserDataPathProvider
import com.crosspaste.presist.FilesIndex
import com.crosspaste.presist.buildFilesIndexForReceive
import com.crosspaste.presist.validateFileTransferMetadata
import com.crosspaste.sync.FilePullService
import com.crosspaste.sync.PastePullCursorManager
import com.crosspaste.task.TaskBuilder
import com.crosspaste.task.TaskSubmitter
import com.crosspaste.utils.DateUtils
import com.crosspaste.utils.StripedMutex
import com.crosspaste.utils.getFileUtils
import com.crosspaste.utils.ioDispatcher
import io.github.oshai.kotlinlogging.KotlinLogging
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.jsonPrimitive
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.seconds
import kotlin.time.ExperimentalTime

data class PushPrepareResult(
    val pasteId: Long,
    val filesIndex: FilesIndex,
    val needIcon: Boolean,
    val chunkSize: Long = FilePullService.CHUNK_SIZE,
) {
    val chunkCount: Int get() = filesIndex.getChunkCount()
}

private val unfinishedReceiveLogger = KotlinLogging.logger {}

/**
 * Deletes the large-file-destination slots of a receive that never completed. The row
 * may be LOADING, or already marked deleted by the user mid-receive. A deleted row
 * cannot show whether it was ever finished, so callers must only pass ids of receives
 * that never completed: a finished large file belongs to the user even after its
 * paste is deleted. A failure is logged, not thrown: cleanup trouble must not keep the
 * caller from discarding the row.
 */
internal suspend fun deleteUnfinishedReceiveFiles(
    pasteDao: PasteDao,
    userDataPathProvider: UserDataPathProvider,
    pasteId: Long,
) {
    runCatching {
        (pasteDao.getLoadingPasteData(pasteId) ?: pasteDao.getDeletePasteData(pasteId))
            ?.let(userDataPathProvider::deleteReceivedFilesOutsideStorage)
    }.onFailure { e ->
        unfinishedReceiveLogger.warn(e) { "Failed to delete unfinished receive files of pasteId=$pasteId" }
    }
}

class PasteReleaseService(
    private val commonConfigManager: CommonConfigManager,
    private val currentPaste: CurrentPaste,
    private val database: Database,
    private val notificationManager: NotificationManager,
    private val pasteDao: PasteDao,
    private val pasteItemReader: PasteItemReader,
    private val pasteProcessPlugins: List<PasteProcessPlugin>,
    private val pastePullCursorManager: PastePullCursorManager,
    private val searchContentService: SearchContentService,
    private val syncRuntimeInfoDao: SyncRuntimeInfoDao,
    private val taskSubmitter: TaskSubmitter,
    private val userDataPathProvider: UserDataPathProvider,
) {

    companion object {
        private val fileUtils = getFileUtils()
        private const val DISCARD_PUSH_PREPARED_ATTEMPTS = 3
        private val DISCARD_PUSH_PREPARED_RETRY_DELAY = 50.milliseconds

        // Keep-first image dedup window, measured between record createTimes.
        // Wide enough to cover a duplicate write from a single clipboard operation
        // (Snipping Tool writes twice, 30–90 ms apart) plus collection latency,
        // short enough to rarely collapse intentional re-copies.
        val IMAGE_DEDUP_WINDOW = 5.seconds
    }

    private val logger = KotlinLogging.logger {}

    private val imageDedupMutex = StripedMutex()

    private val receiveMutex = StripedMutex()

    @OptIn(ExperimentalTime::class)
    private fun TaskBuilder.markDeleteSameHash(
        newPasteDataId: Long,
        newPasteDataType: Int,
        newPasteDataHash: String,
        refFiles: PasteFiles? = null,
    ) {
        if (newPasteDataHash.isEmpty()) {
            return
        }

        // Canonicalizing hits the filesystem, and ref files may live on slow or
        // remote volumes; resolve them before taking the write lock to keep it short
        val referencedPaths = refFiles?.canonicalFilePaths()

        // Probe and mark in one write transaction, so a concurrent release of the
        // same content sees this one's result instead of retiring this row too
        database.transaction {
            val sameHashIds =
                pasteDao.getSameHashPasteDataIds(
                    newPasteDataHash,
                    newPasteDataType,
                    newPasteDataId,
                )

            val idList =
                referencedPaths?.let { paths ->
                    sameHashIds.filterNot { id -> ownsAnyFile(id, paths) }
                } ?: sameHashIds

            // markDeletePasteData notifies its query listeners even when nothing
            // matched, which would re-query the history list on every release
            if (idList.isNotEmpty()) {
                database.pasteDatabaseQueries.markDeletePasteData(idList)
                addDeletePasteTasks(idList)
            }
        }
    }

    /**
     * Copying a file out of managed storage (e.g. after "reveal in file manager")
     * yields a ref item pointing at files another record owns. Deleting that owner
     * would delete the very files the new record refers to, so it is kept.
     */
    private fun ownsAnyFile(
        pasteDataId: Long,
        paths: Set<String>,
    ): Boolean {
        val pasteData = pasteDao.getNoDeletePasteDataBlock(pasteDataId) ?: return false
        return pasteData
            .getPasteAppearItems()
            .filterIsInstance<PasteFiles>()
            .filterNot { it.isRefFiles() }
            .any { pasteFiles -> pasteFiles.canonicalFilePaths().any { it in paths } }
    }

    private fun PasteFiles.canonicalFilePaths(): Set<String> =
        getFilePaths(userDataPathProvider)
            .map { path -> runCatching { fileUtils.fileSystem.canonicalize(path) }.getOrDefault(path).toString() }
            .toSet()

    /**
     * Records [pasteItem] as a new local paste with the same lifecycle as a
     * pasteboard capture: a LOADING row, then the standard local release
     * (process plugins, dedup, sync and rendering tasks). Returns the row id;
     * the row is mark-deleted if a process plugin discards the item.
     */
    suspend fun createLocalPasteData(
        appInstanceId: String,
        pasteItem: PasteItem,
        source: String,
    ): Long {
        val id =
            pasteDao.createPasteData(
                PasteData(
                    appInstanceId = appInstanceId,
                    pasteCollection = PasteCollection(listOf(pasteItem)),
                    pasteType = PasteType.INVALID_TYPE.type,
                    source = source,
                    size = 0L,
                    hash = "",
                    pasteState = PasteState.LOADING,
                    createTime = DateUtils.nowEpochMilliseconds(),
                ),
            )
        releaseLocalPasteData(id = id, pasteItems = listOf(pasteItem), targetAppInstanceIds = null)
        return id
    }

    suspend fun releaseLocalPasteData(
        id: Long,
        pasteItems: List<PasteItem>,
        targetAppInstanceIds: Set<String>?,
    ) = withContext(ioDispatcher) {
        pasteDao.getLoadingPasteData(id)?.let { pasteData ->
            var pasteAppearItems = pasteItems
            for (pastePlugin in pasteProcessPlugins) {
                pasteAppearItems =
                    runCatching {
                        pastePlugin.process(
                            pasteData.getPasteCoordinate(),
                            pasteAppearItems,
                            pasteData.source,
                        )
                    }.getOrElse { e ->
                        // A failing plugin must not leave the row stuck in loading state;
                        // skip its transformation and continue with the current items.
                        logger.warn(e) {
                            "Paste process plugin ${pastePlugin::class.simpleName} failed, id=$id"
                        }
                        pasteAppearItems
                    }
            }

            if (pasteAppearItems.isEmpty()) {
                pasteDao.markDeletePasteData(id)
                return@let
            }

            val size = pasteAppearItems.sumOf { it.size }
            val maxFileSize =
                pasteAppearItems
                    .filter { it is PasteFiles }
                    .maxByOrNull { it.size }
                    ?.size ?: 0
            // first item as pasteAppearItem
            // remaining items as pasteContent
            val firstItem: PasteItem = pasteAppearItems.first()
            val remainingItems: List<PasteItem> = pasteAppearItems.drop(1)

            val hash = firstItem.hash
            val pasteType = firstItem.getPasteType()

            val isLocalNonRefImage =
                !pasteData.remote &&
                    pasteType.isImage() &&
                    firstItem is PasteFiles &&
                    !firstItem.isRefFiles() &&
                    hash.isNotEmpty()

            val change =
                if (isLocalNonRefImage) {
                    releaseLocalImageDeduped(pasteData, firstItem, remainingItems, size, hash, pasteType, id)
                        ?: return@let
                } else {
                    persistLoaded(pasteData, firstItem, remainingItems, size, hash, pasteType, id)
                }

            if (change) {
                currentPaste.setPasteId(id)
                taskSubmitter.submit {
                    addRenderingTask(id, pasteType)
                    // Skip syncing items already from another device (would cause sync loops).
                    // Empty target set = every peer filtered out (e.g. Apple Universal Clipboard
                    // items skip Apple peers).
                    val hasValidSyncTargets = targetAppInstanceIds == null || targetAppInstanceIds.isNotEmpty()
                    if (!pasteData.remote && hasValidSyncTargets) {
                        addSyncTask(id, maxFileSize, pasteData.appInstanceId, targetAppInstanceIds)
                    }

                    if (pasteType.isFile() || pasteType.isImage()) {
                        if ((firstItem as PasteFiles).isRefFiles()) {
                            markDeleteSameHash(id, pasteType.type, hash, refFiles = firstItem)
                        }
                    } else {
                        markDeleteSameHash(id, pasteType.type, hash)
                    }
                }
            }
        } ?: discardCollectedItemsOfDeletedRow(id, pasteItems)
    }

    /**
     * The row was deleted while it was still being collected, so the delete task
     * found only the placeholder items and none of the files copied since.
     */
    private suspend fun discardCollectedItemsOfDeletedRow(
        id: Long,
        pasteItems: List<PasteItem>,
    ) {
        if (pasteDao.getNoDeletePasteData(id) != null) return
        pasteItems.forEach { it.clear(userDataPathProvider = userDataPathProvider) }
    }

    /**
     * Discards remote file receives an earlier run left unfinished and schedules background
     * reclamation for any rows left in [PasteState.DELETED] whose in-memory delete task did
     * not finish before exit. Rows from a recent Cut whose delayed-delete deadline has not
     * expired yet are rescheduled for the remaining delay so files referenced on the system
     * clipboard stay readable until their deadline passes; expired or regular deleted rows
     * are dispatched to the background delete worker so reclaiming large file histories does
     * not block startup. Pull tasks, delete tasks, and push sessions do not survive a restart
     * and are deliberately not replayed (#4797), so those rows and their managed files would
     * otherwise stay forever. Must run before the sync server starts, while no receive or
     * delete task of this run can exist.
     */
    suspend fun discardInterruptedReceives() {
        runCatching {
            val orphanedDeletedIds = pasteDao.getDeletedPasteIds()
            if (orphanedDeletedIds.isNotEmpty()) {
                val now = DateUtils.nowEpochMilliseconds()
                val delayedDeadlines = pasteDao.getPendingDelayedDeleteDeadlines(orphanedDeletedIds)
                val immediateDeleteIds = mutableListOf<Long>()
                val deferredDeletes = mutableListOf<Pair<Long, Long>>()
                orphanedDeletedIds.forEach { id ->
                    val remaining = delayedDeadlines[id]?.let { it - now } ?: 0L
                    if (remaining > 0L) {
                        deferredDeletes += id to remaining
                    } else {
                        immediateDeleteIds += id
                    }
                }
                logger.info {
                    "Scheduling reclamation for ${orphanedDeletedIds.size} orphaned deleted paste(s) " +
                        "(${immediateDeleteIds.size} immediate, ${deferredDeletes.size} delayed)"
                }
                if (immediateDeleteIds.isNotEmpty()) {
                    runCatching {
                        taskSubmitter.submit { addDeletePasteTasks(immediateDeleteIds) }
                    }.onFailure { e ->
                        logger.warn(e) {
                            "Failed to schedule reclamation for ${immediateDeleteIds.size} orphaned deleted paste(s)"
                        }
                    }
                }
                deferredDeletes.forEach { (id, remaining) ->
                    runCatching {
                        taskSubmitter.submit { addDelayedDeletePasteTask(id, remaining) }
                    }.onFailure { e ->
                        logger.warn(e) { "Failed to reschedule delayed delete for paste $id" }
                    }
                }
            }

            val ids = pasteDao.getRemoteLoadingPasteIds()
            if (ids.isNotEmpty()) {
                logger.info { "Discarding ${ids.size} receive(s) interrupted by the last shutdown" }
            }
            ids.forEach { id ->
                deleteUnfinishedReceiveFiles(pasteDao, userDataPathProvider, id)
                pasteDao.markDeleteFailedReceive(id)
            }
        }.onFailure { e ->
            logger.error(e) { "Failed to discard interrupted receives" }
        }
    }

    /**
     * Single writer of the updatePasteDataToLoaded statement so the normal
     * release and the duplicate-discard transaction cannot drift apart when
     * fields are added. Must be called inside a transaction.
     */
    private fun writeLoadedRow(
        firstItem: PasteItem,
        remainingItems: List<PasteItem>,
        size: Long,
        hash: String,
        pasteType: PasteType,
        id: Long,
        pasteSearchContent: String?,
    ) {
        database.pasteDatabaseQueries.updatePasteDataToLoaded(
            pasteAppearItem = firstItem.toStoredJson(),
            pasteCollection = PasteCollection(remainingItems).toStoredJson(),
            pasteType = pasteType.type.toLong(),
            pasteSearchContent = pasteSearchContent,
            size = size,
            hash = hash,
            id = id,
        )
    }

    private fun persistLoaded(
        pasteData: PasteData,
        firstItem: PasteItem,
        remainingItems: List<PasteItem>,
        size: Long,
        hash: String,
        pasteType: PasteType,
        id: Long,
    ): Boolean =
        database.transactionWithResult {
            writeLoadedRow(
                firstItem = firstItem,
                remainingItems = remainingItems,
                size = size,
                hash = hash,
                pasteType = pasteType,
                id = id,
                pasteSearchContent =
                    searchContentService.createSearchContent(
                        pasteData.source,
                        pasteItemReader.getSearchContent(firstItem),
                    ),
            )
            database.pasteDatabaseQueries.change().executeAsOne() > 0
        }

    /**
     * Keep-first dedup for locally collected non-ref images: a single clipboard
     * operation can fire multiple clipboard events (Windows Snipping Tool writes
     * twice per capture), each collected into an identical record. Non-ref images
     * intentionally bypass [markDeleteSameHash] (the #2693 resource-lifecycle
     * guard), so an identical local image whose record was created within
     * [IMAGE_DEDUP_WINDOW] of this one identifies this record as that duplicate:
     * keep the first record, discard this one. The window compares record
     * createTimes (event proximity), so slow image processing before release
     * cannot shrink it.
     *
     * The duplicate probe and the row's final state commit run under a per-hash
     * striped lock: without it, two concurrent releases of the same image could
     * each miss the other's not-yet-committed record and both survive (macOS and
     * Linux launch a consumer per clipboard change; only the Windows pipeline
     * serializes consumes).
     *
     * When discarding, the final items (with the real file paths) must be
     * persisted before the row is marked deleted — at this point the row still
     * holds the pre-collect placeholder, and deleting it as-is would orphan the
     * just-written files. Only a delete task is created, never sync or rendering
     * tasks, so the discarded record never has in-flight consumers and clearing
     * its files cannot race anything — which is what keeps the #2693 guard
     * intact.
     *
     * Returns null when the record was discarded as a duplicate, otherwise the
     * result of persisting the record as LOADED.
     */
    private suspend fun releaseLocalImageDeduped(
        pasteData: PasteData,
        firstItem: PasteItem,
        remainingItems: List<PasteItem>,
        size: Long,
        hash: String,
        pasteType: PasteType,
        id: Long,
    ): Boolean? =
        imageDedupMutex.withLock("${pasteType.type}:$hash") {
            val windowMillis = IMAGE_DEDUP_WINDOW.inWholeMilliseconds
            val keptId =
                pasteDao.getRecentSameHashLocalPasteId(
                    hash = hash,
                    pasteType = pasteType.type,
                    minCreateTime = pasteData.createTime - windowMillis,
                    maxCreateTime = pasteData.createTime + windowMillis,
                    excludeId = id,
                )

            if (keptId == null) {
                persistLoaded(pasteData, firstItem, remainingItems, size, hash, pasteType, id)
            } else {
                logger.info { "Discarding duplicate local image paste id=$id, keeping recent record id=$keptId" }
                taskSubmitter.submit {
                    database.transaction {
                        writeLoadedRow(
                            firstItem = firstItem,
                            remainingItems = remainingItems,
                            size = size,
                            hash = hash,
                            pasteType = pasteType,
                            id = id,
                            pasteSearchContent = null,
                        )
                        database.pasteDatabaseQueries.markDeletePasteData(listOf(id))
                        addDeletePasteTasks(listOf(id))
                    }
                }
                null
            }
        }

    /**
     * Shared file-paste landing pad for both directions of remote receive:
     * pull ([releaseRemotePasteData]) and push ([releaseRemotePasteDataForPush]).
     *
     * Creates the LOADING row, resolves the destination directory, rebinds the items to the
     * new PasteCoordinate, and writes the storage paths. Returns the bound
     * PasteData (with the freshly-assigned id) or null when the input has no
     * [PasteFiles] item — defensive guard, file-type pastes should always carry one.
     */
    private suspend fun bindFilePasteForReceive(pasteData: PasteData): PasteData? {
        val pasteFiles = pasteData.getPasteItem(PasteFiles::class) ?: return null

        userDataPathProvider.validateReceivePaths(pasteData.appInstanceId, pasteFiles)

        // Persist a placeholder without sender file paths first: if the process is killed
        // before updateFilePath writes the locally bound paths, startup cleanup must never
        // interpret the sender's relativePathList as locally owned (which could collide with
        // an existing local history entry whose id matches the sender's remote id).
        val placeholderPaste =
            pasteData.copy(
                pasteAppearItem = null,
                pasteCollection = PasteCollection(emptyList()),
            )
        val id = pasteDao.createPasteData(placeholderPaste, PasteState.LOADING)

        return try {
            pastePullCursorManager.bindFile(pasteData.appInstanceId, pasteData.id, id)
            val fileSize = pasteFiles.size
            val config = commonConfigManager.getCurrentConfig()
            val maxBackupFileSize = fileUtils.bytesSize(config.maxBackupFileSize)

            // A file leaves managed storage either because it is larger than the backup
            // limit or because the sender marked it (drag and drop). Both land in the
            // configured large-file destination, never in managed storage.
            val writeOutsideStorage =
                fileSize > maxBackupFileSize ||
                    pasteData.pasteAppearItem
                        ?.extraInfo
                        ?.get(PasteItemProperties.SYNC_TO_DOWNLOAD)
                        ?.jsonPrimitive
                        ?.booleanOrNull == true

            val destinationPath =
                if (writeOutsideStorage) {
                    config.resolveLargeFileDestinationForReceive(userDataPathProvider.getUserDataPath()).toString()
                } else {
                    null
                }

            val pasteCoordinate = pasteData.getPasteCoordinate(id)
            val newPasteAppearItem =
                pasteData.pasteAppearItem?.bindItem(pasteCoordinate, destinationPath)
            val newPasteCollection =
                pasteData.pasteCollection.bindItems(pasteCoordinate, destinationPath)
            val newPasteData =
                pasteData.copy(
                    id = id,
                    pasteAppearItem = newPasteAppearItem,
                    pasteCollection = newPasteCollection,
                )

            pasteDao.updateFilePath(newPasteData)
            newPasteData
        } catch (e: Exception) {
            pasteDao.markDeleteFailedReceive(id)
            throw e
        }
    }

    /**
     * Remote pastes bypass the plugin pipeline (they are persisted as-is), so the
     * non-file size limit is enforced here. The whole paste is skipped instead of
     * degrading flavors: the remote PasteData's hash/pasteType/searchContent are
     * already assembled, and dropping individual items would break the
     * hash-content consistency that markDeleteSameHash dedup relies on. The
     * sender keeps the full data, so nothing is lost.
     */
    private suspend fun discardOversizedRemoteNonFilePaste(pasteData: PasteData): Boolean {
        val maxSize = fileUtils.bytesSize(commonConfigManager.getCurrentConfig().maxNonFilePasteSize)
        val oversized =
            pasteData.getPasteAppearItems().any {
                DiscardOversizedNonFilePlugin.isNonFilePasteType(it.getPasteType()) && it.size > maxSize
            }
        if (!oversized) {
            return false
        }
        logger.info {
            "Discard oversized remote non-file paste from ${pasteData.appInstanceId}: " +
                "size=${pasteData.size}, limit=$maxSize"
        }
        pastePullCursorManager.settle(
            appInstanceId = pasteData.appInstanceId,
            remotePasteId = pasteData.id,
        )
        val deviceName =
            syncRuntimeInfoDao
                .getSyncRuntimeInfo(pasteData.appInstanceId)
                ?.getDeviceDisplayName()
                ?: pasteData.appInstanceId
        notificationManager.sendNotification(
            title = { it.getText("remote_non_file_paste_discarded_too_large", deviceName) },
            messageType = MessageType.Warning,
        )
        return true
    }

    /**
     * Discard (not fail) a remote file paste whose metadata violates the
     * transfer resource limits. This is a terminal policy decision; settle its
     * remote ID so reconnects do not keep retrying the rejected metadata.
     */
    private suspend fun discardInvalidRemoteFilePaste(
        pasteData: PasteData,
        cause: Throwable,
    ) {
        logger.warn(cause) {
            "Discard invalid remote file paste from ${pasteData.appInstanceId}: " +
                "createTime=${pasteData.createTime}"
        }
        pastePullCursorManager.settle(
            appInstanceId = pasteData.appInstanceId,
            remotePasteId = pasteData.id,
        )
        val deviceName =
            syncRuntimeInfoDao
                .getSyncRuntimeInfo(pasteData.appInstanceId)
                ?.getDeviceDisplayName()
                ?: pasteData.appInstanceId
        notificationManager.sendNotification(
            title = { it.getText("remote_file_paste_discarded_invalid", deviceName) },
            messageType = MessageType.Warning,
        )
    }

    /**
     * Remote pastes bypass RemoveInvalidPlugin, so a paste whose content is unusable
     * (e.g. an empty text flavor a peer captured from an empty clipboard) is dropped
     * here. Storing it would only add a row the UI hides, relay it to other devices,
     * and write an empty value that wipes the user's clipboard. Nothing meaningful is
     * lost, so this is logged rather than notified; the remote ID is settled so a
     * reconnect does not pull it again.
     */
    private suspend fun discardInvalidRemotePasteContent(pasteData: PasteData): Boolean {
        if (pasteData.hasValidContent()) return false
        logger.warn {
            "Discard remote paste with invalid content from ${pasteData.appInstanceId}: " +
                "type=${pasteData.getTypeName()}"
        }
        pastePullCursorManager.settle(
            appInstanceId = pasteData.appInstanceId,
            remotePasteId = pasteData.id,
        )
        return true
    }

    /**
     * [writePasteboard] only matters for file-type pastes, whose clipboard write
     * happens later when the download finalizes. Non-file pastes write through
     * [tryWritePasteboard] immediately, so callers that must not touch the
     * clipboard pass a no-op there and false here.
     */
    suspend fun releaseRemotePasteData(
        pasteData: PasteData,
        seenAppInstanceIds: Set<String> = emptySet(),
        writePasteboard: Boolean = true,
        historyPull: Boolean = false,
        tryWritePasteboard: (PasteData) -> Unit,
    ): Result<Unit?> =
        receiveMutex.withLock(pasteData.appInstanceId) {
            runCatching {
                if (!prepareRemotePasteReceive(pasteData, historyPull)) return@runCatching null
                val existIconFile =
                    pasteData.source?.let {
                        fileUtils.existFile(userDataPathProvider.resolveIconPath(pasteData.appInstanceId, it))
                    }

                taskSubmitter.submit {
                    val id =
                        if (pasteData.isFileType()) {
                            scheduleRemoteFilePull(pasteData, seenAppInstanceIds, writePasteboard, historyPull)
                                ?: return@submit
                        } else {
                            releaseRemoteNonFilePaste(pasteData, seenAppInstanceIds, historyPull, tryWritePasteboard)
                        }
                    existIconFile?.let { addPullIconTask(id, it) }
                }
                Unit
            }.onFailure { e ->
                logger.error(e) { "Release remote paste data failed" }
            }
        }

    private suspend fun prepareRemotePasteReceive(
        pasteData: PasteData,
        historyPull: Boolean,
    ): Boolean {
        if (historyPull && pastePullCursorManager.shouldSkipHistory(pasteData)) return false
        if (pasteData.isFileType() && pastePullCursorManager.hasActiveReceive(pasteData)) return false

        pastePullCursorManager.reserve(pasteData.appInstanceId, listOf(pasteData.id))
        if (discardOversizedRemoteNonFilePaste(pasteData)) return false
        if (pasteData.isFileType()) {
            try {
                validateFileTransferMetadata(pasteData)
            } catch (e: IllegalArgumentException) {
                discardInvalidRemoteFilePaste(pasteData, e)
                return false
            }
        }
        if (discardInvalidRemotePasteContent(pasteData)) return false
        return true
    }

    private suspend fun TaskBuilder.releaseRemoteNonFilePaste(
        pasteData: PasteData,
        seenAppInstanceIds: Set<String>,
        historyPull: Boolean,
        tryWritePasteboard: (PasteData) -> Unit,
    ): Long {
        val id = pasteDao.createPasteData(pasteData, PasteState.LOADED)
        pastePullCursorManager.settle(pasteData.appInstanceId, pasteData.id)
        markDeleteSameHash(id, pasteData.pasteType, pasteData.hash)
        addRenderingTask(id, pasteData.getType())
        if (!historyPull) addRelaySyncTask(id, pasteData.appInstanceId, seenAppInstanceIds)
        // pasteData.id is the sender's id; writing takes the local row as the current paste
        tryWritePasteboard(pasteData.copy(id = id))
        return id
    }

    private suspend fun TaskBuilder.scheduleRemoteFilePull(
        pasteData: PasteData,
        seenAppInstanceIds: Set<String>,
        writePasteboard: Boolean,
        historyPull: Boolean,
    ): Long? {
        val newPasteData =
            bindFilePasteForReceive(pasteData) ?: run {
                logger.warn {
                    "File-type paste from ${pasteData.appInstanceId} has no PasteFiles item, skipping"
                }
                return null
            }
        // Relayed once the files have landed, see releaseRemotePasteDataWithFile.
        try {
            addPullFileTask(newPasteData.id, pasteData.id, seenAppInstanceIds, writePasteboard, historyPull)
        } catch (e: Exception) {
            // A LOADING row without a task must not suppress a later catch-up retry.
            discardPushPrepared(newPasteData.id)
            throw e
        }
        return newPasteData.id
    }

    suspend fun releaseRemotePasteDataList(
        pasteDataList: List<PasteData>,
        releaseLast: suspend (PasteData) -> Result<Unit?>,
    ): Result<Unit?> = releaseRemotePasteDataList(pasteDataList, false, releaseLast)

    suspend fun releaseRemotePasteDataList(
        pasteDataList: List<PasteData>,
        historyPull: Boolean,
        releaseLast: suspend (PasteData) -> Result<Unit?>,
    ): Result<Unit?> {
        if (pasteDataList.isEmpty()) return Result.success(null)

        // Only the newest item may reach the clipboard (decided by releaseLast);
        // file items included, whose write would otherwise happen at finalize
        for (index in 0 until pasteDataList.lastIndex) {
            releaseRemotePasteData(pasteDataList[index], writePasteboard = false, historyPull = historyPull) { _ -> }
                .onFailure { return Result.failure(it) }
        }

        return releaseLast(pasteDataList.last())
    }

    suspend fun releaseRemotePasteDataWithFile(
        id: Long,
        seenAppInstanceIds: Set<String> = emptySet(),
        historyPull: Boolean = false,
        tryWritePasteboard: (PasteData) -> Unit,
    ): Result<Unit> =
        withContext(ioDispatcher) {
            runCatching {
                taskSubmitter.submit {
                    val pasteData =
                        database
                            .transactionWithResult {
                                val storedPasteData =
                                    pasteDao.getNoDeletePasteDataBlock(id)
                                        ?: error("Unable to finalize missing pasteId=$id")
                                database.pasteDatabaseQueries.updatePasteDataState(PasteState.LOADED.toLong(), id)
                                storedPasteData.copy(pasteState = PasteState.LOADED)
                            }
                    pastePullCursorManager.settleFile(pasteData.appInstanceId, id)
                    markDeleteSameHash(id, pasteData.pasteType, pasteData.hash)
                    if (!historyPull) addRelaySyncTask(id, pasteData.appInstanceId, seenAppInstanceIds)
                    tryWritePasteboard(pasteData)
                }
            }.onFailure { e ->
                logger.error(e) { "Release remote paste data with file failed" }
            }
        }

    /**
     * Push-mode counterpart of [releaseRemotePasteData] for file-type pastes.
     *
     * Synchronously creates a LOADING PasteData, binds destination paths and builds
     * the FilesIndex describing the slots that incoming chunk uploads will fill. The
     * caller is expected to attach the FilesIndex to a push session so chunk lookups
     * go through the session. Like the file-type branch of [releaseRemotePasteData],
     * the relay waits for [releaseRemotePasteDataWithFile] at finalize; only a
     * pull-icon task is queued here, when the source app icon isn't cached locally. Returns null when the paste is not a
     * file type or storage binding fails — callers should treat that as a rejection.
     */
    suspend fun releaseRemotePasteDataForPush(pasteData: PasteData): PushPrepareResult? =
        receiveMutex.withLock(pasteData.appInstanceId) {
            withContext(ioDispatcher) {
                if (pastePullCursorManager.hasActiveReceive(pasteData)) return@withContext null
                if (!pasteData.isFileType()) {
                    logger.warn { "releaseRemotePasteDataForPush: paste is not a file type (${pasteData.getType()})" }
                    return@withContext null
                }
                if (!pasteData.hasValidContent()) {
                    logger.warn { "releaseRemotePasteDataForPush: paste content is invalid (${pasteData.getType()})" }
                    return@withContext null
                }
                var createdPasteData: PasteData? = null
                var renameMapToApply: Map<String, String>? = null
                runCatching {
                    pastePullCursorManager.reserve(pasteData.appInstanceId, listOf(pasteData.id))
                    validateFileTransferMetadata(pasteData)
                    val existIconFile: Boolean? =
                        pasteData.source?.let {
                            fileUtils.existFile(userDataPathProvider.resolveIconPath(pasteData.appInstanceId, it))
                        }

                    val newPasteData =
                        bindFilePasteForReceive(pasteData) ?: run {
                            logger.warn { "releaseRemotePasteDataForPush: paste has no PasteFiles item" }
                            return@runCatching null
                        }
                    createdPasteData = newPasteData
                    val id = newPasteData.id

                    val (filesIndex, renameMap) =
                        buildFilesIndexForReceive(newPasteData, userDataPathProvider, FilePullService.CHUNK_SIZE)
                    renameMapToApply = renameMap
                    if (filesIndex.getChunkCount() <= 0) {
                        logger.warn { "releaseRemotePasteDataForPush: empty filesIndex for pasteId=$id" }
                        // The slots exist under their renamed names, which the row does not hold yet
                        userDataPathProvider.deleteReceivedFilesOutsideStorage(newPasteData.applyRenameMap(renameMap))
                        pasteDao.markDeleteFailedReceive(id)
                        return@runCatching null
                    }
                    if (renameMap.isNotEmpty()) {
                        pasteDao.updateFilePath(newPasteData.applyRenameMap(renameMap))
                    }

                    existIconFile?.let { existIcon ->
                        taskSubmitter.submit { addPullIconTask(id, existIcon) }
                    }

                    PushPrepareResult(
                        pasteId = id,
                        filesIndex = filesIndex,
                        needIcon = existIconFile == false,
                    )
                }.onFailure { e ->
                    logger.error(e) { "releaseRemotePasteDataForPush failed" }
                    createdPasteData?.let { data ->
                        runCatching {
                            // Without the rename map the paths are the unrenamed names, which may
                            // be the user's own files of the same name: leave any slots rather
                            // than risk deleting those.
                            renameMapToApply?.let { renameMap ->
                                userDataPathProvider.deleteReceivedFilesOutsideStorage(data.applyRenameMap(renameMap))
                            }
                            pasteDao.markDeleteFailedReceive(data.id)
                        }.onFailure { cleanupError ->
                            logger.warn(cleanupError) { "Failed to clean up aborted push prepare pasteId=${data.id}" }
                        }
                    }
                }.getOrNull()
            }
        }

    /**
     * Rolls back a successful [releaseRemotePasteDataForPush] whose prepared
     * paste could not be attached to a push session. Mirrors the session-expiry path in
     * [com.crosspaste.sync.PushSessionManager.sweepExpired]: marking the
     * LOADING row deleted lets the regular delete pipeline reclaim slots in
     * managed storage; slots in the large-file destination are deleted here.
     */
    suspend fun discardPushPrepared(pasteId: Long): Result<Unit> =
        withContext(NonCancellable) {
            deleteUnfinishedReceiveFiles(pasteDao, userDataPathProvider, pasteId)
            var lastFailure: Throwable? = null
            repeat(DISCARD_PUSH_PREPARED_ATTEMPTS) { attempt ->
                val result = pasteDao.markDeleteFailedReceive(pasteId)
                if (result.isSuccess) return@withContext result
                lastFailure = result.exceptionOrNull()
                if (attempt < DISCARD_PUSH_PREPARED_ATTEMPTS - 1) {
                    delay(DISCARD_PUSH_PREPARED_RETRY_DELAY)
                }
            }
            Result.failure(lastFailure ?: IllegalStateException("Failed to discard prepared paste $pasteId"))
        }
}
