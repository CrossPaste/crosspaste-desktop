package com.crosspaste.rustfixture

import com.crosspaste.app.AppFileType
import com.crosspaste.app.AppInfo
import com.crosspaste.db.DesktopDriverFactory
import com.crosspaste.db.createDatabase
import com.crosspaste.db.paste.SqlPasteDao
import com.crosspaste.db.paste.SqlPasteTagDao
import com.crosspaste.db.task.BaseExtraInfo
import com.crosspaste.db.task.DelayedDeleteExtraInfo
import com.crosspaste.db.task.ExecutionHistory
import com.crosspaste.db.task.PasteTaskExtraInfo
import com.crosspaste.db.task.PullExtraInfo
import com.crosspaste.db.task.SwitchLanguageInfo
import com.crosspaste.db.task.SyncExtraInfo
import com.crosspaste.db.task.TaskStatus
import com.crosspaste.paste.item.DefaultPasteItemReader
import com.crosspaste.utils.DesktopRtfUtils
import com.crosspaste.utils.HtmlUtils
import com.crosspaste.utils.SharedJsonUtils
import com.crosspaste.task.TaskSubmitter
import com.crosspaste.db.sync.HostInfo
import com.crosspaste.dto.notice.OversizePasteNotice
import com.crosspaste.dto.pairing.v3.PairingCancelV3
import com.crosspaste.dto.pairing.v3.PairingCommitAckV3
import com.crosspaste.dto.pairing.v3.PairingCommitV3
import com.crosspaste.dto.pairing.v3.PairingErrorV3
import com.crosspaste.dto.pairing.v3.PairingIntentV3
import com.crosspaste.dto.pairing.v3.PairingOfferV3
import com.crosspaste.dto.pairing.v3.PairingProofResponseV3
import com.crosspaste.dto.pairing.v3.PairingProofV3
import com.crosspaste.dto.pairing.v3.PairingV3ErrorCode
import com.crosspaste.dto.paste.SyncPasteCollection
import com.crosspaste.dto.paste.SyncPasteData
import com.crosspaste.dto.paste.SyncPasteLabel
import com.crosspaste.dto.pull.PullFileRequest
import com.crosspaste.dto.pull.WsPullFileRequest
import com.crosspaste.dto.push.PushCompleteResponse
import com.crosspaste.dto.push.PushPrepareResponse
import com.crosspaste.dto.secure.KeyExchangeRequest
import com.crosspaste.dto.secure.KeyExchangeResponse
import com.crosspaste.dto.secure.PairingRequest
import com.crosspaste.dto.secure.PairingResponse
import com.crosspaste.dto.secure.TrustConfirmRequest
import com.crosspaste.dto.secure.TrustConfirmResponse
import com.crosspaste.dto.secure.TrustRequest
import com.crosspaste.dto.secure.TrustResponse
import com.crosspaste.dto.sync.AuthenticatedControlRequest
import com.crosspaste.dto.sync.ControlChallenge
import com.crosspaste.dto.sync.ControlOperation
import com.crosspaste.dto.sync.EndpointInfo
import com.crosspaste.dto.sync.SyncInfo
import com.crosspaste.net.clientapi.FailResponse
import com.crosspaste.net.ws.WsAuthChallenge
import com.crosspaste.net.ws.WsAuthProof
import com.crosspaste.net.ws.WsAuthenticationCodec
import com.crosspaste.net.ws.WsEnvelope
import com.crosspaste.net.ws.WsEnvelopeHeader
import com.crosspaste.pairing.v3.OpenSslPakeEcOps
import com.crosspaste.pairing.v3.PairingTranscriptCodec
import com.crosspaste.pairing.v3.PairingV3InitiatorEngine
import com.crosspaste.pairing.v3.PairingV3
import com.crosspaste.pairing.v3.PakeContext
import com.crosspaste.pairing.v3.PakeEcOps
import com.crosspaste.pairing.v3.PakeRole
import com.crosspaste.pairing.v3.Spake2PakeProvider
import com.crosspaste.path.UserDataPathProvider
import com.crosspaste.paste.DesktopSearchContentService
import com.crosspaste.paste.PasteCollection
import com.crosspaste.paste.PasteData
import com.crosspaste.paste.PasteTag
import com.crosspaste.paste.PasteType
import com.crosspaste.paste.item.CreatePasteItemHelper.createColorPasteItem
import com.crosspaste.paste.item.CreatePasteItemHelper.createFilesPasteItem
import com.crosspaste.paste.item.CreatePasteItemHelper.createHtmlPasteItem
import com.crosspaste.paste.item.CreatePasteItemHelper.createImagesPasteItem
import com.crosspaste.paste.item.CreatePasteItemHelper.createRtfPasteItem
import com.crosspaste.paste.item.CreatePasteItemHelper.createTextPasteItem
import com.crosspaste.paste.item.CreatePasteItemHelper.createUrlPasteItem
import com.crosspaste.paste.item.PasteItem
import com.crosspaste.platform.Platform
import com.crosspaste.presist.DirFileInfoTree
import com.crosspaste.presist.FileInfoTree
import com.crosspaste.presist.SingleFileInfoTree
import com.crosspaste.secure.SecureKeyPair
import com.crosspaste.secure.SecureKeyPairSerializer
import com.crosspaste.secure.SecureMessageProcessor
import com.crosspaste.utils.CryptographyUtils
import com.crosspaste.utils.EncryptUtils
import com.crosspaste.utils.TxtRecordUtils
import com.crosspaste.utils.getCodecsUtils
import com.crosspaste.utils.getJsonUtils
import kotlinx.serialization.KSerializer
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import io.mockk.every
import io.mockk.mockk
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.delay
import com.crosspaste.db.secure.MemorySecureIO
import com.crosspaste.net.plugin.ServerEncryptPluginFactory
import com.crosspaste.secure.GeneralSecureStore
import com.crosspaste.utils.successResponse
import io.ktor.client.request.get
import io.ktor.client.request.header
import io.ktor.client.statement.bodyAsBytes
import io.ktor.server.application.install
import io.ktor.server.routing.get
import io.ktor.server.routing.routing
import io.ktor.server.testing.testApplication
import io.ktor.utils.io.writeFully
import java.nio.ByteBuffer
import okio.Path.Companion.toOkioPath
import com.crosspaste.utils.getFileUtils
import com.crosspaste.utils.FileNameNormalizer
import app.cash.sqldelight.db.QueryResult
import java.nio.file.Files
import java.io.File
import java.security.KeyFactory
import java.security.interfaces.ECPrivateKey
import java.security.spec.PKCS8EncodedKeySpec
import kotlin.test.Test

/**
 * Generates golden fixtures for the Rust rewrite (crosspaste-native-desktop).
 * Scratch file: not committed to this repo; a copy lives in the Rust repo under tools/fixture-gen.
 *
 * Run: CROSSPASTE_FIXTURE_OUT=<path>/fixtures.json ./gradlew app:desktopTest --tests "com.crosspaste.rustfixture.*"
 */
class ScratchRustFixtureGenTest {

    private val jsonUtils = getJsonUtils()
    private val json = jsonUtils.JSON
    private val codecs = getCodecsUtils()

    private val wire = mutableListOf<JsonObject>()
    private val stored = mutableListOf<JsonObject>()

    private fun bytes(
        len: Int,
        seed: Int,
    ) = ByteArray(len) { ((it * 31 + seed) and 0xff).toByte() }

    private fun <T> case(
        name: String,
        type: String,
        ser: KSerializer<T>,
        value: T,
    ) {
        val out = json.encodeToString(ser, value)
        wire += entry(name, type, out, out)
    }

    private fun <T> tolerant(
        name: String,
        type: String,
        ser: KSerializer<T>,
        input: String,
    ) {
        val out = json.encodeToString(ser, json.decodeFromString(ser, input))
        wire += entry(name, type, input, out)
    }

    private fun entry(
        name: String,
        type: String,
        input: String,
        output: String,
    ) = buildJsonObject {
        put("name", name)
        put("type", type)
        put("input", input)
        put("output", output)
    }

    private val tricky = "line1\nline2\t\"quoted\" \\ back \u0001\u001f\u007f é 中文 😀  "

