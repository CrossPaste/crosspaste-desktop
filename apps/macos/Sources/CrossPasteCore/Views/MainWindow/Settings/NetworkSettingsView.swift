import AppKit
import CrossPasteFFI
import SwiftUI

// MARK: - Network / Sync (`NetworkSettingsContentView.kt` & `DesktopNetworkSettingsContentView.kt`)

/// 1:1 metadata for Sync Settings rows matching Kotlin `NetworkSettingsContentView.kt` & `PasteTypeExt.kt`.
public enum SyncSettingsSpec {
    /// Minimum allowed `maxSyncFileSize` (MB), matching Kotlin `Counter(rule = { it >= 0 })`
    /// with no artificial UI upper cap so stored/CLI values display verbatim.
    public static let minSyncFileSizeMib: Int64 = 0

    /// Formats the sync listener port matching Kotlin `if (config.port <= 0) "unknown" else config.port.toString()`.
    public static func formatPort(_ port: UInt16, unknownLabel: String) -> String {
        port == 0 ? unknownLabel : "\(port)"
    }

    public enum ContentTypeKind: Equatable, Sendable {
        case text
        case url
        case html
        case rtf
        case image
        case file
        case color
    }

    public struct ContentTypeItem: Equatable, Sendable {
        public let kind: ContentTypeKind
        public let localizationKey: String
        public let icon: CrossPasteIcon

        public init(kind: ContentTypeKind, localizationKey: String, icon: CrossPasteIcon) {
            self.kind = kind
            self.localizationKey = localizationKey
            self.icon = icon
        }
    }

    /// Exact order and icons from Kotlin `NetworkSettingsContentView.kt` + `PasteTypeExt.kt`.
    public static let contentTypeItems: [ContentTypeItem] = [
        ContentTypeItem(kind: .text, localizationKey: "sync_text", icon: .title),
        ContentTypeItem(kind: .url, localizationKey: "sync_url", icon: .link),
        ContentTypeItem(kind: .html, localizationKey: "sync_html", icon: .code),
        ContentTypeItem(kind: .rtf, localizationKey: "sync_rtf", icon: .article),
        ContentTypeItem(kind: .image, localizationKey: "sync_image", icon: .image),
        ContentTypeItem(kind: .file, localizationKey: "sync_file", icon: .docs),
        ContentTypeItem(kind: .color, localizationKey: "sync_color", icon: .palette),
    ]

    public static func isEnabled(_ kind: ContentTypeKind, in snapshot: SettingsSnapshot) -> Bool {
        switch kind {
        case .text: return snapshot.enableSyncText
        case .url: return snapshot.enableSyncUrl
        case .html: return snapshot.enableSyncHtml
        case .rtf: return snapshot.enableSyncRtf
        case .image: return snapshot.enableSyncImage
        case .file: return snapshot.enableSyncFile
        case .color: return snapshot.enableSyncColor
        }
    }

    public static func patch(for kind: ContentTypeKind, enabled: Bool) -> SettingsPatch {
        switch kind {
        case .text: return SettingsPatch(enableSyncText: enabled)
        case .url: return SettingsPatch(enableSyncUrl: enabled)
        case .html: return SettingsPatch(enableSyncHtml: enabled)
        case .rtf: return SettingsPatch(enableSyncRtf: enabled)
        case .image: return SettingsPatch(enableSyncImage: enabled)
        case .file: return SettingsPatch(enableSyncFile: enabled)
        case .color: return SettingsPatch(enableSyncColor: enabled)
        }
    }

    public static func isRecordEnabled(_ kind: ContentTypeKind, in snapshot: SettingsSnapshot) -> Bool {
        switch kind {
        case .text: return snapshot.enableRecordText
        case .url: return snapshot.enableRecordUrl
        case .html: return snapshot.enableRecordHtml
        case .rtf: return snapshot.enableRecordRtf
        case .image: return snapshot.enableRecordImage
        case .file: return snapshot.enableRecordFile
        case .color: return snapshot.enableRecordColor
        }
    }

