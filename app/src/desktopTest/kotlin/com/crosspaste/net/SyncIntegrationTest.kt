package com.crosspaste.net

import com.crosspaste.db.sync.HostInfo
import com.crosspaste.dto.secure.PairingRequest
import com.crosspaste.dto.secure.TrustRequest
import com.crosspaste.dto.sync.AuthenticatedControlRequest
import com.crosspaste.dto.sync.ControlChallenge
import com.crosspaste.dto.sync.ControlOperation
import com.crosspaste.dto.sync.EndpointInfo
import com.crosspaste.dto.sync.SyncInfo
import com.crosspaste.exception.StandardErrorCode
import com.crosspaste.net.clientapi.ClientApiResult
import com.crosspaste.net.clientapi.FailureResult
import com.crosspaste.net.clientapi.SuccessResult
import com.crosspaste.pairing.v3.PairingRateLimiter
import com.crosspaste.sync.SyncHandler
import com.crosspaste.test.IntegrationTest
import com.crosspaste.utils.CryptographyUtils
import com.crosspaste.utils.DateUtils
import com.crosspaste.utils.HostAndPort
import com.crosspaste.utils.buildUrl
import io.ktor.client.call.body
import io.ktor.http.HttpStatusCode
import io.ktor.util.reflect.typeInfo
import io.mockk.coEvery
import io.mockk.coVerify
import io.mockk.mockk
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlin.test.AfterTest
import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertIs
import kotlin.test.assertNotNull
import kotlin.test.assertTrue
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.seconds

@IntegrationTest
class SyncIntegrationTest {

    private val instances = mutableListOf<TestInstance>()

    private fun createInstance(
        id: String,
        qrTrustRateLimiter: PairingRateLimiter = PairingRateLimiter(),
    ): TestInstance = TestInstance(id, qrTrustRateLimiter = qrTrustRateLimiter).also { instances.add(it) }

    @AfterTest
    fun tearDown() {
        runBlocking {
            instances.forEach { it.stop() }
        }
    }

    private fun assertTokenInvalid(result: ClientApiResult) {
        assertIs<FailureResult>(result)
        assertEquals(StandardErrorCode.TOKEN_INVALID.toErrorCode(), result.exception.getErrorCode())
    }

    private fun urlFor(instance: TestInstance): (io.ktor.http.URLBuilder.() -> Unit) =
        {
            buildUrl(HostAndPort("localhost", instance.getPort()))
        }

    private suspend fun trustBToA(
        a: TestInstance,
        b: TestInstance,
    ) {
        val result =
            b.syncClientApi.trust(
                a.appInfo.appInstanceId,
                "localhost",
                a.openPairingSession(),
                urlFor(a),
            )
        assertTrue(result is SuccessResult, "Trust B->A should succeed")
    }

    // ---- Test 1: Full trust via token ----

    @Test
    fun testTwoDeviceTrust() =
        runBlocking {
            val a = createInstance("device-a")
            val b = createInstance("device-b")
            a.start()
            b.start()

            trustBToA(a, b)

            // A's secureIO should have B's public key
            assertTrue(a.secureIO.existCryptPublicKey(b.appInfo.appInstanceId))
            // B's secureIO should have A's public key
            assertTrue(b.secureIO.existCryptPublicKey(a.appInfo.appInstanceId))

            // Verify the stored keys match the original key pairs
            assertContentEquals(
                a.secureIO.serializedPublicKey(b.appInfo.appInstanceId),
                TestInstance.secureKeyPairSerializer.encodeCryptPublicKey(
                    b.secureKeyPair.cryptKeyPair.publicKey,
                ),
            )
            assertContentEquals(
                b.secureIO.serializedPublicKey(a.appInfo.appInstanceId),
                TestInstance.secureKeyPairSerializer.encodeCryptPublicKey(
                    a.secureKeyPair.cryptKeyPair.publicKey,
                ),
            )
        }

    // ---- Test 2: Encrypted heartbeat after trust ----

    @Test
    fun testHeartbeatAfterTrust() =
        runBlocking {
            val a = createInstance("device-a")
            val b = createInstance("device-b")
            a.start()
            b.start()

            trustBToA(a, b)

            val result =
                b.syncClientApi.heartbeat(
                    targetAppInstanceId = a.appInfo.appInstanceId,
                    toUrl = urlFor(a),
                )

            assertTrue(result is SuccessResult)
            assertEquals(VersionRelation.EQUAL_TO, result.getResult<VersionRelation>())
        }