    private fun items(): List<Pair<String, PasteItem>> {
        val tree: Map<String, FileInfoTree> =
            linkedMapOf(
                "report.pdf" to SingleFileInfoTree(1234, "aa11"),
                "photos" to
                    DirFileInfoTree(
                        linkedMapOf(
                            "b.png" to SingleFileInfoTree(20, "bb22"),
                            "a.png" to SingleFileInfoTree(10, "cc33"),
                        ),
                        30,
                        "dd44",
                    ),
            )
        return listOf(
            "text" to createTextPasteItem(listOf("public.utf8-plain-text", "text"), tricky),
            "text_no_ids" to createTextPasteItem(text = "hello"),
            "url" to
                createUrlPasteItem(
                    listOf("url"),
                    "  https://crosspaste.com/路径?q=1  ",
                    buildJsonObject { put("title", "CrossPaste 标题") },
                ),
            "html" to
                createHtmlPasteItem(
                    listOf("html"),
                    "<p style=\"color:red\">Hi <b>中文</b></p>",
                    buildJsonObject {
                        put("background", -16777216)
                        put("name", "my html")
                    },
                ),
            "html_no_extra" to createHtmlPasteItem(html = "<i>x</i>"),
            // Non-alphabetical extraInfo keys pin key order (serde_json `preserve_order`).
            "html_extra_unordered" to
                createHtmlPasteItem(
                    listOf("html"),
                    "<u>u</u>",
                    buildJsonObject {
                        put("z", 1)
                        put("a", 2)
                        put("name", "x")
                    },
                ),
            "text_extra_unordered" to
                createTextPasteItem(
                    listOf("text"),
                    "t",
                    buildJsonObject {
                        put("z", 1)
                        put("a", 2)
                    },
                ),
            "rtf" to createRtfPasteItem(listOf("rtf"), "{\\rtf1\\ansi Hello}", buildJsonObject { put("background", 255) }),
            "color" to createColorPasteItem(listOf("color"), -16744448),
            "files" to
                createFilesPasteItem(
                    listOf("files"),
                    null,
                    listOf("inst/2026-11-11/1/report.pdf", "inst/2026-11-11/1/photos"),
                    tree,
                    buildJsonObject { put("syncToDownload", true) },
                ),
            "images" to
                createImagesPasteItem(
                    listOf("image/png"),
                    "/tmp/base",
                    listOf("a.png"),
                    linkedMapOf("a.png" to SingleFileInfoTree(10, "cc33")),
                ),
        )
    }

    private fun addWireCases() {
        val items = items()
        items.forEach { (name, item) -> case("paste_item_$name", "PasteItem", PasteItem.serializer(), item) }
        tolerant(
            "paste_item_html_extra_object",
            "PasteItem",
            PasteItem.serializer(),
            """{"type":"html","identifiers":["html"],"hash":"h","html":"<b>x</b>","size":8,"extraInfo":{"background":1},"unknown":5}""",
        )
        tolerant(
            "paste_item_rtf_extra_bad_string",
            "PasteItem",
            PasteItem.serializer(),
            """{"type":"rtf","identifiers":[],"hash":"h","rtf":"r","size":1,"extraInfo":"not json"}""",
        )
        tolerant(
            "paste_item_text_unknown_key",
            "PasteItem",
            PasteItem.serializer(),
            """{"type":"text","identifiers":["a"],"hash":"h","size":1,"text":"t","future":{"x":[1,2]}}""",
        )

        val itemMap = items.toMap()
        val pasteData =
            PasteData(
                id = 42,
                appInstanceId = "app-1",
                favorite = true,
                pasteAppearItem = itemMap["html"],
                pasteCollection = PasteCollection(listOf(itemMap["text"]!!, itemMap["files"]!!)),
                pasteType = PasteType.HTML_TYPE.type,
                source = "Safari",
                size = 999,
                hash = "abc",
            )
        case("paste_data_full", "PasteData", PasteData.serializer(), pasteData)
        case(
            "paste_data_minimal",
            "PasteData",
            PasteData.serializer(),
            PasteData(appInstanceId = "app-2", pasteCollection = PasteCollection(listOf()), pasteType = 0, size = 0, hash = ""),
        )
        tolerant(
            "paste_data_missing_fields",
            "PasteData",
            PasteData.serializer(),
            """{"appInstanceId":"x","pasteType":1,"size":3,"hash":"h","extra":true}""",
        )
        case("paste_data_list", "PasteDataList", ListSerializer(PasteData.serializer()), listOf(pasteData))

        case(
            "sync_paste_data",
            "SyncPasteData",
            SyncPasteData.serializer(),
            SyncPasteData(
                id = "sid",
                appInstanceId = "app-1",
                pasteId = 7,
                pasteType = 0,
                source = null,
                size = 5,
                hash = "h",
                favorite = false,
                pasteAppearItem = itemMap["text_no_ids"],
                pasteCollection = SyncPasteCollection(listOf(itemMap["color"]!!)),
                labels = linkedSetOf(SyncPasteLabel("l2", -65536, "Work"), SyncPasteLabel("l1", 255, "个人")),
            ),
        )
        case("paste_tag", "PasteTag", PasteTag.serializer(), PasteTag(3, "tag", 0xFFFF3B30, 4))

        case("oversize_file", "OversizePasteNotice", OversizePasteNotice.serializer(), OversizePasteNotice(OversizePasteNotice.Reason.FILE_TOO_LARGE, "big.iso", 5_000_000_000, 1_073_741_824))
        case("oversize_total", "OversizePasteNotice", OversizePasteNotice.serializer(), OversizePasteNotice(OversizePasteNotice.Reason.TOTAL_TOO_LARGE, null, 10, 5))

        case("pairing_cancel_v3", "PairingCancelV3", PairingCancelV3.serializer(), PairingCancelV3(bytes(16, 1)))
        case("pairing_commit_ack_v3", "PairingCommitAckV3", PairingCommitAckV3.serializer(), PairingCommitAckV3(bytes(16, 2), bytes(32, 3), bytes(32, 4)))
        case("pairing_commit_v3", "PairingCommitV3", PairingCommitV3.serializer(), PairingCommitV3(bytes(16, 5), bytes(32, 6), bytes(32, 7)))
        PairingV3ErrorCode.entries.forEach {
            case("pairing_error_v3_${it.name.lowercase()}", "PairingErrorV3", PairingErrorV3.serializer(), PairingErrorV3(it))
        }
        tolerant("pairing_error_v3_unknown_key", "PairingErrorV3", PairingErrorV3.serializer(), """{"code":"PAIRING_REJECTED","detail":"x"}""")
        case(
            "pairing_intent_v3",
            "PairingIntentV3",
            PairingIntentV3.serializer(),
            PairingIntentV3(3, bytes(16, 8), "init-id", "target-id", "张三的 MacBook", bytes(65, 9), bytes(65, 10), bytes(32, 11), listOf("P256-SPAKE2-HKDF-SHA256", "x"), bytes(71, 12)),
        )
        case(
            "pairing_offer_v3",
            "PairingOfferV3",
            PairingOfferV3.serializer(),
            PairingOfferV3(3, "P256-SPAKE2-HKDF-SHA256", bytes(16, 13), bytes(32, 14), 2, 1_762_000_000_000, "init-id", "acc-id", bytes(65, 15), bytes(65, 16), bytes(32, 17), bytes(65, 18), bytes(70, 19)),
        )
        case("pairing_proof_v3", "PairingProofV3", PairingProofV3.serializer(), PairingProofV3(bytes(16, 20), 2, bytes(65, 21), bytes(32, 22), bytes(32, 23), bytes(72, 24)))
        case("pairing_proof_response_v3", "PairingProofResponseV3", PairingProofResponseV3.serializer(), PairingProofResponseV3(bytes(16, 25), bytes(32, 26), bytes(32, 27), bytes(1, 28)))

        case("pull_file_request", "PullFileRequest", PullFileRequest.serializer(), PullFileRequest(9_000_000_000, 3))
        case("ws_pull_chunk", "WsPullFileRequest", WsPullFileRequest.serializer(), WsPullFileRequest.ChunkRequest(1, 2))
        case("ws_pull_whole", "WsPullFileRequest", WsPullFileRequest.serializer(), WsPullFileRequest.WholeFileRequest(5, "hh", "a.txt", "dir/a.txt"))
        tolerant("ws_pull_whole_defaults", "WsPullFileRequest", WsPullFileRequest.serializer(), """{"mode":"whole","fileName":"a.txt"}""")

        case("push_complete", "PushCompleteResponse", PushCompleteResponse.serializer(), PushCompleteResponse(listOf(1, 5)))
        case("push_prepare", "PushPrepareResponse", PushPrepareResponse.serializer(), PushPrepareResponse(1, 3, 1048576, "tok", true))
        tolerant("push_prepare_no_need_icon", "PushPrepareResponse", PushPrepareResponse.serializer(), """{"pasteId":1,"chunkCount":0,"chunkSize":0,"sessionToken":"t"}""")

        case("key_exchange_request", "KeyExchangeRequest", KeyExchangeRequest.serializer(), KeyExchangeRequest(bytes(65, 30), bytes(65, 31), 1_762_000_000_001, bytes(64, 32)))
        case("key_exchange_response", "KeyExchangeResponse", KeyExchangeResponse.serializer(), KeyExchangeResponse(bytes(65, 33), bytes(65, 34), 1_762_000_000_002, bytes(64, 35)))
        val pairingRequest = PairingRequest(bytes(65, 36), bytes(65, 37), 123456, 1_762_000_000_003)
        val pairingResponse = PairingResponse(bytes(65, 38), bytes(65, 39), 1_762_000_000_004)
        case("pairing_request", "PairingRequest", PairingRequest.serializer(), pairingRequest)
        case("pairing_response", "PairingResponse", PairingResponse.serializer(), pairingResponse)
        case("trust_request", "TrustRequest", TrustRequest.serializer(), TrustRequest(pairingRequest, bytes(64, 40)))
        case("trust_response", "TrustResponse", TrustResponse.serializer(), TrustResponse(pairingResponse, bytes(64, 41)))
        case("trust_confirm_request", "TrustConfirmRequest", TrustConfirmRequest.serializer(), TrustConfirmRequest(5, bytes(64, 42)))
        case("trust_confirm_response", "TrustConfirmResponse", TrustConfirmResponse.serializer(), TrustConfirmResponse(6, bytes(0, 43)))

        case("control_challenge", "ControlChallenge", ControlChallenge.serializer(), ControlChallenge(bytes(16, 44), bytes(32, 45)))
        ControlOperation.entries.forEach {
            case("control_request_${it.name.lowercase()}", "AuthenticatedControlRequest", AuthenticatedControlRequest.serializer(), AuthenticatedControlRequest(bytes(16, 46), bytes(32, 47), "target", it))
        }

        val syncInfo = syncInfo()
        case("sync_info", "SyncInfo", SyncInfo.serializer(), syncInfo)
        case("endpoint_info", "EndpointInfo", EndpointInfo.serializer(), syncInfo.endpointInfo)
        case("app_info_no_pairing_version", "AppInfo", AppInfo.serializer(), AppInfo("id", "2.3.1", "Unknown", "user"))
        tolerant("host_info_no_last_seen", "HostInfo", HostInfo.serializer(), """{"networkPrefixLength":24,"hostAddress":"10.0.0.2"}""")

        case(
            "ws_envelope_header_full",
            "WsEnvelopeHeader",
            WsEnvelopeHeader.serializer(),
            WsEnvelopeHeader("paste_push", true, true, "req", "sess", 9, bytes(32, 48), 3, listOf("a", "b")),
        )
        case("ws_envelope_header_minimal", "WsEnvelopeHeader", WsEnvelopeHeader.serializer(), WsEnvelopeHeader("heartbeat"))
        tolerant("ws_envelope_header_legacy", "WsEnvelopeHeader", WsEnvelopeHeader.serializer(), """{"type":"sync_info","hasPayload":true}""")
        case("ws_auth_challenge", "WsAuthChallenge", WsAuthChallenge.serializer(), WsAuthChallenge("sess", bytes(32, 49), 3, linkedSetOf("paste_push_ack")))
        tolerant("ws_auth_challenge_legacy", "WsAuthChallenge", WsAuthChallenge.serializer(), """{"sessionId":"s","nonce":"AAEC"}""")
        case("ws_auth_proof", "WsAuthProof", WsAuthProof.serializer(), WsAuthProof(bytes(32, 50), null, emptySet()))
        case("fail_response", "FailResponse", FailResponse.serializer(), FailResponse(2001, "msg"))
        tolerant("fail_response_no_message", "FailResponse", FailResponse.serializer(), """{"errorCode":1}""")
    }

