package com.crosspaste.ui.devices

import com.crosspaste.app.AppInfo
import com.crosspaste.db.sync.HostInfo
import com.crosspaste.dto.sync.EndpointInfo
import com.crosspaste.dto.sync.SyncInfo
import com.crosspaste.platform.Platform
import com.crosspaste.utils.HostAndPort
import kotlinx.coroutines.test.runTest
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotNull
import kotlin.test.assertTrue

class AddDeviceDialogTest {

    private fun sampleSyncInfo(
        hosts: List<HostInfo>,
        appInstanceId: String = "peer-1",
    ): SyncInfo =
        SyncInfo(
            appInfo =
                AppInfo(
                    appInstanceId = appInstanceId,
                    appVersion = "1.0.0",
                    appRevision = "1",
                    userName = "peer",
                ),
            endpointInfo =
                EndpointInfo(
                    deviceId = "dev-1",
                    deviceName = "Peer Mac",
                    platform = Platform(name = Platform.MACOS, arch = "arm64", bitMode = 64, version = "15.0"),
                    hostInfoList = hosts,
                    port = 13129,
                ),
        )

    @Test
    fun prepareManualAddSyncInfo_prependsHostnameAheadOfAdvertisedIps() {
        val advertisedIp = HostInfo(networkPrefixLength = 24, hostAddress = "192.168.1.20")
        val result = prepareManualAddSyncInfo(sampleSyncInfo(listOf(advertisedIp)), "myhost.local")

        assertEquals(
            listOf(
                HostInfo(networkPrefixLength = 32, hostAddress = "myhost.local"),
                advertisedIp,
            ),
            result.endpointInfo.hostInfoList,
        )
    }

    @Test
    fun prepareManualAddSyncInfo_dedupsExistingHostnameCaseInsensitivelyAndMovesItFirst() {
        val advertisedIp = HostInfo(networkPrefixLength = 24, hostAddress = "192.168.1.20")
        val existingName = HostInfo(networkPrefixLength = 32, hostAddress = "MYHOST.LOCAL")
        val result =
            prepareManualAddSyncInfo(
                sampleSyncInfo(listOf(advertisedIp, existingName)),
                "myhost.local",
            )

        assertEquals(
            listOf(
                HostInfo(networkPrefixLength = 32, hostAddress = "myhost.local"),
                advertisedIp,
            ),
            result.endpointInfo.hostInfoList,
        )
    }

    @Test
    fun prepareManualAddSyncInfo_leavesIpv4EntryUntouched() {
        val advertisedIp = HostInfo(networkPrefixLength = 24, hostAddress = "192.168.1.20")
        val original = sampleSyncInfo(listOf(advertisedIp))
        val result = prepareManualAddSyncInfo(original, "192.168.1.20")

        assertEquals(original, result)
    }

    @Test
    fun fetchManualAddSyncInfo_fallsBackToResolvedIpv4ForOlderDiscoverablePeer() =
        runTest {
            val advertisedIp = HostInfo(networkPrefixLength = 24, hostAddress = "192.168.1.20")
            val dialedTargets = mutableListOf<HostAndPort>()

            val fetched =
                fetchManualAddSyncInfo(
                    dialedHost = "myhost.local",
                    dialedPort = 13129,
                    localAppInstanceId = "local-1",
                    fetchSyncInfo = { target ->
                        dialedTargets += target
                        when (target.host) {
                            "myhost.local" -> sampleSyncInfo(emptyList(), appInstanceId = "peer-1")
                            "192.168.1.20" -> sampleSyncInfo(listOf(advertisedIp), appInstanceId = "peer-1")
                            else -> null
                        }
                    },
                    resolveIpv4 = { "192.168.1.20" },
                )

            assertNotNull(fetched)
            assertEquals(listOf(HostAndPort("myhost.local", 13129), HostAndPort("192.168.1.20", 13129)), dialedTargets)
            val prepared = prepareManualAddSyncInfo(fetched, "myhost.local")
            assertEquals(
                listOf(HostInfo(32, "myhost.local"), advertisedIp),
                prepared.endpointInfo.hostInfoList,
            )
        }

    @Test
    fun fetchManualAddSyncInfo_preservesEmptyGuardWhenDiscoveryOffOnFallback() =
        runTest {
            val fetched =
                fetchManualAddSyncInfo(
                    dialedHost = "myhost.local",
                    dialedPort = 13129,
                    localAppInstanceId = "local-1",
                    fetchSyncInfo = { sampleSyncInfo(emptyList(), appInstanceId = "peer-1") },
                    resolveIpv4 = { "192.168.1.20" },
                )

            assertNotNull(fetched)
            assertTrue(fetched.endpointInfo.hostInfoList.isEmpty())
        }

    @Test
    fun fetchManualAddSyncInfo_rejectsFallbackWhenIdentityMismatches() =
        runTest {
            val advertisedIp = HostInfo(networkPrefixLength = 24, hostAddress = "192.168.1.20")
            val fetched =
                fetchManualAddSyncInfo(
                    dialedHost = "myhost.local",
                    dialedPort = 13129,
                    localAppInstanceId = "local-1",
                    fetchSyncInfo = { target ->
                        when (target.host) {
                            "myhost.local" -> sampleSyncInfo(emptyList(), appInstanceId = "peer-1")
                            "192.168.1.20" -> sampleSyncInfo(listOf(advertisedIp), appInstanceId = "other-peer")
                            else -> null
                        }
                    },
                    resolveIpv4 = { "192.168.1.20" },
                )

            assertNotNull(fetched)
            assertEquals("peer-1", fetched.appInfo.appInstanceId)
            assertTrue(fetched.endpointInfo.hostInfoList.isEmpty())
        }

    @Test
    fun fetchManualAddSyncInfo_skipsFallbackForSelfAndIpv4() =
        runTest {
            var resolveCalls = 0
            val selfResult =
                fetchManualAddSyncInfo(
                    dialedHost = "localhost",
                    dialedPort = 13129,
                    localAppInstanceId = "local-1",
                    fetchSyncInfo = { sampleSyncInfo(emptyList(), appInstanceId = "local-1") },
                    resolveIpv4 = {
                        resolveCalls++
                        "192.168.1.10"
                    },
                )
            val ipv4Result =
                fetchManualAddSyncInfo(
                    dialedHost = "192.168.1.20",
                    dialedPort = 13129,
                    localAppInstanceId = "local-1",
                    fetchSyncInfo = { sampleSyncInfo(emptyList(), appInstanceId = "peer-1") },
                    resolveIpv4 = {
                        resolveCalls++
                        "192.168.1.20"
                    },
                )

            assertNotNull(selfResult)
            assertNotNull(ipv4Result)
            assertEquals(0, resolveCalls)
        }
}