    public static func recordPatch(for kind: ContentTypeKind, enabled: Bool) -> SettingsPatch {
        switch kind {
        case .text: return SettingsPatch(enableRecordText: enabled)
        case .url: return SettingsPatch(enableRecordUrl: enabled)
        case .html: return SettingsPatch(enableRecordHtml: enabled)
        case .rtf: return SettingsPatch(enableRecordRtf: enabled)
        case .image: return SettingsPatch(enableRecordImage: enabled)
        case .file: return SettingsPatch(enableRecordFile: enabled)
        case .color: return SettingsPatch(enableRecordColor: enabled)
        }
    }

    public static func iconColor(
        for kind: ContentTypeKind,
        in typeIcons: PasteTypeIconColorSet
    ) -> IconColorPair {
        switch kind {
        case .text: return typeIcons.text
        case .url: return typeIcons.url
        case .html: return typeIcons.html
        case .rtf: return typeIcons.rtf
        case .image: return typeIcons.image
        case .file: return typeIcons.file
        case .color: return typeIcons.color
        }
    }
}

struct NetworkSettingsView: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var settingsStore: SettingsStore
    @ObservedObject var devicesStore: DevicesStore

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        let s = settingsStore.snapshot
        let portText = SyncSettingsSpec.formatPort(s.port, unknownLabel: localeStore.t("unknown"))
        let typeIcons = theme.palette.pasteTypeIcons

        MainWindowScrollView {
            VStack(spacing: CrossPasteUISize.tiny) {
                SettingSectionHeader(title: localeStore.t("local_devices"))

                SettingSectionCard {
                    SettingSwitchRow(
                        title: localeStore.t("allow_discovery_by_new_devices"),
                        icon: .visibility,
                        iconColor: theme.iconColors.blue,
                        isSmall: true,
                        isOn: s.enableDiscovery
                    ) { v in
                        settingsStore.setDiscoveryEnabled(v)
                    }
                    SettingRowDivider()

                    if settingsStore.isLoadingNetworkInterfaces {
                        HStack {
                            ProgressView()
                                .controlSize(.small)
                            Spacer()
                        }
                        .padding(.horizontal, CrossPasteUISize.medium)
                        .frame(minHeight: CrossPasteUISize.smallSettingRowMinHeight)
                    } else if settingsStore.networkInterfaces.isEmpty {
                        HStack {
                            Text(localeStore.t("no_network_interface_available"))
                                .font(theme.font(size: 14, weight: .regular))
                                .foregroundStyle(theme.onSurface)
                            Spacer()
                        }
                        .padding(.horizontal, CrossPasteUISize.medium)
                        .frame(minHeight: CrossPasteUISize.smallSettingRowMinHeight)
                    } else {
                        ForEach(
                            Array(settingsStore.networkInterfaces.enumerated()),
                            id: \.offset
                        ) { _, info in
                            let isChecked = s.useNetworkInterfaces.contains(info.name)
                            NetworkInterfaceCheckboxRow(
                                info: info,
                                virtualLabel: localeStore.t("virtual"),
                                isChecked: isChecked
                            ) { nextChecked in
                                settingsStore.toggleNetworkInterface(
                                    info.name,
                                    isChecked: nextChecked
                                )
                            }
                        }
                    }

                    SettingRowDivider()
                    HStack(spacing: CrossPasteUISize.medium) {
                        SettingIconBadge(
                            icon: .power,
                            iconColor: theme.iconColors.purple,
                            isSmall: true
                        )
                        Text(localeStore.t("port"))
                            .font(theme.font(size: 14, weight: .regular))
                            .foregroundStyle(theme.onSurface)
                        Spacer(minLength: CrossPasteUISize.tiny)
                        Text(portText)
                            .font(theme.font(size: 14, weight: .regular).monospacedDigit())
                            .foregroundStyle(theme.onSurfaceVariant)
                    }
                    .padding(.horizontal, CrossPasteUISize.medium)
                    .padding(.vertical, 8)
                    .frame(minHeight: CrossPasteUISize.smallSettingRowMinHeight)
                }

                SettingSectionHeader(
                    title: localeStore.t("sync_settings"),
                    topPadding: CrossPasteUISize.medium
                )

                SettingSectionCard {
                    SettingSwitchRow(
                        title: localeStore.t("encrypted_sync"),
                        icon: .shield,
                        iconColor: theme.iconColors.green,
                        isSmall: true,
                        isOn: s.enableEncryptSync
                    ) { v in
                        settingsStore.update(SettingsPatch(enableEncryptSync: v))
                    }
                    SettingRowDivider()
                    SettingSwitchRow(
                        title: localeStore.t("sync_file_size_limit"),
                        icon: .syncAlt,
                        iconColor: theme.iconColors.indigo,
                        isSmall: true,
                        isOn: s.enabledSyncFileSizeLimit
                    ) { v in
                        withAnimation(.easeInOut(duration: 0.2)) {
                            _ = settingsStore.update(SettingsPatch(enabledSyncFileSizeLimit: v))
                        }
                    }
                    if s.enabledSyncFileSizeLimit {
                        VStack(spacing: 0) {
                            SettingRowDivider()
                            SettingCounterRow(
                                title: localeStore.t("max_sync_file_size"),
                                icon: .docs,
                                iconColor: theme.iconColors.red,
                                isSmall: true,
                                value: s.maxSyncFileSizeMib,
                                minimum: SyncSettingsSpec.minSyncFileSizeMib,
                                step: 1,
                                unit: "MB"
                            ) { v in
                                settingsStore.update(SettingsPatch(maxSyncFileSizeMib: v))
                            }
                        }
                        .transition(.opacity.combined(with: .move(edge: .top)))
                    }
                    SettingRowDivider()
                    SettingSwitchRow(
                        title: localeStore.t("auto_pull_missed_pastes"),
                        icon: .sync,
                        iconColor: theme.iconColors.blue,
                        isSmall: true,
                        isOn: s.enableAutoPastePull
                    ) { v in
                        withAnimation(.easeInOut(duration: 0.2)) {
                            _ = settingsStore.update(SettingsPatch(enableAutoPastePull: v))
                        }
                    }
                    if s.enableAutoPastePull {
                        VStack(spacing: 0) {
                            SettingRowDivider()
                            SettingSwitchRow(
                                title: localeStore.t("auto_pull_write_clipboard"),
                                icon: .contentPaste,
                                iconColor: theme.iconColors.purple,
                                isSmall: true,
                                isOn: s.enableAutoPullWriteClipboard
                            ) { v in
                                settingsStore.update(SettingsPatch(enableAutoPullWriteClipboard: v))
                            }
                        }
                        .transition(.opacity.combined(with: .move(edge: .top)))
                    }
                    SettingRowDivider()
                    SettingSwitchRow(
                        title: localeStore.t("enable_clipboard_relay"),
                        icon: .share,
                        iconColor: theme.iconColors.yellow,
                        isSmall: true,
                        isOn: s.enableClipboardRelay
                    ) { v in
                        settingsStore.update(SettingsPatch(enableClipboardRelay: v))
                    }
                }
                .animation(.easeInOut(duration: 0.2), value: s.enabledSyncFileSizeLimit)
                .animation(.easeInOut(duration: 0.2), value: s.enableAutoPastePull)

                SettingSectionHeader(
                    title: localeStore.t("sync_content_types"),
                    topPadding: CrossPasteUISize.medium,
                    infoTooltip: localeStore.t("sync_content_types_desc")
                )

                SettingSectionCard {
                    ForEach(Array(SyncSettingsSpec.contentTypeItems.enumerated()), id: \.offset) { index, item in
                        if index > 0 {
                            SettingRowDivider()
                        }
                        SettingSwitchRow(
                            title: localeStore.t(item.localizationKey),
                            icon: item.icon,
                            iconColor: SyncSettingsSpec.iconColor(for: item.kind, in: typeIcons),
                            isSmall: true,
                            isOn: SyncSettingsSpec.isEnabled(item.kind, in: s)
                        ) { v in
                            settingsStore.update(SyncSettingsSpec.patch(for: item.kind, enabled: v))
                        }
                    }
                }

                SettingSectionHeader(
                    title: localeStore.t("blacklist"),
                    topPadding: CrossPasteUISize.medium
                )

                if devicesStore.snapshot.blockedDevices.isEmpty {
                    SettingSectionCard {
                        HStack {
                            Text(localeStore.t("no_blocked_devices"))
                                .font(theme.font(size: 14, weight: .regular))
                                .foregroundStyle(theme.onSurface)
                            Spacer()
                        }
                        .padding(.horizontal, CrossPasteUISize.medium)
                        .frame(minHeight: CrossPasteUISize.smallSettingRowMinHeight)
                    }
                } else {
                    VStack(spacing: CrossPasteUISize.tiny) {
                        ForEach(devicesStore.snapshot.blockedDevices, id: \.appInstanceId) { blocked in
                            BlockedDeviceRowCard(
                                localeStore: localeStore,
                                device: blocked
                            ) {
                                devicesStore.unblockDevice(appInstanceId: blocked.appInstanceId)
                            }
                        }
                    }
                }
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.medium)
        }
    }
}