    private fun syncInfo() =
        SyncInfo(
            AppInfo("app-1", "2.3.1", "2767", "geek", 3),
            EndpointInfo(
                "device-1",
                "Geek 的 Mac",
                Platform("Macos", "aarch64", 64, "27.2"),
                listOf(HostInfo(24, "192.168.0.10", 1_762_000_000_000), HostInfo(64, "fe80::1", 0)),
                13129,
            ),
        )

    private fun addStoredCases() {
        items().forEach { (name, item) ->
            val out = item.toStoredJson()
            stored += entry("stored_item_$name", "PasteItem", out, out)
        }
        val tolerantItems =
            listOf(
                "stored_item_empty_ids" to """{"type":0,"identifiers":"","hash":"h","size":1,"text":"t"}""",
                "stored_item_extra_string" to """{"type":2,"identifiers":"a,b","hash":"h","size":1,"html":"x","extraInfo":"{\"background\":5}"}""",
                "stored_item_type_string" to """{"type":"6","identifiers":"c","hash":"-1","size":8,"color":"-1"}""",
            )
        // The stored count is not trusted: decoding recomputes it from the file tree.
        val filesStored = json.parseToJsonElement(items().toMap()["files"]!!.toStoredJson()) as JsonObject
        val wrongCount = JsonObject(filesStored + ("count" to JsonPrimitive(99))).toString()
        (tolerantItems + ("stored_item_files_wrong_count" to wrongCount)).forEach { (name, input) ->
            stored += entry(name, "PasteItem", input, PasteItem.fromStoredJson(input)!!.toStoredJson())
        }
        val itemMap = items().toMap()
        val pasteData =
            PasteData(
                appInstanceId = "app-1",
                favorite = true,
                pasteAppearItem = itemMap["url"],
                pasteCollection = PasteCollection(listOf(itemMap["images"]!!)),
                pasteType = PasteType.URL_TYPE.type,
                source = "Chrome",
                size = 10,
                hash = "h",
            )
        stored += entry("stored_paste_data", "PasteData", pasteData.toStoredJson(), pasteData.toStoredJson())
        val noAppear = pasteData.copy(pasteAppearItem = null, source = null)
        stored += entry("stored_paste_data_no_appear", "PasteData", noAppear.toStoredJson(), noAppear.toStoredJson())
    }

    private fun hashes(): JsonArray =
        buildJsonArray {
            for (len in 0..40) {
                val b = bytes(len, 7)
                add(buildJsonObject { put("base64", codecs.base64Encode(b)); put("hash", codecs.hash(b)) })
            }
            listOf(bytes(1000, 3), "hello".encodeToByteArray(), tricky.encodeToByteArray()).forEach { b ->
                add(buildJsonObject { put("base64", codecs.base64Encode(b)); put("hash", codecs.hash(b)) })
            }
        }

    private fun hashArrays(): JsonArray =
        buildJsonArray {
            listOf(
                arrayOf(),
                arrayOf("a"),
                arrayOf("a", "b", "c"),
                arrayOf("", "x"),
                arrayOf("中文", "😀", tricky),
            ).forEach { arr ->
                add(
                    buildJsonObject {
                        put("items", JsonArray(arr.map { JsonPrimitive(it) }))
                        put("hash", codecs.hashByArray(arr))
                    },
                )
            }
        }

    private fun txtRecords(): JsonArray =
        buildJsonArray {
            listOf(16, 128).forEach { chunk ->
                val dict = TxtRecordUtils.encodeToTxtRecordDict(syncInfo(), chunk)
                add(
                    buildJsonObject {
                        put("chunkSize", chunk)
                        put("dict", JsonObject(dict.mapValues { JsonPrimitive(it.value) }))
                    },
                )
            }
        }

    // Search index words. CJK and Hangul inputs are left out on purpose: the Rust segmenter
    // differs there (see docs/rewrite/divergences/capture.md).
    private fun searchTerms(): JsonArray =
        buildJsonArray {
            val service = DesktopSearchContentService()
            listOf(
                "Hello, world! hello",
                "mail foo@bar.com today",
                "https://example.com/path?q=1&r=two#frag",
                "version 2.1.0.2271 costs \$3.14 or 1,000.50",
                "don't stop c++ a-b say\"hi\" snake_case camelCase",
                "  leading\ttabs\nand\r\nnewlines  ",
                "emoji 😀 rocket🚀 ok",
                "superscript x² and ½ and Ⅻ",
                "Straße ÉCOLE naïve café",
                "Привет мир Γειά σου",
                "مرحبا بالعالم שלום",
                "/Users/geekcat/crosspaste/release-2.1.0.zip",
                "#tag @mention 100% ~tilde",
                "",
                "...!!!",
            ).forEach { input ->
                add(
                    buildJsonObject {
                        put("input", input)
                        put("terms", JsonArray(service.createSearchTerms(input).map { JsonPrimitive(it) }))
                        put("content", service.createSearchContent("Source App", input))
                    },
                )
            }
        }