    // ---- Test 3: Heartbeat with SyncInfo (encrypted body) ----

    @Test
    fun testHeartbeatWithSyncInfo() =
        runBlocking {
            val a = createInstance("device-a")
            val b = createInstance("device-b")
            a.start()
            b.start()

            trustBToA(a, b)

            val syncInfo =
                SyncInfo(
                    appInfo = b.appInfo,
                    endpointInfo =
                        EndpointInfo(
                            deviceId = "test-device-id",
                            deviceName = "test-device",
                            platform = TestInstance.platform,
                            hostInfoList =
                                listOf(
                                    HostInfo(
                                        networkPrefixLength = 24,
                                        hostAddress = "127.0.0.1",
                                    ),
                                ),
                            port = b.getPort(),
                        ),
                )

            val result =
                b.syncClientApi.heartbeat(
                    syncInfo = syncInfo,
                    targetAppInstanceId = a.appInfo.appInstanceId,
                    toUrl = urlFor(a),
                )

            assertTrue(result is SuccessResult)
            assertEquals(VersionRelation.EQUAL_TO, result.getResult<VersionRelation>())

            // A's syncRoutingApi should have received the syncInfo and observed remote address
            assertNotNull(a.syncRoutingApi.syncInfo)
            assertNotNull(a.syncRoutingApi.observedRemoteAddress)
            assertEquals(
                b.appInfo.appInstanceId,
                a.syncRoutingApi.syncInfo!!
                    .appInfo.appInstanceId,
            )
        }

    // ---- Test 4: Bidirectional trust ----

    @Test
    fun testBidirectionalTrust() =
        runBlocking {
            val a = createInstance("device-a")
            val b = createInstance("device-b")
            a.start()
            b.start()

            // B trusts A
            trustBToA(a, b)
            // A trusts B
            val result =
                a.syncClientApi.trust(
                    b.appInfo.appInstanceId,
                    "localhost",
                    b.openPairingSession(),
                    urlFor(b),
                )
            assertTrue(result is SuccessResult)

            // All 4 key entries should exist
            assertTrue(a.secureIO.existCryptPublicKey(b.appInfo.appInstanceId))
            assertTrue(b.secureIO.existCryptPublicKey(a.appInfo.appInstanceId))
            // From bidirectional trust, B's server also saved A's key
            assertTrue(b.secureIO.existCryptPublicKey(a.appInfo.appInstanceId))
            // And A's server also saved B's key
            assertTrue(a.secureIO.existCryptPublicKey(b.appInfo.appInstanceId))
        }

    // ---- Test 5: Three device mesh ----

    @Test
    fun testThreeDeviceMesh() =
        runBlocking {
            val a = createInstance("device-a")
            val b = createInstance("device-b")
            val c = createInstance("device-c")
            a.start()
            b.start()
            c.start()
            // Let the 3 servers in the same JVM finish binding before pairing
            // to avoid ClosedReadChannelException from resource contention
            kotlinx.coroutines.delay(200.milliseconds)

            // B trusts A
            trustBToA(a, b)
            // C trusts A
            trustBToA(a, c)
            // C trusts B
            trustBToA(b, c)

            // A has B's and C's keys
            assertTrue(a.secureIO.existCryptPublicKey(b.appInfo.appInstanceId))
            assertTrue(a.secureIO.existCryptPublicKey(c.appInfo.appInstanceId))
            // B has A's and C's keys
            assertTrue(b.secureIO.existCryptPublicKey(a.appInfo.appInstanceId))
            assertTrue(b.secureIO.existCryptPublicKey(c.appInfo.appInstanceId))
            // C has A's and B's keys
            assertTrue(c.secureIO.existCryptPublicKey(a.appInfo.appInstanceId))
            assertTrue(c.secureIO.existCryptPublicKey(b.appInfo.appInstanceId))

            // Heartbeat works between all 3 pairs
            val resultBA =
                b.syncClientApi.heartbeat(
                    targetAppInstanceId = a.appInfo.appInstanceId,
                    toUrl = urlFor(a),
                )
            assertTrue(resultBA is SuccessResult)

            val resultCA =
                c.syncClientApi.heartbeat(
                    targetAppInstanceId = a.appInfo.appInstanceId,
                    toUrl = urlFor(a),
                )
            assertTrue(resultCA is SuccessResult)

            val resultCB =
                c.syncClientApi.heartbeat(
                    targetAppInstanceId = b.appInfo.appInstanceId,
                    toUrl = urlFor(b),
                )
            assertTrue(resultCB is SuccessResult)
        }

