package com.crosspaste.ui.devices

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.window.DialogProperties
import com.composables.icons.materialsymbols.MaterialSymbols
import com.composables.icons.materialsymbols.rounded.Add
import com.crosspaste.app.AppInfo
import com.crosspaste.db.sync.HostInfo
import com.crosspaste.dto.sync.SyncInfo
import com.crosspaste.i18n.GlobalCopywriter
import com.crosspaste.net.clientapi.SuccessResult
import com.crosspaste.net.clientapi.SyncClientApi
import com.crosspaste.notification.MessageType
import com.crosspaste.notification.NotificationManager
import com.crosspaste.sync.SyncManager
import com.crosspaste.ui.LocalAppSizeValueState
import com.crosspaste.ui.base.DialogActionButton
import com.crosspaste.ui.base.DialogButtonType
import com.crosspaste.ui.base.PortTextField
import com.crosspaste.ui.theme.AppUISize.medium
import com.crosspaste.ui.theme.AppUISize.small2XRoundedCornerShape
import com.crosspaste.ui.theme.AppUISize.tiny
import com.crosspaste.ui.theme.AppUISize.xLarge
import com.crosspaste.utils.HostAndPort
import com.crosspaste.utils.NetUtils
import com.crosspaste.utils.buildUrl
import com.crosspaste.utils.ioDispatcher
import io.ktor.network.sockets.InetSocketAddress
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.koin.compose.koinInject

@Composable
fun AddDeviceDialog(onDismiss: () -> Unit) {
    val appInfo = koinInject<AppInfo>()
    val copywriter = koinInject<GlobalCopywriter>()
    val notificationManager = koinInject<NotificationManager>()
    val syncClientApi = koinInject<SyncClientApi>()
    val syncManager = koinInject<SyncManager>()

    val appSizeValue = LocalAppSizeValueState.current

    val coroutineScope = rememberCoroutineScope()

    var host by remember { mutableStateOf("") }

    var port by remember { mutableStateOf("13129") }

    var isLoading by remember { mutableStateOf(false) }

    val isDiscoveryBlocked = rememberNetworkDiscoveryBlocked()

    // Determine if the confirm button should be enabled
    val isInputValid =
        remember(host, port) {
            NetUtils.isValidHost(host) && NetUtils.isValidPort(port)
        }

    AlertDialog(
        modifier = Modifier.width(appSizeValue.dialogWidth),
        properties = DialogProperties(usePlatformDefaultWidth = false),
        onDismissRequest = onDismiss,
        title = {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier =
                    Modifier
                        .fillMaxWidth()
                        .padding(top = tiny),
            ) {
                Icon(
                    imageVector = MaterialSymbols.Rounded.Add,
                    contentDescription = null,
                    modifier = Modifier.size(xLarge),
                    tint = MaterialTheme.colorScheme.primary,
                )
                Spacer(modifier = Modifier.width(medium))
                Text(
                    text = copywriter.getText("add_device_manually"),
                    style = MaterialTheme.typography.headlineSmall,
                )
            }
        },
        text = {
            Column(
                modifier =
                    Modifier
                        .fillMaxWidth()
                        .padding(vertical = tiny),
                verticalArrangement = Arrangement.spacedBy(xLarge),
            ) {
                Text(
                    text = copywriter.getText("add_device_manually_desc"),
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    lineHeight = MaterialTheme.typography.bodyMedium.lineHeight * 1.2f,
                )

                NetworkDiscoveryBlockedNotice()

                Column(verticalArrangement = Arrangement.spacedBy(medium)) {
                    OutlinedTextField(
                        value = host,
                        onValueChange = { newValue ->
                            val filtered = NetUtils.filterHostInput(newValue)
                            if (filtered.length <= NetUtils.MAX_HOSTNAME_LENGTH) {
                                host = filtered
                            }
                        },
                        label = { Text(copywriter.getText("ip_or_host")) },
                        placeholder = { Text("192.168.0.10 / myhost.local") },
                        modifier = Modifier.fillMaxWidth(),
                        singleLine = true,
                        enabled = !isLoading,
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
                        shape = small2XRoundedCornerShape,
                    )

                    PortTextField(
                        value = port,
                        onValueChange = { newValue -> port = newValue },
                        label = copywriter.getText("port"),
                        modifier = Modifier.fillMaxWidth(),
                        enabled = !isLoading,
                    )
                }
            }
        },
        confirmButton = {
            DialogActionButton(
                text = copywriter.getText("confirm"),
                type = DialogButtonType.FILLED,
                enabled = isInputValid,
                isLoading = isLoading,
            ) {
                val dialedHost = NetUtils.normalizeHost(host)
                val dialedPort = port.toInt()
                isLoading = true
                coroutineScope.launch {
                    val syncInfo =
                        fetchManualAddSyncInfo(
                            dialedHost = dialedHost,
                            dialedPort = dialedPort,
                            localAppInstanceId = appInfo.appInstanceId,
                            fetchSyncInfo = { target ->
                                (syncClientApi.syncInfo { buildUrl(target) } as? SuccessResult)
                                    ?.getResult<SyncInfo>()
                            },
                        )

                    when {
                        syncInfo != null && syncInfo.appInfo.appInstanceId == appInfo.appInstanceId -> {
                            isLoading = false
                            notificationManager.sendNotification(
                                title = { it.getText("add_device_failed") },
                                message = { it.getText("add_device_check_address") },
                                messageType = MessageType.Error,
                            )
                        }
                        syncInfo != null && syncInfo.endpointInfo.hostInfoList.isNotEmpty() -> {
                            val effectiveSyncInfo = prepareManualAddSyncInfo(syncInfo, dialedHost)
                            syncManager.updateSyncInfoAndReconnect(effectiveSyncInfo)
                            onDismiss() // Close dialog after success
                        }
                        // Reached the device, but it named no address we could reach it at.
                        // Adding it would store a device row with nothing to connect to —
                        // exactly what made #4996 look like a successful add. The cause is on
                        // the far side (discovery switched off, or an older build reporting
                        // only the interface its own auto-select bound), so the address and
                        // firewall hints below would send the user hunting in the wrong place.
                        syncInfo != null -> {
                            isLoading = false
                            notificationManager.sendNotification(
                                title = { it.getText("add_device_failed") },
                                message = { it.getText("add_device_check_discoverable") },
                                messageType = MessageType.Error,
                            )
                        }
                        else -> {
                            isLoading = false
                            // The proactive banner shown above already explains a likely-blocking
                            // network. Only fall back to the generic firewall/IP notification when
                            // the network does not look blocking.
                            if (!isDiscoveryBlocked.value) {
                                notificationManager.sendNotification(
                                    title = { it.getText("add_device_failed") },
                                    message = {
                                        "1. ${it.getText("add_device_check_address")}\n" +
                                            "2. ${it.getText(
                                                "add_device_check_firewall",
                                            )}"
                                    },
                                    messageType = MessageType.Error,
                                )
                            }
                        }
                    }
                }
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) {
                Text(copywriter.getText("cancel"))
            }
        },
    )
}