    private val htmlInputs =
        listOf(
            "<p>Hello <b>world</b></p>",
            "<html><head><title>T</title><meta charset=\"utf-8\"></head><body><p>a</p>\n<p>b</p></body></html>",
            "line1<br>line2<br/>line3",
            "<div>x &amp; y &lt;z&gt; &nbsp;nbsp &copy; &#20013;</div>",
            "<script>var a = 1;</script><style>p{}</style><p>visible</p><noscript>ns</noscript>",
            "<ul><li>one</li><li>two</li></ul><table><tr><td>c1</td><td>c2</td></tr></table>",
            "<pre>  keep\n  spaces  </pre>",
            "literal \\n backslash-n and a\\<b>n</b>",
            "<p>中文 段落</p><p>第二段</p>",
            "<!-- comment --><textarea>ta</textarea><title>in body</title>",
            "plain text without tags",
            "",
            "<p></p><br>",
            "<meta charset=\"utf-8\"><span style=\"color:red\">Word</span><o:p></o:p>",
            "<a href=\"https://e.com\">link</a> tail",
            "<frameset><frame src=\"a.html\"></frameset>",
            "<noscript><p>ns para</p></noscript>after",
            "<svg><text>svg text</text></svg><math><mi>x</mi></math>",
            "<p>x</p><noscript><p>ns</p></noscript>y",
            "x<noscript><img src=\"a\"></noscript>y",
            "a<pre>\n\ncode</pre>",
            "a<pre><br>b</pre>",
            """a<pre>\ncode</pre>""",
            "a<textarea>\n\nx</textarea>",
            "<p>a\r\nb</p>",
            "<svg><style>p{}</style></svg>",
            "<svg><script>x</script>y</svg>",
            "<svg><script><p>a</p></script>y</svg>",
            "<p>x</p><noscript><svg><script>s</script></svg>y</noscript>z",
            "<math><annotation-xml encoding=\"text/html\"><script>x</script></annotation-xml>y</math>",
            "a<iframe>if</iframe>b<xmp>x&lt;</xmp>c<noembed>ne</noembed>d<noframes>nf</noframes>e",
            "<math><script>ms</script><style>mst</style></math><svg><style>ss</style></svg>",
            "<p>a\rb</p>",
        )

    private val rtfInputs =
        listOf(
            "{\\rtf1\\ansi\\deff0 {\\fonttbl {\\f0 Times;}}\\f0 Hello \\b bold\\b0  world\\par next}",
            "{\\rtf1\\ansi\\ansicpg1252\\cocoartf2822\n{\\fonttbl\\f0\\fswiss\\fcharset0 Helvetica;}\n{\\colortbl;\\red255\\green255\\blue255;}\n\\pard\\tx560\\pardirnatural\\partightenfactor0\n\n\\f0\\fs24 \\cf0 Line one\\\nLine two}",
            "{\\rtf1\\ansi caf\\'e9 \\'93quoted\\'94 tab\\tab end}",
            "{\\rtf1\\ansi\\uc1 \\u20013?\\u25991? done}",
            "{\\rtf1\\ansi {\\*\\generator Riched20;}{\\info{\\title T}}body\\line two}",
            "{\\rtf1\\ansi escaped \\{ braces \\} and \\\\ slash}",
            "{\\rtf1\\ansi {\\stylesheet{\\s0 Normal;}}para1\\par\\par para3\\par}",
            "not rtf at all",
            "",
            "{\\rtf1\\ansi\\ansicpg936\\deff0{\\fonttbl{\\f0\\fnil\\fcharset134 SimSun;}{\\f1\\fswiss\\fcharset0 Arial;}}\\f0\\'d6\\'d0\\'ce\\'c4\\f1  abc\\par\\f0\\'d6\\f1 x\\par}",
            "{\\rtf1\\ansi\\ansicpg1252\\cocoartf2822{\\fonttbl\\f0\\fswiss\\fcharset0 Helvetica;}\\f0 \\'93smart\\'94 \\'85 end}",
            "{\\rtf1\\ansi\\uc0 \\u20013\\u25991 \\uc2 \\u26085??x\\u-3913? done}",
            "{\\rtf1\\ansi raw 中文 utf8 é}",
            "{\\rtf1\\ansi a{\\*\\unknowndest hidden}b{\\field{\\*\\fldinst HYPERLINK x}{\\fldrslt shown}}c{\\pict\\pngblip 89504e47}d}",
            "{\\rtf1\\ansi before\\bin3 xyzafter}",
            "{\\rtf1\\ansi{\\fonttbl{\\f0\\fcharset134 S;}{\\f1\\fcharset0 A;}}\\deff1\\f0\\plain \\'d6\\'d0}",
            "{\\rtf1\\ansi unterminated {\\b group",
            "{\\rtf1\\ansi a}}",
            "lead text{\\rtf1\\ansi body}trailing",
            "{\\rtf1\\mac caf\\'8e \\'d2q\\'d3}",
            "{\\rtf1\\ansi c1\\cell c2\\cell\\row r2\\par\\pard\\plain plain\\~nb\\-soft\\_hy\\emdash\\bullet}",
            "{\\rtf1\\ansi{\\stylesheet{\\s0\\f0 Normal;}{\\*\\cs10\\additive Default;}}{\\info{\\author me}}text\\'zz\\'4}",
            "{\\rtf1\\ansi\\pard\\par\\par}",
            "{\\rtf1\\ansi first}{\\rtf1\\ansi second}",
            """{\rtf1\ansi a{\rtf1\ansi b}c}""",
            """{\rtf1\ansi a{\rtf1\ansi }b}""",
            """{\rtf1\ansi {\*\cs10 junk}x}""",
            """{\rtf1\ansi{\stylesheet{\*\cs10 Def;}} {\*\cs10 junk}x}""",
            """{\rtf1\ansi a{\*\outl hidden}b}""",
            """{\rtf1\ansi a{\*\keep hidden}b}""",
            """{\rtf1\ansi \u55357? lone}""",
            """{\rtf1\ansi \u55357?\u56832? pair}""",
            """{\rtf1\ansi a{\*\saveformat hidden}b}""",
            """{\rtf1\ansi a{\*\defformat hidden}b}""",
            """{\rtf1\ansi a{\*\widowctrl1 hidden}b}""",
            """{\rtf1\ansi a{\*\defformat1 hidden}b}""",
            """{\rtf1\ansi a{\*\qc1 hidden}b}""",
            """{\rtf1\ansi a{\*\b1 hidden}b}""",
            """{\rtf1\ansi a{\*\li1 hidden}b}""",
        )

    private fun htmlTexts(): JsonArray =
        buildJsonArray {
            htmlInputs.forEach { input ->
                add(
                    buildJsonObject {
                        put("input", input)
                        put("text", HtmlUtils.getHtmlText(input))
                    },
                )
            }
        }

    private fun rtfTexts(): JsonArray =
        buildJsonArray {
            rtfInputs.forEach { input ->
                add(
                    buildJsonObject {
                        put("input", input)
                        put("text", DesktopRtfUtils.getText(input))
                    },
                )
            }
        }

    @Test
    fun generate() {
        val out = System.getenv("CROSSPASTE_FIXTURE_OUT") ?: return
        addWireCases()
        addStoredCases()
        val root =
            buildJsonObject {
                put("wire", JsonArray(wire))
                put("stored", JsonArray(stored))
                put("hashes", hashes())
                put("hashArrays", hashArrays())
                put("txtRecords", txtRecords())
                put("searchTerms", searchTerms())
                put("htmlTexts", htmlTexts())
                put("rtfTexts", rtfTexts())
            }
        val pretty = Json { prettyPrint = true }
        File(out).apply { parentFile.mkdirs() }.writeText(pretty.encodeToString(JsonObject.serializer(), root) + "\n")
        println("wrote ${wire.size} wire, ${stored.size} stored cases to $out")
    }

    // ---- crypto fixtures (separate output: crates/crosspaste-crypto/tests/fixtures/kotlin_crypto_golden.json) ----

    private val keySerializer = SecureKeyPairSerializer()