    // ---- Test 6: Trust with wrong token ----

    @Test
    fun testTrustWithWrongToken() =
        runBlocking {
            val a = createInstance("device-a")
            val b = createInstance("device-b")
            a.start()
            b.start()

            // Open a session so the failure comes from the token mismatch,
            // not from the missing session.
            val token = a.openPairingSession()
            val result =
                b.syncClientApi.trust(
                    a.appInfo.appInstanceId,
                    "localhost",
                    (token + 1) % 1_000_000,
                    urlFor(a),
                )

            assertTokenInvalid(result)
            assertFalse(a.secureIO.existCryptPublicKey(b.appInfo.appInstanceId))
        }

    // ---- Test 6a: Trust with idle token (no pairing session) ----

    @Test
    fun testTrustWithIdleTokenIsRejected() =
        runBlocking {
            val a = createInstance("idle-a")
            val b = createInstance("idle-b")
            a.start()
            b.start()

            val result = b.syncClientApi.trust(a.appInfo.appInstanceId, "localhost", a.getToken(), urlFor(a))

            assertTokenInvalid(result)
            assertFalse(a.secureIO.existCryptPublicKey(b.appInfo.appInstanceId))
        }

    // ---- Test 6b: Trust with token of a closed pairing session ----

    @Test
    fun testTrustAfterSessionClosedIsRejected() =
        runBlocking {
            val a = createInstance("close-a")
            val b = createInstance("close-b")
            a.start()
            b.start()

            // Production path: the local Pairing Code / QR view opens and closes the session.
            val staleToken = a.openPairingSession()
            a.appTokenApi.stopRefresh(hideToken = false)
            withTimeout(5.seconds) { a.appTokenApi.refresh.first { !it } }

            val stale = b.syncClientApi.trust(a.appInfo.appInstanceId, "localhost", staleToken, urlFor(a))
            assertTokenInvalid(stale)

            val freshToken = a.openPairingSession()
            val fresh = b.syncClientApi.trust(a.appInfo.appInstanceId, "localhost", freshToken, urlFor(a))
            assertTrue(fresh is SuccessResult)
        }

    // ---- Test 7: Heartbeat without trust ----

    @Test
    fun testHeartbeatWithoutTrust() =
        runBlocking {
            val a = createInstance("device-a")
            val b = createInstance("device-b")
            a.start()
            b.start()

            val result =
                b.syncClientApi.heartbeat(
                    targetAppInstanceId = a.appInfo.appInstanceId,
                    toUrl = urlFor(a),
                )

            // Should fail because A doesn't have B's public key
            assertTrue(result is FailureResult)
        }

    // ---- Test 8: Telnet discovery ----

    @Test
    fun testTelnetDiscovery() =
        runBlocking {
            val a = createInstance("device-a")
            val b = createInstance("device-b")
            a.start()

            val result = b.telnetHelper.telnet("localhost", a.getPort())

            assertNotNull(result)
            assertEquals(VersionRelation.EQUAL_TO, result.versionRelation)
            // Phase A: the server advertises its identity in the telnet response header.
            assertEquals(a.appInfo.appInstanceId, result.peerAppInstanceId)
        }

    // ---- Test 9: SwitchHost first responder wins ----

    @Test
    fun testSwitchHostFirstResponderWins() =
        runBlocking {
            val a = createInstance("device-a")
            a.start()

            // One unreachable host and one reachable (localhost)
            val hostInfoList =
                listOf(
                    HostInfo(networkPrefixLength = 24, hostAddress = "10.255.255.1"),
                    HostInfo(networkPrefixLength = 8, hostAddress = "127.0.0.1"),
                )

            val b = createInstance("device-b")
            val result =
                b.telnetHelper.switchHost(hostInfoList, a.getPort(), expectedAppInstanceId = a.appInfo.appInstanceId)

            assertNotNull(result)
            assertEquals("127.0.0.1", result.first.hostAddress)
            assertEquals(VersionRelation.EQUAL_TO, result.second.versionRelation)
            assertEquals(a.appInfo.appInstanceId, result.second.peerAppInstanceId)
        }

    // ---- Test 10: Notify remove ----

