package com.crosspaste.db.paste

import app.cash.sqldelight.Query
import app.cash.sqldelight.coroutines.asFlow
import com.crosspaste.Database
import com.crosspaste.app.AppInfo
import com.crosspaste.db.task.DelayedDeleteExtraInfo
import com.crosspaste.db.task.PasteTaskExtraInfo
import com.crosspaste.db.task.TaskType
import com.crosspaste.paste.PasteCollection
import com.crosspaste.paste.PasteData
import com.crosspaste.paste.PasteExportParam
import com.crosspaste.paste.PasteState
import com.crosspaste.paste.PasteType.Companion.INVALID_TYPE
import com.crosspaste.paste.SearchContentService
import com.crosspaste.paste.clear
import com.crosspaste.paste.item.PasteItem
import com.crosspaste.paste.item.PasteItemReader
import com.crosspaste.path.UserDataPathProvider
import com.crosspaste.task.TaskSubmitter
import com.crosspaste.utils.DateUtils
import com.crosspaste.utils.LoggerExtension.logExecutionTime
import com.crosspaste.utils.SharedJsonUtils
import com.crosspaste.utils.ioDispatcher
import io.github.oshai.kotlinlogging.KotlinLogging
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.catch
import kotlinx.coroutines.flow.flowOn
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.withContext