    @Test
    fun generateWebSocketAuthentication() =
        runBlocking {
            val out = System.getenv("CROSSPASTE_WS_FIXTURE_OUT") ?: return@runBlocking
            val keyFixture = System.getenv("CROSSPASTE_CRYPTO_FIXTURE_IN") ?: error("Set CROSSPASTE_CRYPTO_FIXTURE_IN")
            val keys = (Json.parseToJsonElement(File(keyFixture).readText()) as JsonObject)["keyPairs"] as JsonArray
            val (a, b) = keys.take(2).map { entry ->
                val key = (entry as JsonObject)["secureKeyPair"] as JsonPrimitive
                keySerializer.decodeSecureKeyPair(codecs.base64Decode(key.content))
            }
            val processor = SecureMessageProcessor(a.cryptKeyPair.privateKey, b.cryptKeyPair.publicKey)
            val challenge = WsAuthChallenge("fixture-session", bytes(32, 17), 3, setOf("paste_push_ack"))
            val client = "fixture-client"
            val server = "fixture-server"
            val envelope = WsEnvelope("paste_push", "Kotlin → Rust 中文".encodeToByteArray(), true, "request-42")
            val clientProof = WsAuthenticationCodec.handshakePayload(WsAuthenticationCodec.CLIENT_PROOF, client, server, challenge)
            val serverProof = WsAuthenticationCodec.handshakePayload(WsAuthenticationCodec.SERVER_PROOF, server, client, challenge)
            val message = WsAuthenticationCodec.envelopePayload(challenge.sessionId, 42, client, server, envelope)
            val vectors = buildJsonObject {
                put("clientProof", codecs.base64Encode(clientProof))
                put("clientMac", codecs.base64Encode(processor.authenticationCode(clientProof)))
                put("serverProof", codecs.base64Encode(serverProof))
                put("serverMac", codecs.base64Encode(processor.authenticationCode(serverProof)))
                put("envelope", codecs.base64Encode(message))
                put("envelopeMac", codecs.base64Encode(processor.authenticationCode(message)))
            }
            File(out).writeText(Json { prettyPrint = true }.encodeToString(JsonObject.serializer(), vectors) + "\n")
        }

    /**
     * Binary responses encrypted by the production `EncryptResponse` hook, as `/pull/file` sends
     * them: records of `length (BE i32) ‖ IV ‖ ciphertext`. The server is key pair `a` of the
     * crypto fixture and the client `b`.
     *
     * The hook seals whatever one read of its channel returns, so record boundaries follow the
     * writer's flushes and Ktor's channel buffer, not `ENCRYPT_CHUNK_SIZE`. Small writes are
     * flushed one at a time with a pause, so each becomes one record; the pause makes this timing
     * dependent, so the generator checks the split it got. The `split` case writes 20 KiB at once,
     * which the channel buffer cuts into several records (8 KiB of plaintext each with Ktor 3).
     */
    @Test
    fun generateBinaryRecords() =
        runBlocking {
            val out = System.getenv("CROSSPASTE_RECORDS_FIXTURE_OUT") ?: return@runBlocking
            val keyFixture = System.getenv("CROSSPASTE_CRYPTO_FIXTURE_IN") ?: error("Set CROSSPASTE_CRYPTO_FIXTURE_IN")
            val keys = (Json.parseToJsonElement(File(keyFixture).readText()) as JsonObject)["keyPairs"] as JsonArray
            val (a, b) = keys.take(2).map { entry ->
                val key = (entry as JsonObject)["secureKeyPair"] as JsonPrimitive
                keySerializer.decodeSecureKeyPair(codecs.base64Decode(key.content))
            }
            val clientId = "fixture-client"
            val serverIO = MemorySecureIO()
            serverIO.saveCryptPublicKey(clientId, keySerializer.encodeCryptPublicKey(b.cryptKeyPair.publicKey))
            val serverStore = GeneralSecureStore(a, keySerializer, serverIO)
            val cases =
                listOf(
                    "empty" to emptyList(),
                    "single" to listOf(bytes(17, 3)),
                    "blockAligned" to listOf(bytes(16, 5), bytes(32, 7)),
                    "several" to listOf(bytes(1, 9), bytes(1000, 19), "加密 record".encodeToByteArray(), bytes(15, 11)),
                    "split" to listOf(bytes(20 * 1024, 23)),
                )
            val bodies = mutableMapOf<String, ByteArray>()
            testApplication {
                application {
                    install(ServerEncryptPluginFactory(serverStore).createPlugin())
                    routing {
                        cases.forEach { (name, pieces) ->
                            get("/records/$name") {
                                successResponse(call) {
                                    pieces.forEach { piece ->
                                        writeFully(piece)
                                        flush()
                                        delay(200)
                                    }
                                }
                            }
                        }
                    }
                }
                cases.forEach { (name, _) ->
                    bodies[name] =
                        client.get("/records/$name") {
                            header("appInstanceId", clientId)
                            header("secure", "1")
                        }.bodyAsBytes()
                }
            }
            val vectors = buildJsonObject {
                put("server", "a")
                put("client", "b")
                put("cases", buildJsonArray {
                    cases.forEach { (name, pieces) ->
                        val body = bodies.getValue(name)
                        val buffer = ByteBuffer.wrap(body)
                        var records = 0
                        while (buffer.hasRemaining()) {
                            val length = buffer.getInt()
                            buffer.position(buffer.position() + length)
                            records++
                        }
                        if (name == "split") {
                            check(records > 1) { "$name: one write stayed one record" }
                        } else {
                            check(records == pieces.size) { "$name: ${pieces.size} writes became $records records" }
                        }
                        add(buildJsonObject {
                            put("name", name)
                            put("writes", buildJsonArray { pieces.forEach { add(JsonPrimitive(codecs.base64Encode(it))) } })
                            put("body", codecs.base64Encode(body))
                        })
                    }
                })
            }
            File(out).writeText(Json { prettyPrint = true }.encodeToString(JsonObject.serializer(), vectors) + "\n")
        }

    private suspend fun keyPairJson(
        name: String,
        keyPair: SecureKeyPair,
    ): JsonObject =
        buildJsonObject {
            put("name", name)
            put("secureKeyPair", codecs.base64Encode(keySerializer.encodeSecureKeyPair(keyPair)))
            put("signPublicKey", codecs.base64Encode(keySerializer.encodeSignPublicKey(keyPair.signKeyPair.publicKey)))
            put("signPrivateKey", codecs.base64Encode(keySerializer.encodeSignPrivateKey(keyPair.signKeyPair.privateKey)))
            put("cryptPublicKey", codecs.base64Encode(keySerializer.encodeCryptPublicKey(keyPair.cryptKeyPair.publicKey)))
            put("cryptPrivateKey", codecs.base64Encode(keySerializer.encodeCryptPrivateKey(keyPair.cryptKeyPair.privateKey)))
        }

    /** A key pair whose crypt private scalar is shorter than 32 bytes, to pin the JDK DER encoding of that case. */
    private suspend fun shortScalarKeyPair(): SecureKeyPair {
        val keyFactory = KeyFactory.getInstance("EC")
        repeat(100_000) {
            val keyPair = CryptographyUtils.generateSecureKeyPair()
            val der = keySerializer.encodeCryptPrivateKey(keyPair.cryptKeyPair.privateKey)
            val s = (keyFactory.generatePrivate(PKCS8EncodedKeySpec(der)) as ECPrivateKey).s
            if (s.bitLength() <= 248) return keyPair
        }
        error("no short scalar found")
    }

    private fun plaintexts(): List<ByteArray> =
        listOf(
            ByteArray(0),
            bytes(15, 11),
            bytes(16, 13),
            bytes(17, 17),
            "encrypted ws paste push 中文".encodeToByteArray(),
            bytes(1000, 19),
        )