/**
 * Resolves [host] to a routable IPv4 literal via Ktor's socket address resolver.
 * Runs on [ioDispatcher] because DNS/mDNS lookups may block.
 */
internal suspend fun resolveHostnameToIpv4(host: String): String? =
    withContext(ioDispatcher) {
        runCatching {
            val bytes = InetSocketAddress(host, 0).resolveAddress() ?: return@runCatching null
            if (bytes.size != 4) return@runCatching null
            val ip = bytes.joinToString(".") { (it.toInt() and 0xFF).toString() }
            NetUtils.normalizeRoutableIpv4(ip)
        }.getOrNull()
    }

/**
 * Fetches `/sync/syncInfo` for manual device add, with a resolved-IPv4 fallback for older
 * peers (e.g. 2.3.2.2845) whose server only matches literal IPv4 `Host` headers and thus
 * returns an empty `hostInfoList` for hostname requests even when discovery is enabled.
 * Discovery-off peers still return an empty list on the IPv4 query, preserving the #5000 guard.
 */
internal suspend fun fetchManualAddSyncInfo(
    dialedHost: String,
    dialedPort: Int,
    localAppInstanceId: String,
    fetchSyncInfo: suspend (HostAndPort) -> SyncInfo?,
    resolveIpv4: suspend (String) -> String? = ::resolveHostnameToIpv4,
): SyncInfo? {
    val initial = fetchSyncInfo(HostAndPort(dialedHost, dialedPort)) ?: return null
    if (initial.appInfo.appInstanceId == localAppInstanceId) {
        return initial
    }
    if (initial.endpointInfo.hostInfoList.isNotEmpty() || NetUtils.isValidIp(dialedHost)) {
        return initial
    }
    val resolvedIp = resolveIpv4(dialedHost) ?: return initial
    val fallback = fetchSyncInfo(HostAndPort(resolvedIp, dialedPort)) ?: return initial
    return if (
        fallback.appInfo.appInstanceId == initial.appInfo.appInstanceId &&
        fallback.endpointInfo.hostInfoList.isNotEmpty()
    ) {
        fallback
    } else {
        initial
    }
}

/**
 * When the user dialed a hostname, prepend it as a connect candidate so initial connect
 * and reconnect try the stable name first (even when the remote advertises interface IPs
 * that may change via DHCP). Only called after verifying the peer advertised at least one
 * address, preserving the #4996/#5000 empty-address guard when discovery is turned off.
 */
internal fun prepareManualAddSyncInfo(
    syncInfo: SyncInfo,
    dialedHost: String,
): SyncInfo {
    if (NetUtils.isValidIp(dialedHost)) {
        return syncInfo
    }
    val deduped =
        syncInfo.endpointInfo.hostInfoList.filterNot {
            it.hostAddress.equals(dialedHost, ignoreCase = true)
        }
    val manualHost = HostInfo(networkPrefixLength = 32, hostAddress = dialedHost)
    return syncInfo.copy(
        endpointInfo =
            syncInfo.endpointInfo.copy(
                hostInfoList = listOf(manualHost) + deduped,
            ),
    )
}
