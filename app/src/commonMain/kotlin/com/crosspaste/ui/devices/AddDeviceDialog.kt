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
import kotlinx.coroutines.launch
import org.koin.compose.koinInject

@Composable
fun AddDeviceDialog(onDismiss: () -> Unit) {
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
                            // Hostnames (letters/hyphens) use a permissive filter; pure-IP
                            // input keeps the original octet-clamping formatting.
                            if (newValue.any { it.isLetter() || it == '-' }) {
                                val filtered =
                                    newValue.filter {
                                        it in 'a'..'z' || it in 'A'..'Z' || it in '0'..'9' || it == '.' || it == '-'
                                    }
                                if (filtered.length <= 253) {
                                    host = filtered
                                }
                            } else {
                                val formatted = NetUtils.formatIpInput(newValue)
                                if (formatted.length <= 15) {
                                    host = formatted
                                }
                            }
                        },
                        label = { Text(copywriter.getText("ip_or_host")) },
                        placeholder = { Text("192.168.0.10 / myhost.local") },
                        modifier = Modifier.fillMaxWidth(),
                        singleLine = true,
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
                        shape = small2XRoundedCornerShape,
                    )

                    PortTextField(
                        value = port,
                        onValueChange = { newValue -> port = newValue },
                        label = copywriter.getText("port"),
                        modifier = Modifier.fillMaxWidth(),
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
                isLoading = true
                coroutineScope.launch {
                    val hostAndPort = HostAndPort(host, port.toInt())
                    val result = syncClientApi.syncInfo { buildUrl(hostAndPort) }

                    val syncInfo = (result as? SuccessResult)?.getResult<SyncInfo>()

                    // When the user dialed a hostname, keep it as a connect candidate: the
                    // remote advertises only its interface IPs, which may be unreachable or
                    // change (DHCP), while the typed name is what actually reached it. Inject
                    // it so reconnect tries the stable name first. IP entry is left untouched
                    // to preserve the #4996 empty-address guard.
                    val effectiveSyncInfo =
                        syncInfo?.let { info ->
                            if (!NetUtils.isValidIp(host) &&
                                info.endpointInfo.hostInfoList.none { it.hostAddress == host }
                            ) {
                                info.copy(
                                    endpointInfo =
                                        info.endpointInfo.copy(
                                            hostInfoList =
                                                info.endpointInfo.hostInfoList +
                                                    HostInfo(networkPrefixLength = 32, hostAddress = host),
                                        ),
                                )
                            } else {
                                info
                            }
                        }

                    when {
                        effectiveSyncInfo != null && effectiveSyncInfo.endpointInfo.hostInfoList.isNotEmpty() -> {
                            syncManager.updateSyncInfoAndReconnect(effectiveSyncInfo)
                            onDismiss() // Close dialog after success
                        }
                        // Reached the device, but it named no address we could reach it at.
                        // Adding it would store a device row with nothing to connect to —
                        // exactly what made #4996 look like a successful add. The cause is on
                        // the far side (discovery switched off, or an older build reporting
                        // only the interface its own auto-select bound), so the address and
                        // firewall hints below would send the user hunting in the wrong place.
                        effectiveSyncInfo != null -> {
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