    @Test
    fun generateCrypto() =
        runBlocking {
            val out = System.getenv("CROSSPASTE_CRYPTO_FIXTURE_OUT") ?: return@runBlocking
            val a = CryptographyUtils.generateSecureKeyPair()
            val b = CryptographyUtils.generateSecureKeyPair()
            val short = shortScalarKeyPair()
            val keyPairs = listOf("a" to a, "b" to b, "shortScalar" to short)

            // Encrypted with a's crypt private key and b's crypt public key.
            val processor = SecureMessageProcessor(a.cryptKeyPair.privateKey, b.cryptKeyPair.publicKey)
            val shortProcessor = SecureMessageProcessor(short.cryptKeyPair.privateKey, b.cryptKeyPair.publicKey)

            val aesKey = EncryptUtils.generateAESKey()
            val secureData = EncryptUtils.encryptData(aesKey, keySerializer.encodeSecureKeyPair(a))

            val root =
                buildJsonObject {
                    put("keyPairs", JsonArray(keyPairs.map { (n, k) -> keyPairJson(n, k) }))
                    put(
                        "messages",
                        buildJsonArray {
                            listOf("a" to processor, "shortScalar" to shortProcessor).forEach { (from, p) ->
                                plaintexts().forEach { plain ->
                                    add(
                                        buildJsonObject {
                                            put("from", from)
                                            put("to", "b")
                                            put("plain", codecs.base64Encode(plain))
                                            put("cipher", codecs.base64Encode(p.encrypt(plain)))
                                            put("authCode", codecs.base64Encode(p.authenticationCode(plain)))
                                        },
                                    )
                                }
                            }
                        },
                    )
                    // ECDSA P-256 / SHA-256 / DER signatures by a's sign key (random k, so some
                    // are high-S), and an intent signed by the real initiator engine.
                    put(
                        "signatures",
                        buildJsonArray {
                            // Four signatures per plaintext: 24 in all, so a high-S one is near certain.
                            plaintexts().flatMap { plain -> List(4) { plain } }.forEach { plain ->
                                add(
                                    buildJsonObject {
                                        put("signer", "a")
                                        put("data", codecs.base64Encode(plain))
                                        put(
                                            "signature",
                                            codecs.base64Encode(
                                                CryptographyUtils.signData(a.signKeyPair.privateKey) { plain },
                                            ),
                                        )
                                    },
                                )
                            }
                        },
                    )
                    val engine = PairingV3InitiatorEngine("initiator-app", a, Spake2PakeProvider(OpenSslPakeEcOps.load()))
                    val intent = engine.createIntent("acceptor-app", "My Desktop")
                    put("pairingIntent", Json.encodeToJsonElement(PairingIntentV3.serializer(), intent))
                    put(
                        "secureData",
                        buildJsonObject {
                            put("keyPair", "a")
                            put("password", EncryptUtils.secretKeyToString(aesKey))
                            put("data", codecs.base64Encode(secureData))
                        },
                    )
                }
            val pretty = Json { prettyPrint = true }
            File(out).apply { parentFile.mkdirs() }.writeText(pretty.encodeToString(JsonObject.serializer(), root) + "\n")
            println("wrote crypto fixtures to $out")
        }

    /**
     * Pairing v3 SPAKE2 vectors driven through the production provider: PIN to `w`, both
     * shares, and Ke. The ephemeral scalars are fixed, so the output is deterministic.
     */
    private class FixedScalarEcOps(
        private val delegate: PakeEcOps,
        private val scalar: ByteArray,
    ) : PakeEcOps by delegate {
        var lastW: ByteArray? = null

        override fun randomScalar(): ByteArray = scalar.copyOf()

        override fun reduceScalar(wideBigEndian: ByteArray): ByteArray =
            delegate.reduceScalar(wideBigEndian).also { lastW = it.copyOf() }
    }

    private fun ByteArray.hex(): String = joinToString("") { b -> (b.toInt() and 0xFF).toString(16).padStart(2, '0') }

    @Test
    fun generatePake() =
        runBlocking {
            val out = System.getenv("CROSSPASTE_PAKE_FIXTURE_OUT") ?: return@runBlocking
            val ec = OpenSslPakeEcOps.load()
            val x = ByteArray(32) { (it + 1).toByte() }
            val y = ByteArray(32) { (0x80 + it).toByte() }
            val cases =
                listOf(
                    Triple("620632", "620632", 1L),
                    Triple("000000", "000000", 1L),
                    Triple("999999", "999999", 7L),
                    Triple("123456", "654321", 1L),
                )
            val root =
                buildJsonObject {
                    put(
                        "spake2",
                        buildJsonArray {
                            cases.forEach { (initiatorPin, acceptorPin, generation) ->
                                val sessionId = ByteArray(PairingV3.SESSION_ID_SIZE) { 0x55 }
                                val pinContext =
                                    PairingTranscriptCodec.encodePinContext(
                                        sessionId = sessionId,
                                        tokenGeneration = generation,
                                        acceptorAppInstanceId = "acceptor-app",
                                        initiatorAppInstanceId = "initiator-app",
                                        acceptorSignPublicKey = ByteArray(32) { 0x66 },
                                        acceptorCryptPublicKey = ByteArray(32) { 0x77 },
                                        initiatorSignPublicKey = ByteArray(32) { 0x11 },
                                        initiatorCryptPublicKey = ByteArray(32) { 0x22 },
                                    )
                                val context = PakeContext(sessionId, "initiator-app", "acceptor-app", pinContext)
                                val initiatorOps = FixedScalarEcOps(ec, x)
                                val acceptorOps = FixedScalarEcOps(ec, y)
                                val initiator =
                                    Spake2PakeProvider(initiatorOps)
                                        .createSession(PakeRole.INITIATOR, initiatorPin.toCharArray(), context)
                                val acceptor =
                                    Spake2PakeProvider(acceptorOps)
                                        .createSession(PakeRole.ACCEPTOR, acceptorPin.toCharArray(), context)
                                val pa = initiator.localShare()
                                val pb = acceptor.localShare()
                                add(
                                    buildJsonObject {
                                        put("initiatorPin", initiatorPin)
                                        put("acceptorPin", acceptorPin)
                                        put("pinContext", pinContext.hex())
                                        put("initiatorW", initiatorOps.lastW!!.hex())
                                        put("acceptorW", acceptorOps.lastW!!.hex())
                                        put("x", x.hex())
                                        put("y", y.hex())
                                        put("pA", pa.hex())
                                        put("pB", pb.hex())
                                        put("initiatorKe", initiator.deriveSharedSecret(pb).hex())
                                        put("acceptorKe", acceptor.deriveSharedSecret(pa).hex())
                                    },
                                )
                            }
                        },
                    )
                }
            val pretty = Json { prettyPrint = true }
            File(out).apply { parentFile.mkdirs() }.writeText(pretty.encodeToString(JsonObject.serializer(), root) + "\n")
            println("wrote pake fixtures to $out")
        }
    // ---- schema fixture (separate output: crates/crosspaste-storage/tests/fixtures/kotlin_schema.json) ----

    @Test
    fun generateSchema() {
        val out = System.getenv("CROSSPASTE_SCHEMA_FIXTURE_OUT") ?: return
        val dbPath = Files.createTempDirectory("crosspaste-schema").resolve("crosspaste.db")
        val userDataPathProvider = mockk<UserDataPathProvider>()
        every { userDataPathProvider.resolve("crosspaste.db", AppFileType.DATA) } returns dbPath.toOkioPath()
        val factory = DesktopDriverFactory(userDataPathProvider)
        val driver = factory.createDriver()
        try {
            val userVersion =
                driver
                    .executeQuery(null, "PRAGMA user_version", { c ->
                        c.next()
                        QueryResult.Value(c.getLong(0)!!)
                    }, 0)
                    .value
            val objects =
                driver
                    .executeQuery(
                        null,
                        "SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY rowid",
                        { c ->
                            val rows = mutableListOf<JsonObject>()
                            while (c.next().value) {
                                rows +=
                                    buildJsonObject {
                                        put("type", c.getString(0))
                                        put("name", c.getString(1))
                                        put("tblName", c.getString(2))
                                        put("sql", c.getString(3))
                                    }
                            }
                            QueryResult.Value(rows)
                        },
                        0,
                    ).value
            val root =
                buildJsonObject {
                    put("userVersion", userVersion)
                    put("sqliteMaster", JsonArray(objects))
                }
            val pretty = Json { prettyPrint = true }
            File(out).apply { parentFile.mkdirs() }.writeText(pretty.encodeToString(JsonObject.serializer(), root) + "\n")
            println("wrote ${objects.size} schema objects to $out")
        } finally {
            factory.closeDriver()
        }
    }
    // ---- task extra infos (crosspaste-storage) ----

    /**
     * `PasteTaskExtraInfo` as `SqlTaskDao` stores it (`SharedJsonUtils.JSON`, polymorphic over
     * the sealed interface): `{name, input, output}`, where `output` re-encodes the decoded
     * `input`.
     */
    /**
     * File content hashes from the desktop `FileUtils.getFileHash` (streaming MurmurHash3 over
     * reads of `fileBufferSize`, 80 KiB). Each file holds `bytes(size, seed)`. The sizes cover an
     * empty file, the 16-byte block edges, and the read buffer's edges.
     */
    @Test
    fun generateFileHashes() {
        val out = System.getenv("CROSSPASTE_FILE_HASH_FIXTURE_OUT") ?: return
        val fileUtils = getFileUtils()
        val dir = Files.createTempDirectory("crosspaste-file-hash")
        val buffer = fileUtils.fileBufferSize
        val sizes = listOf(0, 1, 15, 16, 17, 31, 32, 33, buffer - 1, buffer, buffer + 1, 2 * buffer + 17, 1_000_003)
        val cases = buildJsonArray {
            sizes.forEachIndexed { index, size ->
                val seed = 29 + index
                val file = dir.resolve("file-$size")
                Files.write(file, bytes(size, seed))
                add(buildJsonObject {
                    put("size", size)
                    put("seed", seed)
                    put("hash", fileUtils.getFileHash(file.toOkioPath()))
                })
            }
        }
        val root = buildJsonObject {
            put("fileBufferSize", buffer)
            put("cases", cases)
        }
        File(out).writeText(Json { prettyPrint = true }.encodeToString(JsonObject.serializer(), root) + "\n")
    }

