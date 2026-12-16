package com.crosspaste.ui.devices

import com.crosspaste.app.AppInfo
import com.crosspaste.db.sync.HostInfo
import com.crosspaste.dto.sync.EndpointInfo
import com.crosspaste.dto.sync.SyncInfo
import com.crosspaste.platform.Platform
import kotlin.test.Test
import kotlin.test.assertEquals

class AddDeviceDialogTest {

    private fun sampleSyncInfo(hosts: List<HostInfo>): SyncInfo =
        SyncInfo(
            appInfo =
                AppInfo(
                    appInstanceId = "peer-1",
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
}