    @Test
    fun testNotifyRemove() =
        runBlocking {
            val a = createInstance("device-a")
            val b = createInstance("device-b")
            a.start()
            b.start()

            trustBToA(a, b)

            // Add B's handler to A's routing so removal can be verified
            a.syncRoutingApi.innerSyncHandlers[b.appInfo.appInstanceId] = mockk(relaxed = true)

            b.syncClientApi.notifyRemove(a.appInfo.appInstanceId, urlFor(a))

            // A's handlers should no longer contain B
            assertFalse(a.syncRoutingApi.innerSyncHandlers.containsKey(b.appInfo.appInstanceId))
        }

    // ---- Test 11: Notify exit ----

    @Test
    fun testNotifyExit() =
        runBlocking {
            val a = createInstance("device-a")
            val b = createInstance("device-b")
            a.start()
            b.start()

            trustBToA(a, b)

            // Create a mock SyncHandler for B in A's routing
            val mockHandler =
                mockk<SyncHandler>(relaxed = true) {
                    coEvery { markExit() } returns Unit
                }
            a.syncRoutingApi.innerSyncHandlers[b.appInfo.appInstanceId] = mockHandler

            b.syncClientApi.notifyExit(a.appInfo.appInstanceId, urlFor(a))

            // Give the coroutine scope time to execute markExit
            kotlinx.coroutines.delay(200.milliseconds)

            // markExit should have been called on B's handler in A
            coVerify { mockHandler.markExit() }
        }

    @Test
    fun legacyNotifyRemoveHasNoSideEffect() =
        runBlocking {
            val a = createInstance("device-a")
            val b = createInstance("device-b")
            a.start()
            b.start()

            trustBToA(a, b)
            a.syncRoutingApi.innerSyncHandlers[b.appInfo.appInstanceId] = mockk(relaxed = true)

            val response =
                b.pasteClient.get(urlBuilder = {
                    urlFor(a)(this)
                    buildUrl("sync", "notifyRemove")
                })

            assertEquals(HttpStatusCode.OK, response.status)
            assertTrue(a.syncRoutingApi.innerSyncHandlers.containsKey(b.appInfo.appInstanceId))
        }

    @Test
    fun plaintextSyncInfoHeartbeatHasNoSideEffect() =
        runBlocking {
            val a = createInstance("device-a")
            val b = createInstance("device-b")
            a.start()
            b.start()

            trustBToA(a, b)
            val syncInfo =
                SyncInfo(
                    appInfo = b.appInfo,
                    endpointInfo =
                        EndpointInfo(
                            deviceId = "test-device-id",
                            deviceName = "test-device",
                            platform = TestInstance.platform,
                            hostInfoList = emptyList(),
                            port = b.getPort(),
                        ),
                )

            val response =
                b.pasteClient.post(
                    syncInfo,
                    typeInfo<SyncInfo>(),
                    headersBuilder = {
                        append("targetAppInstanceId", a.appInfo.appInstanceId)
                    },
                    urlBuilder = {
                        urlFor(a)(this)
                        buildUrl("sync", "heartbeat", "syncInfo")
                    },
                )

            assertEquals(HttpStatusCode.OK, response.status)
            assertEquals(null, a.syncRoutingApi.syncInfo)
        }

    @Test
    fun authenticatedControlChallengeCannotBeReplayed() =
        runBlocking {
            val a = createInstance("device-a")
            val b = createInstance("device-b")
            a.start()
            b.start()

            trustBToA(a, b)
            val target = a.appInfo.appInstanceId
            val challengeResponse =
                b.pasteClient.get(
                    headersBuilder = { append("targetAppInstanceId", target) },
                    urlBuilder = {
                        urlFor(a)(this)
                        buildUrl("sync", "control", "challenge")
                    },
                )
            val challenge = challengeResponse.body<ControlChallenge>()
            val request =
                AuthenticatedControlRequest(
                    challengeId = challenge.id,
                    challengeNonce = challenge.nonce,
                    targetAppInstanceId = target,
                    operation = ControlOperation.NOTIFY_REMOVE,
                )

            suspend fun sendRequest() =
                b.pasteClient.post(
                    request,
                    typeInfo<AuthenticatedControlRequest>(),
                    headersBuilder = {
                        append("targetAppInstanceId", target)
                        append("secure", "1")
                    },
                    urlBuilder = {
                        urlFor(a)(this)
                        buildUrl("sync", "control", "notifyRemove")
                    },
                )

            a.syncRoutingApi.innerSyncHandlers[b.appInfo.appInstanceId] = mockk(relaxed = true)
            assertEquals(HttpStatusCode.OK, sendRequest().status)
            assertFalse(a.syncRoutingApi.innerSyncHandlers.containsKey(b.appInfo.appInstanceId))

            a.syncRoutingApi.innerSyncHandlers[b.appInfo.appInstanceId] = mockk(relaxed = true)
            assertTrue(sendRequest().status.value >= 400)
            assertTrue(a.syncRoutingApi.innerSyncHandlers.containsKey(b.appInfo.appInstanceId))
        }