    /**
     * What the desktop capture computes from the files on a pasteboard, before it stores them:
     * `FileUtils.getFileInfoTree` and `calculateTotalSizeWithLimit` over a directory the
     * generator builds (`entries`: files of `bytes(size, seed)`, directories, and symbolic
     * links), and `FileNameNormalizer.normalize`. Names come back as UTF-16 code units, since
     * Kotlin can produce a lone surrogate.
     */
    @Test
    fun generateFileInfoTrees() {
        val out = System.getenv("CROSSPASTE_FILE_TREE_FIXTURE_OUT") ?: return
        val fileUtils = getFileUtils()
        val json = getJsonUtils().JSON
        val root = Files.createTempDirectory("crosspaste-file-tree")

        // (relative path, kind, size, seed, link target)
        data class Entry(val path: String, val kind: String, val size: Int = 0, val seed: Int = 0, val target: String? = null)
        val entries = listOf(
            Entry("plain.txt", "file", 10, 1),
            Entry("empty.txt", "file", 0, 0),
            Entry("emptyDir", "dir"),
            Entry("nested", "dir"),
            Entry("nested/B.txt", "file", 5, 2),
            Entry("nested/a.txt", "file", 7, 3),
            Entry("nested/é.txt", "file", 3, 4),
            Entry("nested/中.txt", "file", 4, 5),
            Entry("nested/.hidden", "file", 2, 6),
            Entry("nested/a b", "file", 1, 7),
            Entry("nested/a-b", "file", 1, 8),
            Entry("nested/Z", "dir"),
            Entry("nested/Z/deep.bin", "file", 100_000, 9),
            Entry("nested/Z/empty", "dir"),
            Entry("links", "dir"),
            Entry("links/toFile", "link", target = "../plain.txt"),
            Entry("links/inner", "dir"),
            Entry("links/inner/toFile", "link", target = "../../nested/a.txt"),
            Entry("dirLink", "link", target = "nested"),
            Entry("withDirLink", "dir"),
            Entry("withDirLink/x.txt", "file", 1, 10),
            Entry("withDirLink/d", "link", target = "../nested"),
            Entry("dangling", "link", target = "missing"),
        )
        for (entry in entries) {
            val path = root.resolve(entry.path)
            when (entry.kind) {
                "file" -> Files.write(path, bytes(entry.size, entry.seed))
                "dir" -> Files.createDirectories(path)
                "link" -> Files.createSymbolicLink(path, java.nio.file.Path.of(entry.target!!))
            }
        }

        val treePaths = listOf(
            "plain.txt", "empty.txt", "emptyDir", "nested", "nested/Z", "links", "links/toFile",
            "dirLink", "withDirLink", "dangling",
        )
        val trees = buildJsonArray {
            for (relative in treePaths) {
                add(buildJsonObject {
                    put("path", relative)
                    runCatching { fileUtils.getFileInfoTree(root.resolve(relative).toOkioPath()) }
                        .onSuccess { put("tree", json.parseToJsonElement(json.encodeToString(FileInfoTree.serializer(), it))) }
                        .onFailure { put("error", it::class.java.name) }
                })
            }
        }

        val sizeCases = listOf(
            listOf("plain.txt"),
            listOf("nested"),
            listOf("plain.txt", "nested", "emptyDir"),
            listOf("links", "dirLink", "dangling"),
            listOf("withDirLink"),
            listOf("missing"),
        )
        val totals = buildJsonArray {
            for (paths in sizeCases) {
                val okioPaths = paths.map { root.resolve(it).toOkioPath() }
                add(buildJsonObject {
                    put("paths", buildJsonArray { paths.forEach { add(JsonPrimitive(it)) } })
                    put("total", fileUtils.calculateTotalSizeWithLimit(okioPaths, Long.MAX_VALUE))
                    // Whether a limit is exceeded does not depend on the listing order.
                    put("exceeds", buildJsonArray {
                        for (limit in listOf(0L, 9L, 10L, 100_000L, 200_000L)) {
                            add(buildJsonObject {
                                put("limit", limit)
                                put("exceeded", limit < fileUtils.calculateTotalSizeWithLimit(okioPaths, limit))
                            })
                        }
                    })
                })
            }
        }

        val names = listOf(
            "test.txt", "archive.tar.gz", "test<file.txt", "test\u0000file.txt", "test\u007Ffile.txt",
            "CON", "PRN.txt", "con", "con ", " con", "CON.txt.bak", "lpt9.", "COM0",
            " test.txt ", ".test.txt.", "  ..test.txt..  ", "   ", "...", "", "\t\n",
            "\u001C", "\u001F", " ", "\u0085", " ", "​", "　", "a\u0085b.txt",
            "test.tx<t", "test.*xt", ". .txt", "file. ", " .txt", ".", "..", ".txt", ".config", ". ",
            "test .txt", "version.1.2.3", "测试.txt", "🚀<test.txt",
            "Meeting Notes/Jan/15.txt", "a.b\u0001c", "name.",
            "a".repeat(300) + ".txt",
            "a".repeat(250) + ".txt",
            "a".repeat(251) + ".txt",
            "a".repeat(252) + ".txt",
            "x.".repeat(10) + "e".repeat(220),
            "b".repeat(100) + "." + "e".repeat(220),
            "é".repeat(130) + ".txt",
            "🚀".repeat(70) + ".txt",
            "a".repeat(250) + "🚀.txt",
            "a".repeat(249) + "🚀.txt",
            "a".repeat(260),
            ".".repeat(5) + "a".repeat(300),
        )
        fun units(s: String) = buildJsonArray { s.forEach { add(JsonPrimitive(it.code)) } }
        val normalized = buildJsonArray {
            for (name in names) {
                add(buildJsonObject {
                    put("input", units(name))
                    put("output", units(FileNameNormalizer.normalize(name)))
                    put("noExtension", units(FileNameNormalizer.normalize(name, preserveExtension = false)))
                    put("dash", units(FileNameNormalizer.normalize(name, replacement = '-')))
                })
            }
        }

        val fixture = buildJsonObject {
            put("entries", buildJsonArray {
                for (entry in entries) {
                    add(buildJsonObject {
                        put("path", entry.path)
                        put("kind", entry.kind)
                        if (entry.kind == "file") {
                            put("size", entry.size)
                            put("seed", entry.seed)
                        }
                        entry.target?.let { put("target", it) }
                    })
                }
            })
            put("trees", trees)
            put("totals", totals)
            put("normalized", normalized)
        }
        File(out).writeText(Json { prettyPrint = true }.encodeToString(JsonObject.serializer(), fixture) + "\n")
        root.toFile().walkBottomUp().forEach { Files.deleteIfExists(it.toPath()) }
    }

