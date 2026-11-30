package com.crosspaste.net.plugin

import com.crosspaste.secure.SecureStore
import io.github.oshai.kotlinlogging.KLogger
import io.github.oshai.kotlinlogging.KotlinLogging
import io.ktor.client.*
import io.ktor.client.plugins.*
import io.ktor.client.request.*
import io.ktor.client.statement.*
import io.ktor.http.*
import io.ktor.util.*
import io.ktor.utils.io.*

class ClientDecryptPlugin(
    private val secureStore: SecureStore,
) : HttpClientPlugin<PluginConfig, ClientDecryptPlugin> {

    private val logger: KLogger = KotlinLogging.logger {}

    override val key = AttributeKey<ClientDecryptPlugin>("ClientDecryptPlugin")

    override fun prepare(block: PluginConfig.() -> Unit): ClientDecryptPlugin = this

    @OptIn(InternalAPI::class)
    override fun install(
        plugin: ClientDecryptPlugin,
        scope: HttpClient,
    ) {
        scope.receivePipeline.intercept(HttpReceivePipeline.Before) {
            val requestHeaders = it.call.request.headers
            requestHeaders["targetAppInstanceId"]?.let { appInstanceId ->
                val isEncryptedResponse =
                    it.headers["secure"] == "1" || requestHeaders["secure"] != null
                if (!isEncryptedResponse) {
                    return@let
                }
                if (!it.call.response.status
                        .isSuccess()
                ) {
                    return@intercept
                }
                logger.debug { "client decrypt $appInstanceId" }
                val byteReadChannel: ByteReadChannel = it.bodyAsChannel()

                val contentType = it.call.response.contentType()

                val processor = secureStore.getMessageProcessor(appInstanceId)

                if (contentType?.match(ContentType.Application.Json) == true) {
                    val decrypt = decryptJsonResponse(byteReadChannel, decrypt = processor::decrypt)

                    // Create a new ByteReadChannel to contain the decrypted content
                    val newChannel = ByteReadChannel(decrypt)
                    val responseData =
                        HttpResponseData(
                            it.status,
                            it.requestTime,
                            updateContentLength(it.headers, decrypt.size.toString()),
                            it.version,
                            newChannel,
                            it.coroutineContext,
                        )
                    proceedWith(DefaultHttpResponse(it.call, responseData))
                } else if (contentType?.match(ContentType.Application.OctetStream) == true) {
                    val byteArray =
                        decryptChunkedResponse(byteReadChannel, decrypt = processor::decrypt)
                    val contentLength = byteArray.size.toString()
                    val newChannel = ByteReadChannel(byteArray)
                    val responseData =
                        HttpResponseData(
                            it.status,
                            it.requestTime,
                            updateContentLength(it.headers, contentLength),
                            it.version,
                            newChannel,
                            it.coroutineContext,
                        )
                    proceedWith(DefaultHttpResponse(it.call, responseData))
                }
            }
        }
    }

    private fun updateContentLength(
        headers: Headers,
        newLength: String,
    ): Headers =
        Headers.build {
            appendAll(headers)
            remove(HttpHeaders.ContentLength)
            append(HttpHeaders.ContentLength, newLength)
        }
}