class SqlPasteDao(
    private val appInfo: AppInfo,
    private val database: Database,
    private val pasteItemReader: PasteItemReader,
    private val searchContentService: SearchContentService,
    private val taskSubmitter: TaskSubmitter,
    private val userDataPathProvider: UserDataPathProvider,
) : PasteDao {

    private val logger = KotlinLogging.logger {}

    private val pasteDatabaseQueries = database.pasteDatabaseQueries

    private val markDeleteBatchNum = 50L

    override fun getNoDeletePasteDataBlock(id: Long): PasteData? =
        pasteDatabaseQueries
            .getPasteData(
                id,
                listOf(PasteState.LOADING.toLong(), PasteState.LOADED.toLong()),
                PasteData::mapper,
            ).executeAsOneOrNull()

    @Suppress("unused")
    override fun getNoDeletePasteDataFlow(id: Long): Flow<PasteData?> =
        pasteDatabaseQueries
            .getPasteData(
                id,
                listOf(PasteState.LOADING.toLong(), PasteState.LOADED.toLong()),
                PasteData::mapper,
            ).asFlow()
            .map { it.executeAsOneOrNull() }
            .catch { e ->
                logger.error(e) { "Error executing getNoDeletePasteDataFlow query: ${e.message}" }
                emit(null)
            }.flowOn(ioDispatcher)

    override suspend fun getNoDeletePasteData(id: Long): PasteData? =
        withContext(ioDispatcher) {
            getNoDeletePasteDataBlock(id)
        }

    override suspend fun filterExistingIds(ids: List<Long>): List<Long> {
        if (ids.isEmpty()) return emptyList()
        return withContext(ioDispatcher) {
            pasteDatabaseQueries.filterExistingIds(ids).executeAsList()
        }
    }

    override suspend fun getRemoteLoadingPasteIds(): List<Long> =
        withContext(ioDispatcher) {
            pasteDatabaseQueries.getRemoteLoadingPasteIds().executeAsList()
        }

    override suspend fun getDeletedPasteIds(): List<Long> =
        withContext(ioDispatcher) {
            pasteDatabaseQueries.getDeletedPasteIds().executeAsList()
        }

    override suspend fun getPendingDelayedDeleteDeadlines(pasteIds: List<Long>): Map<Long, Long> {
        if (pasteIds.isEmpty()) return emptyMap()
        return withContext(ioDispatcher) {
            val deadlines = mutableMapOf<Long, Long>()
            val seenPasteIds = HashSet<Long>()
            pasteIds.distinct().chunked(500).forEach { chunk ->
                database.pasteTaskDatabaseQueries
                    .getDeleteTasksByPasteDataIds(chunk)
                    .executeAsList()
                    .forEach { row ->
                        val pasteDataId = row.pasteDataId ?: return@forEach
                        if (!seenPasteIds.add(pasteDataId)) return@forEach
                        if (row.taskType == TaskType.DELAYED_DELETE_PASTE_TASK) {
                            val extraInfo =
                                runCatching {
                                    SharedJsonUtils.JSON.decodeFromString<PasteTaskExtraInfo>(row.extraInfo)
                                        as? DelayedDeleteExtraInfo
                                }.getOrNull()
                            if (extraInfo != null) {
                                deadlines[pasteDataId] = extraInfo.executeAfter
                            }
                        }
                    }
            }
            deadlines
        }
    }

    override suspend fun getLoadingPasteData(id: Long): PasteData? =
        withContext(ioDispatcher) {
            pasteDatabaseQueries
                .getPasteData(
                    id,
                    listOf(PasteState.LOADING.toLong()),
                    PasteData::mapper,
                ).executeAsOneOrNull()
        }

    override fun getLoadedPasteDataBlock(id: Long): PasteData? =
        pasteDatabaseQueries
            .getPasteData(
                id,
                listOf(PasteState.LOADED.toLong()),
                PasteData::mapper,
            ).executeAsOneOrNull()

    override suspend fun getLatestLoadedPasteData(): PasteData? =
        withContext(ioDispatcher) {
            pasteDatabaseQueries
                .getLatestLoadedPasteData(PasteData::mapper)
                .executeAsOneOrNull()
        }

    override suspend fun getDeletePasteData(id: Long): PasteData? =
        withContext(ioDispatcher) {
            pasteDatabaseQueries
                .getPasteData(
                    id,
                    listOf(PasteState.DELETED.toLong()),
                    PasteData::mapper,
                ).executeAsOneOrNull()
        }

    override suspend fun createPasteData(
        pasteData: PasteData,
        pasteState: Int?,
    ): Long =
        withContext(ioDispatcher) {
            database.transactionWithResult {
                pasteDatabaseQueries.createPasteDataEntity(
                    pasteData.appInstanceId,
                    pasteData.favorite,
                    pasteData.pasteAppearItem?.toStoredJson(),
                    pasteData.pasteCollection.toStoredJson(),
                    pasteData.pasteType.toLong(),
                    pasteData.source,
                    pasteData.size,
                    pasteData.hash,
                    pasteData.createTime,
                    searchContentService.createSearchContent(
                        pasteData.source,
                        pasteData.pasteAppearItem?.let { pasteItemReader.getSearchContent(it) },
                    ),
                    (pasteState ?: pasteData.pasteState).toLong(),
                    pasteData.remote,
                )
                pasteDatabaseQueries.getLastId().executeAsOne()
            }
        }

    override suspend fun updateFilePath(pasteData: PasteData) {
        withContext(ioDispatcher) {
            pasteDatabaseQueries.updateRemotePasteDataWithFile(
                pasteData.pasteAppearItem?.toStoredJson(),
                pasteData.pasteCollection.toStoredJson(),
                searchContentService.createSearchContent(
                    pasteData.source,
                    pasteData.pasteAppearItem?.let { pasteItemReader.getSearchContent(it) },
                ),
                pasteData.id,
            )
        }
    }

    private suspend fun batchMarkDelete(doQuery: () -> Query<Long>) =
        withContext(ioDispatcher) {
            taskSubmitter.submit {
                var idList: List<Long>
                do {
                    idList =
                        database.transactionWithResult {
                            val ids = doQuery().executeAsList()
                            if (ids.isNotEmpty()) {
                                settleDeletedReceipts(ids)
                                pasteDatabaseQueries.markDeletePasteData(ids)
                                addDeletePasteTasks(ids)
                            }
                            ids
                        }
                } while (idList.isNotEmpty())
            }
        }

    override suspend fun markAllDeleteExceptTagged(): Result<Unit> =
        runCatching {
            batchMarkDelete {
                pasteDatabaseQueries.queryNoTag(markDeleteBatchNum)
            }
        }.onFailure { e ->
            logger.error(e) { "Mark all delete except tagged failed" }
        }

    override suspend fun markDeletePasteData(id: Long): Result<Unit> = markDelete(id, settleReceipt = true)

    override suspend fun markDeleteFailedReceive(id: Long): Result<Unit> = markDelete(id, settleReceipt = false)

    private fun settleDeletedReceipts(ids: List<Long>) {
        pasteDatabaseQueries.getPendingReceivesByLocalIds(ids).executeAsList().forEach {
            pasteDatabaseQueries.upsertRemotePasteCursor(it.appInstanceId, it.remotePasteId)
            pasteDatabaseQueries.completePasteReceive(it.appInstanceId, it.remotePasteId)
        }
    }

    private suspend fun markDelete(
        id: Long,
        settleReceipt: Boolean,
    ): Result<Unit> =
        withContext(ioDispatcher) {
            runCatching {
                taskSubmitter.submit {
                    database.transaction {
                        if (settleReceipt) settleDeletedReceipts(listOf(id))
                        pasteDatabaseQueries.markDeletePasteData(listOf(id))
                        addDeletePasteTasks(listOf(id))
                    }
                }
            }.onFailure { e ->
                logger.error(e) { "Mark delete paste data failed" }
            }
        }

    override suspend fun cutPasteData(
        id: Long,
        delayMillis: Long,
    ) {
        withContext(ioDispatcher) {
            runCatching {
                taskSubmitter.submit {
                    database.transaction {
                        settleDeletedReceipts(listOf(id))
                        pasteDatabaseQueries.markDeletePasteData(listOf(id))
                        addDelayedDeletePasteTask(id, delayMillis)
                    }
                }
            }.onFailure { e ->
                logger.error(e) { "Cut paste data failed" }
            }
        }
    }

    override suspend fun deletePasteData(id: Long) {
        withContext(ioDispatcher) {
            getDeletePasteData(id)?.let {
                it.clear(userDataPathProvider)
                database.transaction {
                    database.tagDatabaseQueries.deletePasteTagsByPasteIds(listOf(id))
                    pasteDatabaseQueries.deletePasteData(listOf(id))
                }
            }
        }
    }

    @Suppress("unused")
    override fun getPasteDataFlow(limit: Long): Flow<List<PasteData>> =
        pasteDatabaseQueries
            .getPasteDataListLimit(limit, PasteData::mapper)
            .asFlow()
            .map { it.executeAsList() }
            .catch { e ->
                logger.error(e) { "Error executing getPasteDataFlow query: ${e.message}" }
                emit(listOf())
            }.flowOn(ioDispatcher)

    override fun getSameHashPasteDataIds(
        hash: String,
        pasteType: Int,
        excludeId: Long,
    ): List<Long> =
        pasteDatabaseQueries
            .getSameHashPasteDataIds(
                hash,
                pasteType.toLong(),
                DateUtils.getOffsetDay(days = -1),
                excludeId,
            ).executeAsList()

    override fun getRecentSameHashLocalPasteId(
        hash: String,
        pasteType: Int,
        minCreateTime: Long,
        maxCreateTime: Long,
        excludeId: Long,
    ): Long? =
        pasteDatabaseQueries
            .getRecentSameHashLocalPasteId(
                hash,
                pasteType.toLong(),
                minCreateTime,
                maxCreateTime,
                excludeId,
            ).executeAsOneOrNull()

    override suspend fun markDeleteByCleanTime(
        cleanTime: Long,
        pasteType: Int?,
    ) {
        batchMarkDelete {
            pasteDatabaseQueries.queryByCleanTime(cleanTime, pasteType?.toLong(), markDeleteBatchNum)
        }
    }

    override suspend fun getActiveCount(): Long =
        withContext(ioDispatcher) {
            pasteDatabaseQueries.getActiveCount().executeAsOne()
        }

    override suspend fun getSize(allOrTagged: Boolean): Long =
        withContext(ioDispatcher) {
            if (allOrTagged) {
                pasteDatabaseQueries.getSize().executeAsOne().SUM ?: 0L
            } else {
                pasteDatabaseQueries.getTaggedSize().executeAsOne().SUM ?: 0L
            }
        }

    override suspend fun getMinPasteDataCreateTime(): Long? =
        withContext(ioDispatcher) {
            pasteDatabaseQueries.getMinCreateTime().executeAsOneOrNull()?.MIN
        }

    override suspend fun updateCreateTime(id: Long): Unit =
        withContext(ioDispatcher) {
            pasteDatabaseQueries.updateCreateTime(id = id, time = DateUtils.nowEpochMilliseconds())
        }

    override suspend fun updatePasteContent(
        expectedPasteData: PasteData,
        pasteItem: PasteItem,
        pasteCollection: PasteCollection,
        pasteSearchContent: String,
        addedSize: Long,
        expectedHash: String,
    ): Boolean =
        withContext(ioDispatcher) {
            database.transactionWithResult {
                pasteDatabaseQueries.updatePasteContent(
                    id = expectedPasteData.id,
                    pasteAppearItem = pasteItem.toStoredJson(),
                    pasteCollection = pasteCollection.toStoredJson(),
                    pasteSearchContent = pasteSearchContent,
                    addedSize = addedSize,
                    hash = pasteItem.hash,
                    expectedHash = expectedHash,
                    expectedPasteAppearItem =
                        expectedPasteData.pasteAppearItem?.toStoredJson()
                            ?: return@transactionWithResult false,
                    expectedPasteCollection = expectedPasteData.pasteCollection.toStoredJson(),
                )
                pasteDatabaseQueries.change().executeAsOne() > 0
            }
        }

    override suspend fun updatePasteAppearItemIfUnchanged(
        expectedPasteData: PasteData,
        pasteItem: PasteItem,
        pasteSearchContent: String,
        addedSize: Long,
    ): Boolean =
        withContext(ioDispatcher) {
            database.transactionWithResult {
                pasteDatabaseQueries.updatePasteAppearItemGuarded(
                    id = expectedPasteData.id,
                    pasteAppearItem = pasteItem.toStoredJson(),
                    pasteSearchContent = pasteSearchContent,
                    addedSize = addedSize,
                    hash = pasteItem.hash,
                    expectedHash = expectedPasteData.hash,
                    expectedPasteAppearItem =
                        expectedPasteData.pasteAppearItem?.toStoredJson()
                            ?: return@transactionWithResult false,
                )
                pasteDatabaseQueries.change().executeAsOne() > 0
            }
        }

    override suspend fun updatePasteState(
        id: Long,
        pasteState: Int,
    ) {
        withContext(ioDispatcher) {
            pasteDatabaseQueries.updatePasteDataState(pasteState.toLong(), id)
        }
    }

    override suspend fun getSizeByTimeLessThan(time: Long): Long =
        withContext(ioDispatcher) {
            pasteDatabaseQueries.getSizeByTimeLessThan(time).executeAsOne().SUM ?: 0L
        }

    override suspend fun findCleanTimeByCumulativeSize(targetSize: Long): Long? =
        withContext(ioDispatcher) {
            var cumulativeSize = 0L
            var afterTime = -1L
            var afterId = -1L
            val batchSize = 500L
            while (true) {
                val batch =
                    pasteDatabaseQueries
                        .getOldestUntaggedCreateTimeAndSize(afterTime, afterId, batchSize)
                        .executeAsList()
                if (batch.isEmpty()) break
                for (row in batch) {
                    cumulativeSize += row.size
                    if (cumulativeSize >= targetSize) {
                        return@withContext row.createTime
                    }
                }
                val last = batch.last()
                afterTime = last.createTime
                afterId = last.id
            }
            null
        }

    private fun createSearchPasteQuery(
        searchTerms: List<String>,
        local: Boolean? = null,
        pasteTypeList: List<Int> = listOf(),
        sort: Boolean = true,
        tagId: Long? = null,
        limit: Int,
    ): Query<PasteData> {
        val appInstanceId: String? = local?.let { appInfo.appInstanceId }
        // filterByPasteType=true (list empty) → skip type filter, return all types.
        // filterByPasteType=false (list non-empty) → apply IN clause for OR-matching multiple types.
        // A dummy value is used when the list is empty because SQLDelight's IN clause requires a non-empty collection.
        val filterByPasteType = pasteTypeList.isEmpty()
        val pasteTypeLongList = pasteTypeList.ifEmpty { listOf(INVALID_TYPE.type) }.map { it.toLong() }

        return if (searchTerms.isNotEmpty()) {
            val searchQuery = pasteSearchFtsQuery(searchTerms)
            logger.info { "Creating paste query: $searchQuery" }

            pasteDatabaseQueries.complexSearch(
                local = local == true,
                appInstanceId = appInstanceId,
                filterByPasteType = filterByPasteType,
                pasteType = pasteTypeLongList,
                searchQuery = searchQuery,
                sort = sort,
                tagId = tagId,
                number = limit.toLong(),
                mapper = PasteData::mapper,
            )
        } else {
            logger.info { "Creating paste simpleSearch" }

            // Two fixed-direction queries so the list can use its createTime index
            if (sort) {
                pasteDatabaseQueries.simpleSearch(
                    local = local == true,
                    appInstanceId = appInstanceId,
                    filterByPasteType = filterByPasteType,
                    pasteType = pasteTypeLongList,
                    tagId = tagId,
                    number = limit.toLong(),
                    mapper = PasteData::mapper,
                )
            } else {
                pasteDatabaseQueries.simpleSearchAsc(
                    local = local == true,
                    appInstanceId = appInstanceId,
                    filterByPasteType = filterByPasteType,
                    pasteType = pasteTypeLongList,
                    tagId = tagId,
                    number = limit.toLong(),
                    mapper = PasteData::mapper,
                )
            }
        }
    }

    override suspend fun searchPasteData(
        searchTerms: List<String>,
        local: Boolean?,
        pasteTypeList: List<Int>,
        sort: Boolean,
        tag: Long?,
        limit: Int,
    ): List<PasteData> =
        withContext(ioDispatcher) {
            logExecutionTime(logger, "searchPasteData") {
                logger.info { "Performing search for: $searchTerms" }
                createSearchPasteQuery(searchTerms, local, pasteTypeList, sort, tag, limit).executeAsList()
            }
        }

    override fun searchPasteDataFlow(
        searchTerms: List<String>,
        local: Boolean?,
        pasteTypeList: List<Int>,
        sort: Boolean,
        tag: Long?,
        limit: Int,
    ): Flow<List<PasteData>> =
        logExecutionTime(logger, "searchPasteData") {
            logger.info { "Performing search for: $searchTerms" }
            createSearchPasteQuery(searchTerms, local, pasteTypeList, sort, tag, limit)
                .asFlow()
                .map { it.executeAsList() }
                .catch { e ->
                    logger.error(e) {
                        "Error executing search query: ${e.message}\n" +
                            "searchTerms=$searchTerms local=$local " +
                            "pasteTypeList=$pasteTypeList sort=$sort"
                    }
                    emit(searchPasteData(listOf(), local, pasteTypeList, sort, tag, limit))
                }.flowOn(ioDispatcher)
        }

    override suspend fun searchBySource(source: String): List<PasteData> =
        withContext(ioDispatcher) {
            pasteDatabaseQueries
                .searchBySource(source, mapper = PasteData::mapper)
                .executeAsList()
        }

    override suspend fun getDistinctSources(): List<String> =
        withContext(ioDispatcher) {
            pasteDatabaseQueries
                .getDistinctSources(appInfo.appInstanceId)
                .executeAsList()
        }

    override suspend fun getPasteResourceInfo(tagged: Boolean?): PasteResourceInfo =
        withContext(ioDispatcher) {
            val taggedPasteIds: Set<Long>? =
                if (tagged != null) {
                    val ids = mutableSetOf<Long>()
                    batchReadPasteData(
                        readPasteDataList = { id, limit ->
                            pasteDatabaseQueries
                                .getBatchPasteData(id, limit, PasteData::mapper)
                                .executeAsList()
                        },
                        dealPasteData = { pasteData ->
                            val hasTags =
                                database.tagDatabaseQueries
                                    .getPasteTags(pasteData.id)
                                    .executeAsList()
                                    .isNotEmpty()
                            if (hasTags) ids.add(pasteData.id)
                        },
                    )
                    ids
                } else {
                    null
                }

            val builder = PasteResourceInfoBuilder()
            val doAdd: (PasteData) -> Unit = { pasteData ->
                val include =
                    when (tagged) {
                        null -> true
                        true -> taggedPasteIds?.contains(pasteData.id) == true
                        false -> taggedPasteIds?.contains(pasteData.id) != true
                    }
                if (include) {
                    pasteData.pasteAppearItem?.let {
                        builder.add(it)
                    }
                    for (item in pasteData.pasteCollection.pasteItems) {
                        builder.add(item)
                    }
                }
            }
            batchReadPasteData(
                readPasteDataList = { id, limit ->
                    pasteDatabaseQueries
                        .getBatchPasteData(id, limit, PasteData::mapper)
                        .executeAsList()
                },
                dealPasteData = doAdd,
            )
            builder.build()
        }

    override suspend fun batchReadPasteData(
        batchNum: Long,
        readPasteDataList: suspend (Long, Long) -> List<PasteData>,
        dealPasteData: (PasteData) -> Unit,
    ): Long =
        withContext(ioDispatcher) {
            var id = -1L
            var count = 0L
            do {
                val pasteDataList = readPasteDataList(id, batchNum)
                for (pasteData in pasteDataList) {
                    dealPasteData(pasteData)
                }
                count += pasteDataList.size
                pasteDataList.lastOrNull()?.id?.let { id = it }
            } while (pasteDataList.isNotEmpty())
            count
        }

    override suspend fun getExportPasteData(
        id: Long,
        limit: Long,
        pasteExportParam: PasteExportParam,
    ): List<PasteData> =
        withContext(ioDispatcher) {
            pasteDatabaseQueries
                .getBatchExportPasteData(
                    id,
                    pasteExportParam.types,
                    pasteExportParam.onlyTagged,
                    limit,
                    PasteData::mapper,
                ).executeAsList()
        }

    override suspend fun getExportNum(pasteExportParam: PasteExportParam): Long =
        withContext(ioDispatcher) {
            pasteDatabaseQueries
                .getExportNum(
                    pasteExportParam.types,
                    pasteExportParam.onlyTagged,
                ).executeAsOne()
        }

    override suspend fun getRecentPasteDataByAppInstanceId(limit: Long): List<PasteData> =
        withContext(ioDispatcher) {
            pasteDatabaseQueries
                .getRecentPasteDataByAppInstanceId(
                    appInfo.appInstanceId,
                    limit,
                    PasteData::mapper,
                ).executeAsList()
        }

    override suspend fun getRecentPasteDataAfterCreateTime(
        createTime: Long,
        limit: Long,
    ): List<PasteData> =
        withContext(ioDispatcher) {
            pasteDatabaseQueries
                .getRecentPasteDataAfterByCreateTime(
                    appInfo.appInstanceId,
                    createTime,
                    limit,
                    PasteData::mapper,
                ).executeAsList()
        }

    override suspend fun getRecentPasteDataAfterRemoteId(
        afterId: Long,
        limit: Long,
    ): List<PasteData> =
        withContext(ioDispatcher) {
            pasteDatabaseQueries
                .getRecentPasteDataAfterRemoteId(
                    appInfo.appInstanceId,
                    afterId,
                    limit,
                    PasteData::mapper,
                ).executeAsList()
        }

    override suspend fun getRemotePasteCursor(appInstanceId: String): Long? =
        withContext(ioDispatcher) {
            pasteDatabaseQueries.getRemotePasteCursor(appInstanceId).executeAsOneOrNull()
        }

    override suspend fun getRemotePasteCursors(): Map<String, Long> =
        withContext(ioDispatcher) {
            pasteDatabaseQueries.getRemotePasteCursors().executeAsList().associate {
                it.appInstanceId to
                    it.remotePasteId
            }
        }

    override suspend fun getPendingPasteReceives(appInstanceId: String): Map<Long, Long?> =
        withContext(ioDispatcher) {
            pasteDatabaseQueries
                .getPendingPasteReceives(appInstanceId)
                .executeAsList()
                .associate { it.remotePasteId to it.localPasteId }
        }

    override suspend fun getUnreceivedPasteIds(
        appInstanceId: String,
        remotePasteIds: List<Long>,
    ): Set<Long> =
        withContext(ioDispatcher) {
            database.transactionWithResult {
                val cursor = pasteDatabaseQueries.getRemotePasteCursor(appInstanceId).executeAsOneOrNull() ?: 0L
                val pending =
                    pasteDatabaseQueries
                        .getPendingPasteReceives(appInstanceId)
                        .executeAsList()
                        .associate { it.remotePasteId to it.localPasteId }
                remotePasteIds
                    .filter { id ->
                        if (id <= 0 || (id <= cursor && id !in pending)) {
                            false
                        } else {
                            val stored = pending[id]?.let { getNoDeletePasteDataBlock(it) }
                            if (stored?.pasteState == PasteState.LOADED) {
                                pasteDatabaseQueries.upsertRemotePasteCursor(appInstanceId, id)
                                pasteDatabaseQueries.completePasteReceive(appInstanceId, id)
                            }
                            stored == null
                        }
                    }.toSet()
            }
        }

    override suspend fun reservePasteReceives(
        appInstanceId: String,
        remotePasteIds: List<Long>,
    ) {
        withContext(ioDispatcher) {
            pasteDatabaseQueries.transaction {
                // A delayed response must not recreate a receipt the user just deleted.
                // Existing unfinished receipts remain even if a newer ID has completed.
                val cursor = pasteDatabaseQueries.getRemotePasteCursor(appInstanceId).executeAsOneOrNull() ?: 0L
                remotePasteIds.filter { it > cursor }.forEach {
                    pasteDatabaseQueries.reservePasteReceive(appInstanceId, it)
                }
            }
        }
    }

    override suspend fun bindPasteReceive(
        appInstanceId: String,
        remotePasteId: Long,
        localPasteId: Long,
    ) {
        withContext(ioDispatcher) {
            database.transaction {
                // Removed peers and already-settled receipts must not be recreated by late binding.
                if (pasteDatabaseQueries
                        .getPendingPasteReceives(appInstanceId)
                        .executeAsList()
                        .none { it.remotePasteId == remotePasteId }
                ) {
                    return@transaction
                }
                // User deletion can race the initial row creation before the pending ID is bound.
                if (getNoDeletePasteDataBlock(localPasteId) == null) {
                    pasteDatabaseQueries.upsertRemotePasteCursor(appInstanceId, remotePasteId)
                    pasteDatabaseQueries.completePasteReceive(appInstanceId, remotePasteId)
                } else {
                    pasteDatabaseQueries.bindPasteReceive(localPasteId, appInstanceId, remotePasteId)
                }
            }
        }
    }

    override suspend fun completePasteReceive(
        appInstanceId: String,
        remotePasteId: Long,
    ) {
        withContext(ioDispatcher) {
            pasteDatabaseQueries.transaction {
                pasteDatabaseQueries.upsertRemotePasteCursor(appInstanceId, remotePasteId)
                pasteDatabaseQueries.completePasteReceive(appInstanceId, remotePasteId)
            }
        }
    }

    override suspend fun deleteRemotePasteCursor(appInstanceId: String) {
        withContext(ioDispatcher) {
            pasteDatabaseQueries.transaction {
                pasteDatabaseQueries.deleteRemotePasteCursor(appInstanceId)
                pasteDatabaseQueries.deletePendingPasteReceives(appInstanceId)
            }
        }
    }

    override suspend fun getMaxCreateTimeByRemoteAppInstanceId(): Map<String, Long> =
        withContext(ioDispatcher) {
            pasteDatabaseQueries
                .getMaxCreateTimeByRemoteAppInstanceId()
                .executeAsList()
                .associate { row -> row.appInstanceId to row.maxCreateTime }
        }

    override suspend fun getPastePullCursorMaxCreateTimes(): Map<String, Long> =
        withContext(ioDispatcher) {
            pasteDatabaseQueries
                .getPastePullCursorMaxCreateTimes()
                .executeAsList()
                .associate { row -> row.appInstanceId to row.maxCreateTime }
        }

    override suspend fun upsertPastePullCursorMaxCreateTime(
        appInstanceId: String,
        maxCreateTime: Long,
    ) {
        withContext(ioDispatcher) {
            pasteDatabaseQueries.upsertPastePullCursorMaxCreateTime(
                appInstanceId = appInstanceId,
                maxCreateTime = maxCreateTime,
            )
        }
    }

    override suspend fun deletePastePullCursor(appInstanceId: String) {
        withContext(ioDispatcher) {
            pasteDatabaseQueries.deletePastePullCursor(appInstanceId)
        }
    }
}