    @Test
    fun generateTask() {
        val out = System.getenv("CROSSPASTE_TASK_FIXTURE_OUT") ?: return
        val taskJson = SharedJsonUtils.JSON
        val ser = PasteTaskExtraInfo.serializer()
        val cases = mutableListOf<JsonObject>()

        fun add(
            name: String,
            input: String,
        ) {
            val output = taskJson.encodeToString(ser, taskJson.decodeFromString(ser, input))
            cases +=
                buildJsonObject {
                    put("name", name)
                    put("input", input)
                    put("output", output)
                }
        }

        fun value(
            name: String,
            info: PasteTaskExtraInfo,
        ) = add(name, taskJson.encodeToString(ser, info))

        value("base", BaseExtraInfo())
        value(
            "base_histories",
            BaseExtraInfo().apply {
                executionHistories += ExecutionHistory(1000, 2000, TaskStatus.SUCCESS, "completed")
                executionHistories += ExecutionHistory(3000, 4000, TaskStatus.FAILURE, null)
            },
        )
        value("sync", SyncExtraInfo(appInstanceId = "app-1"))
        value(
            "sync_full",
            SyncExtraInfo(
                appInstanceId = "app-1",
                targetAppInstanceIds = linkedSetOf("t-2", "t-1"),
                seenAppInstanceIds = linkedSetOf("s-2", "s-1"),
            ).apply {
                syncFails += "remote-2"
                syncFails += "remote-1"
                executionHistories += ExecutionHistory(1000, 2000, TaskStatus.FAILURE, tricky)
            },
        )
        value("sync_empty_targets", SyncExtraInfo(appInstanceId = "app-1", targetAppInstanceIds = emptySet()))
        value("pull", PullExtraInfo(id = 42))
        value(
            "pull_full",
            PullExtraInfo(
                id = Long.MAX_VALUE,
                seenAppInstanceIds = linkedSetOf("s-1"),
                writePasteboard = false,
                historyPull = true,
            ).apply { pullChunks = intArrayOf(0, 1, 2, 3, Int.MAX_VALUE) },
        )
        value("switchLanguage", SwitchLanguageInfo(language = "zh-CN"))
        value("delayedDelete", DelayedDeleteExtraInfo(executeAfter = 1_700_000_000_000))

        // Decode tolerance: missing defaults, unknown keys, the discriminator not first
        add("base_minimal", """{"type":"base"}""")
        add("pull_legacy", """{"type":"pull","id":7,"executionHistories":[],"pullChunks":[1]}""")
        add("sync_minimal", """{"type":"sync","appInstanceId":"a"}""")
        add("unknown_keys", """{"type":"base","extra":{"x":[1,2]},"executionHistories":[{"startTime":1,"endTime":2,"status":3,"message":"m","more":true}]}""")
        add("type_not_first", """{"language":"en","executionHistories":[],"type":"switchLanguage"}""")
        add("delayed_minimal", """{"type":"delayedDelete","executeAfter":5}""")

        val pretty = Json { prettyPrint = true }
        val root = buildJsonObject { put("extraInfos", JsonArray(cases)) }
        File(out).apply { parentFile.mkdirs() }.writeText(pretty.encodeToString(JsonObject.serializer(), root) + "\n")
        println("wrote ${cases.size} task extra info cases to $out")
    }

    // ---- dev database check (not a fixture: the output stays outside the repository) ----

    /**
     * Runs the paste and tag queries on a copy of a real database, for
     * `crates/crosspaste-storage/tests/dev_database.rs` to repeat and compare.
     */
    @Test
    fun checkDevDatabase() =
        runBlocking {
            val source = System.getenv("CROSSPASTE_DEV_DB") ?: return@runBlocking
            val out = System.getenv("CROSSPASTE_DEV_DB_CHECK_OUT")!!
            val appInstanceId = System.getenv("CROSSPASTE_DEV_APP_INSTANCE_ID")!!
            // Work on a copy: opening migrates an older database and leaves -wal/-shm files.
            val dbPath = Files.createTempDirectory("crosspaste-dev-check").resolve("crosspaste.db")
            Files.copy(java.nio.file.Path.of(source), dbPath)
            java.nio.file.Path.of("$source-wal").takeIf { Files.exists(it) }?.let {
                Files.copy(it, java.nio.file.Path.of("$dbPath-wal"))
            }
            val userDataPathProvider = mockk<UserDataPathProvider>(relaxed = true)
            every { userDataPathProvider.resolve("crosspaste.db", AppFileType.DATA) } returns
                dbPath.toOkioPath()
            val factory = DesktopDriverFactory(userDataPathProvider)
            val database = createDatabase(factory)
            val searchContentService = DesktopSearchContentService()
            val pasteDao =
                SqlPasteDao(
                    appInfo = AppInfo(appInstanceId, "1.0.0", "Unknown", "user"),
                    database = database,
                    pasteItemReader = DefaultPasteItemReader(),
                    searchContentService = searchContentService,
                    taskSubmitter = mockk<TaskSubmitter>(relaxed = true),
                    userDataPathProvider = userDataPathProvider,
                )
            val tagDao = SqlPasteTagDao(database)
            val tags = tagDao.getAllTagsBlock()
            data class Search(
                val name: String,
                val query: String? = null,
                val local: Boolean? = null,
                val types: List<Int> = listOf(),
                val sort: Boolean = true,
                val tag: Long? = null,
                val limit: Int = 5000,
            )
            val searches =
                buildList {
                    add(Search("list_desc_50", limit = 50))
                    add(Search("list_asc_50", sort = false, limit = 50))
                    add(Search("list_all"))
                    add(Search("local", local = true))
                    add(Search("remote", local = false))
                    (-1..6).forEach { add(Search("type_$it", types = listOf(it))) }
                    add(Search("types_text_url", types = listOf(0, 1)))
                    tags.forEach { add(Search("tag_${it.id}", tag = it.id)) }
                    listOf(
                        "crosspaste", "release", "geekcat", "https", "github.com", "2.1.0", "foo",
                        "android studio", "kotlin multiplatform", "Google Chrome", "zip",
                        "同步", "配对", "测试", "代码", "用户", "一个", "没有", "的", "クリップ", "복사",
                    ).forEach { query ->
                        add(Search("q_$query", query = query))
                        add(Search("q_${query}_asc", query = query, sort = false))
                    }
                    add(Search("q_crosspaste_local", query = "crosspaste", local = true))
                    add(Search("q_crosspaste_text", query = "crosspaste", types = listOf(0)))
                    tags.forEach { add(Search("q_crosspaste_tag_${it.id}", query = "crosspaste", tag = it.id)) }
                }
            val root =
                buildJsonObject {
                    put("appInstanceId", appInstanceId)
                    put(
                        "tags",
                        JsonArray(
                            tags.map {
                                buildJsonObject {
                                    put("id", it.id)
                                    put("name", it.name)
                                    put("color", it.color)
                                    put("sortOrder", it.sortOrder)
                                }
                            },
                        ),
                    )
                    put("activeCount", pasteDao.getActiveCount())
                    put("size", pasteDao.getSize(true))
                    put("taggedSize", pasteDao.getSize(false))
                    put("minCreateTime", pasteDao.getMinPasteDataCreateTime())
                    put("distinctSources", JsonArray(pasteDao.getDistinctSources().map { JsonPrimitive(it) }))
                    val reader = DefaultPasteItemReader()
                    val readerRows = mutableListOf<JsonObject>()
                    pasteDao.batchReadPasteData(
                        readPasteDataList = { id, limit ->
                            database.pasteDatabaseQueries
                                .getBatchPasteData(id, limit, com.crosspaste.paste.PasteData::mapper)
                                .executeAsList()
                        },
                        dealPasteData = { paste ->
                            readerRows +=
                                buildJsonObject {
                                    put("id", paste.id)
                                    put(
                                        "items",
                                        JsonArray(
                                            paste.getPasteAppearItems().map { item ->
                                                buildJsonObject {
                                                    put("text", reader.getText(item))
                                                    put("searchContent", reader.getSearchContent(item))
                                                }
                                            },
                                        ),
                                    )
                                }
                        },
                    )
                    put("reader", JsonArray(readerRows))
                    put(
                        "searches",
                        JsonArray(
                            searches.map { search ->
                                val terms = search.query?.let { searchContentService.createSearchTerms(it) } ?: listOf()
                                val results =
                                    pasteDao.searchPasteData(
                                        searchTerms = terms,
                                        local = search.local,
                                        pasteTypeList = search.types,
                                        sort = search.sort,
                                        tag = search.tag,
                                        limit = search.limit,
                                    )
                                buildJsonObject {
                                    put("name", search.name)
                                    search.query?.let { put("query", it) }
                                    put("terms", JsonArray(terms.map { JsonPrimitive(it) }))
                                    search.local?.let { put("local", it) }
                                    put("types", JsonArray(search.types.map { JsonPrimitive(it) }))
                                    put("sort", search.sort)
                                    search.tag?.let { put("tag", it) }
                                    put("limit", search.limit)
                                    put("ids", JsonArray(results.map { JsonPrimitive(it.id) }))
                                    put(
                                        "tagsOfFirst",
                                        JsonArray(
                                            results.take(20).map { paste ->
                                                JsonArray(tagDao.getPasteTagsBlock(paste.id).map { JsonPrimitive(it) })
                                            },
                                        ),
                                    )
                                }
                            },
                        ),
                    )
                }
            factory.closeDriver()
            val pretty = Json { prettyPrint = true }
            File(out).writeText(pretty.encodeToString(JsonObject.serializer(), root) + "\n")
            println("wrote ${searches.size} searches to $out")
        }
}