/// 1:1 compact checkbox matching Kotlin `SettingCheckboxView.kt` (`CompactCheckbox`: `16×16`, radius `4`).
private struct CompactCheckboxView: View {
    let isChecked: Bool

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: CrossPasteUISize.tiny3X, style: .continuous)
        ZStack {
            if isChecked {
                shape
                    .fill(theme.primary)
                CrossPasteIconView(.check, size: CrossPasteUISize.small2X)
                    .foregroundStyle(theme.onPrimary)
            } else {
                shape
                    .stroke(theme.outline, lineWidth: CrossPasteUISize.tiny5X)
            }
        }
        .frame(width: CrossPasteUISize.medium, height: CrossPasteUISize.medium)
    }
}

/// Custom `ToggleStyle` that renders Kotlin's `16×16` `CompactCheckbox` inside a native SwiftUI
/// `Toggle` so Tab keyboard navigation, Space activation, and checkbox accessibility semantics stay intact.
private struct CompactCheckboxRowToggleStyle: ToggleStyle {
    let isHovered: Bool

    @Environment(\.crossPasteTheme) private var theme

    func makeBody(configuration: Configuration) -> some View {
        Button {
            configuration.isOn.toggle()
        } label: {
            HStack(spacing: CrossPasteUISize.small2X) {
                CompactCheckboxView(isChecked: configuration.isOn)
                configuration.label
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .frame(
                maxWidth: .infinity,
                minHeight: CrossPasteUISize.smallSettingRowMinHeight,
                alignment: .leading
            )
            .background(isHovered ? theme.onSurface.opacity(0.04) : Color.clear)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(.isToggle)
    }
}

private struct NetworkInterfaceCheckboxRow: View {
    let info: NetworkInterfaceViewModel
    let virtualLabel: String
    let isChecked: Bool
    let onChange: (Bool) -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    var body: some View {
        Toggle(
            isOn: Binding(
                get: { isChecked },
                set: { onChange($0) }
            )
        ) {
            HStack(spacing: CrossPasteUISize.tiny) {
                HStack(spacing: CrossPasteUISize.small2X) {
                    Text(info.name)
                        .font(theme.font(size: 14, weight: .regular))
                        .foregroundStyle(theme.onSurface)
                        .lineLimit(1)

                    if info.isLikelyVirtual {
                        Text(virtualLabel)
                            .font(theme.font(size: 11, weight: .semibold))
                            .foregroundStyle(theme.onSecondaryContainer)
                            .padding(.horizontal, CrossPasteUISize.tiny)
                            .padding(.vertical, CrossPasteUISize.tiny4X)
                            .background(
                                RoundedRectangle(cornerRadius: CrossPasteUISize.medium, style: .continuous)
                                    .fill(theme.secondaryContainer)
                            )
                            .overlay(
                                RoundedRectangle(cornerRadius: CrossPasteUISize.medium, style: .continuous)
                                    .stroke(theme.outlineVariant, lineWidth: CrossPasteUISize.tiny5X)
                            )
                    }
                }

                Spacer(minLength: CrossPasteUISize.tiny)

                Text("\(info.hostAddress)/\(info.networkPrefixLength)")
                    .font(theme.font(size: 14, weight: .regular).monospacedDigit())
                    .foregroundStyle(theme.onSurfaceVariant)
                    .lineLimit(1)
            }
        }
        .toggleStyle(CompactCheckboxRowToggleStyle(isHovered: isHovered))
        .onHover { isHovered = $0 }
    }
}