    // ---- Test 12: Remote showToken and v2 trust routes are removed ----

    @Test
    fun testShowTokenRouteIsRemoved() =
        runBlocking {
            val a = createInstance("device-a")
            val b = createInstance("device-b")
            a.start()

            val response =
                b.pasteClient.get(
                    urlBuilder = {
                        urlFor(a)(this)
                        buildUrl("sync", "showToken")
                    },
                )

            assertEquals(HttpStatusCode.NotFound, response.status)
            assertFalse(b.syncClientApi.showToken(urlFor(a)) is SuccessResult)
            assertFalse(a.appTokenApi.refresh.value)
        }

    @Test
    fun testV2TrustRoutesAreRemoved() =
        runBlocking {
            val a = createInstance("v2-victim")
            val b = createInstance("v2-attacker")
            a.start()
            b.start()

            assertIs<FailureResult>(b.syncClientApi.exchangeKeys(a.appInfo.appInstanceId, 1000L, urlFor(a)))
            assertIs<FailureResult>(b.syncClientApi.trustV2Confirm(a.appInfo.appInstanceId, "localhost", urlFor(a)))
            assertIs<FailureResult>(b.syncClientApi.trustV2Cancel(1000L, urlFor(a)))
            assertFalse(a.secureIO.existCryptPublicKey(b.appInfo.appInstanceId))
        }

    // ---- Test 13: QR /sync/trust rate limiting & key validation ----

    @Test
    fun testQrTrustIsRateLimitedBySourceIpAndGlobalQuota() =
        runBlocking {
            val a = createInstance("rate-a", qrTrustRateLimiter = PairingRateLimiter(maxPerKey = 2, maxGlobal = 10))
            val b = createInstance("rate-b")
            val c = createInstance("rate-c")
            a.start()
            b.start()
            c.start()

            val token = a.openPairingSession()
            val wrongToken = (token + 1) % 1_000_000

            assertTokenInvalid(b.syncClientApi.trust(a.appInfo.appInstanceId, "localhost", wrongToken, urlFor(a)))
            assertTokenInvalid(b.syncClientApi.trust(a.appInfo.appInstanceId, "localhost", wrongToken, urlFor(a)))

            // Rotating appInstanceId from the same IP must still hit the IP limit.
            val rateLimited = c.syncClientApi.trust(a.appInfo.appInstanceId, "localhost", token, urlFor(a))
            assertIs<FailureResult>(rateLimited)
            assertEquals(
                StandardErrorCode.PAIRING_RATE_LIMITED.toErrorCode(),
                rateLimited.exception.getErrorCode(),
            )
            assertFalse(a.secureIO.existCryptPublicKey(c.appInfo.appInstanceId))
        }

    @Test
    fun testQrTrustRejectsInvalidCryptPublicKey() =
        runBlocking {
            val a = createInstance("key-a")
            val b = createInstance("key-b")
            a.start()
            b.start()

            val token = a.openPairingSession()
            val signPublicKey = b.secureKeyPair.getSignPublicKeyBytes(TestInstance.secureKeyPairSerializer)
            val pairingRequest =
                PairingRequest(
                    signPublicKey = signPublicKey,
                    cryptPublicKey = byteArrayOf(1, 2, 3, 4),
                    token = token,
                    timestamp = DateUtils.nowEpochMilliseconds(),
                )
            val signature =
                CryptographyUtils.signPairingRequest(
                    b.secureKeyPair.signKeyPair.privateKey,
                    pairingRequest,
                )
            val response =
                b.pasteClient.post(
                    TrustRequest(pairingRequest = pairingRequest, signature = signature),
                    typeInfo<TrustRequest>(),
                    urlBuilder = {
                        urlFor(a)(this)
                        buildUrl("sync", "trust")
                    },
                )

            assertTrue(response.status.value >= 400)
            assertFalse(a.secureIO.existCryptPublicKey(b.appInfo.appInstanceId))
        }
}
