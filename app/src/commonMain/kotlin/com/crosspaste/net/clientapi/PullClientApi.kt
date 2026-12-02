package com.crosspaste.net.clientapi

import com.crosspaste.config.CommonConfigManager
import com.crosspaste.dto.pull.PullFileRequest
import com.crosspaste.exception.StandardErrorCode
import com.crosspaste.net.PasteClient
import com.crosspaste.net.exception.ExceptionHandler
import com.crosspaste.paste.PasteData
import com.crosspaste.utils.buildUrl
import io.github.oshai.kotlinlogging.KotlinLogging
import io.ktor.client.call.*
import io.ktor.client.statement.*
import io.ktor.http.*
import io.ktor.util.collections.ConcurrentSet
import io.ktor.util.reflect.*

class PullClientApi(
    private val pasteClient: PasteClient,
    private val configManager: CommonConfigManager,
    private val exceptionHandler: ExceptionHandler,
) {

    private val logger = KotlinLogging.logger {}

    // Peers that rejected an unencrypted pull with DECRYPT_FAIL because their
    // local enableEncryptSync setting requires encrypted transport. Caching per
    // peer avoids an extra plaintext round-trip on subsequent pulls/file chunks.
    private val encryptedPeers: MutableSet<String> = ConcurrentSet()

    private fun shouldEncrypt(targetAppInstanceId: String): Boolean =
        configManager.getCurrentConfig().enableEncryptSync || targetAppInstanceId in encryptedPeers

    private suspend inline fun requestWithEncryptFallback(
        targetAppInstanceId: String,
        execute: (Boolean) -> ClientApiResult,
    ): ClientApiResult {
        val encrypted = shouldEncrypt(targetAppInstanceId)
        val first = execute(encrypted)
        if (!encrypted &&
            first is FailureResult &&
            first.exception.match(StandardErrorCode.DECRYPT_FAIL)
        ) {
            encryptedPeers.add(targetAppInstanceId)
            return execute(true)
        }
        return first
    }

    suspend fun pullFile(
        pullFileRequest: PullFileRequest,
        targetAppInstanceId: String,
        toUrl: URLBuilder.() -> Unit,
    ): ClientApiResult =
        safeApiCall(logger, exceptionHandler) {
            suspend fun send(encrypted: Boolean): HttpResponse =
                pasteClient.post(
                    message = pullFileRequest,
                    messageType = typeInfo<PullFileRequest>(),
                    timeout = 50000L,
                    headersBuilder = {
                        append("targetAppInstanceId", targetAppInstanceId)
                        if (encrypted) {
                            append("secure", "1")
                        }
                    },
                    // pull file timeout is 50s
                    urlBuilder = {
                        toUrl()
                        buildUrl("pull", "file")
                    },
                )

            val encrypted = shouldEncrypt(targetAppInstanceId)
            val response = send(encrypted)
            if (response.status.value == 200) {
                return@safeApiCall result(response, "file", pullFileRequest)
            }
            val failResponse = runCatching { response.body<FailResponse>() }.getOrNull()
            if (!encrypted && failResponse?.errorCode == StandardErrorCode.DECRYPT_FAIL.toErrorCode().code) {
                encryptedPeers.add(targetAppInstanceId)
                return@safeApiCall result(send(true), "file", pullFileRequest)
            }
            failureResult(response.status.value, failResponse, "file", pullFileRequest)
        }

    suspend fun pullIcon(
        source: String,
        toUrl: URLBuilder.() -> Unit,
    ): ClientApiResult =
        safeApiCall(logger, exceptionHandler) {
            val response =
                pasteClient.get(
                    timeout = 50000L,
                    urlBuilder = {
                        toUrl()
                        buildUrl("pull", "icon", source)
                    },
                )
            result(response, "icon", response.request.url)
        }

    @Suppress("unused")
    suspend fun pullLatestPaste(
        targetAppInstanceId: String,
        toUrl: URLBuilder.() -> Unit,
    ): ClientApiResult =
        requestWithEncryptFallback(targetAppInstanceId) { encrypted ->
            request(logger, exceptionHandler, request = {
                pasteClient.get(
                    headersBuilder = {
                        append("targetAppInstanceId", targetAppInstanceId)
                        if (encrypted) {
                            append("secure", "1")
                        }
                    },
                    urlBuilder = {
                        toUrl()
                        buildUrl("pull", "paste")
                    },
                )
            }) { response ->
                response.body<PasteData>().copy(remote = true)
            }
        }

    suspend fun pullPasteBatch(
        targetAppInstanceId: String,
        createTime: Long?,
        limit: Long,
        toUrl: URLBuilder.() -> Unit,
    ): ClientApiResult =
        requestWithEncryptFallback(targetAppInstanceId) { encrypted ->
            request(logger, exceptionHandler, request = {
                pasteClient.get(
                    headersBuilder = {
                        append("targetAppInstanceId", targetAppInstanceId)
                        if (encrypted) {
                            append("secure", "1")
                        }
                    },
                    urlBuilder = {
                        toUrl()
                        buildUrl("pull", "pasteBatch")
                        if (createTime != null) {
                            parameters.append("createTime", createTime.toString())
                        }
                        parameters.append("limit", limit.toString())
                    },
                )
            }) { response ->
                response.body<List<PasteData>>().map { it.copy(remote = true) }
            }
        }

    suspend fun pullPasteBatchById(
        targetAppInstanceId: String,
        afterId: Long,
        limit: Long,
        toUrl: URLBuilder.() -> Unit,
    ): ClientApiResult =
        requestWithEncryptFallback(targetAppInstanceId) { encrypted ->
            request(logger, exceptionHandler, request = {
                pasteClient.get(
                    headersBuilder = {
                        append("targetAppInstanceId", targetAppInstanceId)
                        if (encrypted) {
                            append("secure", "1")
                        }
                    },
                    urlBuilder = {
                        toUrl()
                        buildUrl("pull", "pasteBatchById")
                        parameters.append("afterId", afterId.toString())
                        parameters.append("limit", limit.toString())
                    },
                )
            }) { response ->
                response.body<List<PasteData>>().map { it.copy(remote = true) }
            }
        }

    private suspend fun result(
        response: HttpResponse,
        api: String,
        key: Any,
    ): ClientApiResult =
        if (response.status.value == 200) {
            logger.debug { "Success to pull $api" }
            SuccessResult(response.bodyAsChannel())
        } else {
            val failResponse = runCatching { response.body<FailResponse>() }.getOrNull()
            failureResult(response.status.value, failResponse, api, key)
        }

    private fun failureResult(
        statusCode: Int,
        failResponse: FailResponse?,
        api: String,
        key: Any,
    ): ClientApiResult {
        val errorCode =
            if (api == "file") {
                StandardErrorCode.PULL_FILE_CHUNK_TASK_FAIL
            } else {
                StandardErrorCode.PULL_ICON_TASK_FAIL
            }
        val detail =
            if (failResponse != null) {
                "Fail to pull $api $key: $statusCode $failResponse"
            } else {
                "Fail to pull $api $key: $statusCode"
            }
        return createFailureResult(errorCode, detail)
    }
}
