import AppKit
import CrossPasteFFI
import SwiftUI

// MARK: - Devices Root Page (`DevicesContentView.kt` 1:1 parity)

public struct DevicesPageView: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var devicesStore: DevicesStore
    @ObservedObject public var router: MainWindowRouter

    @Environment(\.crossPasteTheme) private var theme
    @AppStorage("crosspaste.devices.offlineExpanded") private var offlineExpanded = false

    public init(
        localeStore: LocaleStore,
        devicesStore: DevicesStore,
        router: MainWindowRouter
    ) {
        self.localeStore = localeStore
        self.devicesStore = devicesStore
        self.router = router
    }

    public var body: some View {
        let snapshot = devicesStore.snapshot
        ZStack(alignment: .bottomTrailing) {
            MainWindowScrollView {
                VStack(alignment: .leading, spacing: CrossPasteUISize.tiny) {
                    // My Devices Section (`MyDevicesSection.kt`)
                    DeviceSectionHeader(
                        title: localeStore.t("my_devices"),
                        topPadding: 0
                    ) {
                        if !snapshot.offlineDevices.isEmpty {
                            OfflineDevicesToggle(
                                localeStore: localeStore,
                                count: snapshot.offlineDevices.count,
                                isExpanded: $offlineExpanded
                            )
                        }
                    }

                    // Local device leading row (`LocalDeviceRow.kt`)
                    LocalDeviceRowCard(
                        localeStore: localeStore,
                        localDevice: snapshot.localDevice
                    ) {
                        devicesStore.activeDialog = .currentDevice
                    }

                    // Online paired devices
                    ForEach(snapshot.onlineDevices, id: \.appInstanceId) { device in
                        PairedDeviceRowCard(
                            localeStore: localeStore,
                            devicesStore: devicesStore,
                            device: device,
                            isClickable: true
                        ) {
                            router.navigate(to: .deviceDetail(device.appInstanceId))
                        }
                    }

                    // Offline paired devices (when expanded)
                    if offlineExpanded {
                        ForEach(snapshot.offlineDevices, id: \.appInstanceId) { device in
                            PairedDeviceRowCard(
                                localeStore: localeStore,
                                devicesStore: devicesStore,
                                device: device,
                                isClickable: true
                            ) {
                                router.navigate(to: .deviceDetail(device.appInstanceId))
                            }
                        }
                    }

                    // Nearby Devices Section (`DevicesContentView.kt`)
                    DeviceSectionHeader(
                        title: localeStore.t("nearby_devices"),
                        topPadding: CrossPasteUISize.medium
                    ) {
                        NearbyRefreshButton(searching: snapshot.searchingNearby) {
                            devicesStore.refreshNearbyDevices()
                        }
                    }

                    if !snapshot.nearbyDevices.isEmpty {
                        ForEach(snapshot.nearbyDevices, id: \.appInstanceId) { device in
                            NearbyDeviceRowCard(
                                localeStore: localeStore,
                                devicesStore: devicesStore,
                                device: device,
                                isClickable: true
                            ) {
                                router.navigate(to: .nearbyDeviceDetail(device.appInstanceId))
                            }
                        }
                    } else if snapshot.searchingNearby {
                        SearchingNearbyDevicesCard(localeStore: localeStore)
                    } else {
                        NotFoundNearbyDevicesCard(localeStore: localeStore)
                    }
                }
                .padding(.horizontal, CrossPasteUISize.medium)
                .padding(.bottom, 80) // AppUISize.titanic
            }

            // Floating Action Button (`+ 手动添加设备`)
            AddDeviceFloatingButton(title: localeStore.t("add_device_manually")) {
                devicesStore.activeDialog = .addDevice
            }
            .padding(.trailing, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.medium)
        }
        .onAppear {
            devicesStore.refreshAllDevices()
        }
    }
}

struct BlockedDeviceRowCard: View {
    @ObservedObject var localeStore: LocaleStore
    let device: NearbyDeviceViewModel
    let onUnblock: () -> Void

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        DeviceCardContainer(isClickable: false, onClick: nil) {
            HStack(spacing: CrossPasteUISize.medium) {
                DevicePlatformBadge(icon: device.platformKind.icon, tint: theme.infoColor)
                    .fixedSize()

                VStack(alignment: .leading, spacing: 2) {
                    Text(device.deviceName)
                        .font(theme.font(size: 15, weight: .semibold))
                        .foregroundStyle(theme.onBackground)
                        .lineLimit(1)
                        .truncationMode(.tail)

                    Text("\(device.platformDisplayName) \(device.platformVersion)")
                        .font(theme.font(size: 12, weight: .regular))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .lineLimit(1)
                        .truncationMode(.tail)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .layoutPriority(0)

                CircleIconActionButton(
                    icon: .remove,
                    containerColor: theme.errorContainer,
                    contentColor: theme.onErrorContainer,
                    helpText: localeStore.t("remove_blacklist"),
                    action: onUnblock
                )
                .fixedSize()
                .layoutPriority(1)
            }
        }
    }
}

// MARK: - Device Detail Page (`DeviceDetailContentView.kt` 1:1 parity)

public struct DeviceDetailPageView: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var devicesStore: DevicesStore
    @ObservedObject public var router: MainWindowRouter
    public let appInstanceId: String

    @Environment(\.crossPasteTheme) private var theme

    public init(
        localeStore: LocaleStore,
        devicesStore: DevicesStore,
        router: MainWindowRouter,
        appInstanceId: String
    ) {
        self.localeStore = localeStore
        self.devicesStore = devicesStore
        self.router = router
        self.appInstanceId = appInstanceId
    }

    public var body: some View {
        let device = devicesStore.pairedDevice(for: appInstanceId)
        Group {
            if let device {
                MainWindowScrollView {
                    VStack(alignment: .leading, spacing: CrossPasteUISize.xLarge) {
                        PairedDeviceRowCard(
                            localeStore: localeStore,
                            devicesStore: devicesStore,
                            device: device,
                            isClickable: false,
                            onClick: nil
                        )

                        if device.versionRelation != .equalTo {
                            IncompatibleDeviceSection(
                                localeStore: localeStore,
                                versionRelation: device.versionRelation
                            )
                        }

                        SyncControlSection(
                            localeStore: localeStore,
                            devicesStore: devicesStore,
                            device: device
                        )

                        DeviceInfoSection(
                            localeStore: localeStore,
                            rows: pairedInfoRows(for: device)
                        )
                    }
                    .padding(.horizontal, CrossPasteUISize.medium)
                    .padding(.bottom, CrossPasteUISize.medium)
                }
            } else {
                Color.clear
            }
        }
        .onAppear {
            if devicesStore.pairedDevice(for: appInstanceId) == nil {
                router.navigateAndClearStack(to: .devices)
            }
        }
        .onChange(of: devicesStore.snapshot.revision) {
            if devicesStore.pairedDevice(for: appInstanceId) == nil {
                router.navigateAndClearStack(to: .devices)
            }
        }
    }

    private func pairedInfoRows(for device: PairedDeviceViewModel) -> [(String, String)] {
        let unknown = localeStore.t("unknown")
        return [
            (localeStore.t("app_version"), device.appVersion),
            (localeStore.t("user_name"), device.userName),
            (localeStore.t("device_id"), device.deviceId),
            (localeStore.t("arch"), device.arch),
            (localeStore.t("connect_host"), device.connectHostAddress ?? unknown),
            (localeStore.t("port"), device.port == 0 ? unknown : String(device.port)),
        ]
    }
}

// MARK: - Nearby Device Detail Page (`NearbyDeviceDetailContentView.kt` 1:1 parity)

public struct NearbyDeviceDetailPageView: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var devicesStore: DevicesStore
    @ObservedObject public var router: MainWindowRouter
    public let appInstanceId: String

    public init(
        localeStore: LocaleStore,
        devicesStore: DevicesStore,
        router: MainWindowRouter,
        appInstanceId: String
    ) {
        self.localeStore = localeStore
        self.devicesStore = devicesStore
        self.router = router
        self.appInstanceId = appInstanceId
    }

    public var body: some View {
        let device = devicesStore.nearbyDevice(for: appInstanceId)
        Group {
            if let device {
                MainWindowScrollView {
                    VStack(alignment: .leading, spacing: CrossPasteUISize.xLarge) {
                        NearbyDeviceRowCard(
                            localeStore: localeStore,
                            devicesStore: devicesStore,
                            device: device,
                            isClickable: false,
                            onClick: nil
                        )

                        DeviceInfoSection(
                            localeStore: localeStore,
                            rows: nearbyInfoRows(for: device)
                        )
                    }
                    .padding(.horizontal, CrossPasteUISize.medium)
                    .padding(.bottom, CrossPasteUISize.medium)
                }
            } else {
                Color.clear
            }
        }
        .onAppear {
            if devicesStore.nearbyDevice(for: appInstanceId) == nil {
                router.navigateAndClearStack(to: .devices)
            }
        }
        .onChange(of: devicesStore.snapshot.revision) {
            if devicesStore.nearbyDevice(for: appInstanceId) == nil {
                router.navigateAndClearStack(to: .devices)
            }
        }
    }

    private func nearbyInfoRows(for device: NearbyDeviceViewModel) -> [(String, String)] {
        var rows: [(String, String)] = [
            (localeStore.t("app_version"), device.appVersion),
            (localeStore.t("user_name"), device.userName),
            (localeStore.t("device_id"), device.deviceId),
            (localeStore.t("arch"), device.arch),
        ]
        if device.hostAddresses.count == 1 {
            rows.append(("IP", device.hostAddresses[0]))
        } else if device.hostAddresses.count > 1 {
            for (index, addr) in device.hostAddresses.enumerated() {
                rows.append(("IP \(index)", addr))
            }
        }
        rows.append((localeStore.t("port"), String(device.port)))
        return rows
    }
}

// MARK: - Section Header & Offline Toggle

private struct DeviceSectionHeader<Trailing: View>: View {
    let title: String
    var topPadding: CGFloat = 0
    @ViewBuilder let trailing: () -> Trailing

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        HStack(alignment: .center) {
            Text(title)
                .font(theme.font(size: 14, weight: .semibold))
                .foregroundStyle(theme.sectionTitleColor)
            Spacer(minLength: 8)
            trailing()
        }
        .padding(.top, topPadding)
        .padding(.horizontal, CrossPasteUISize.tiny)
        .padding(.bottom, CrossPasteUISize.tiny3X)
    }
}

private struct OfflineDevicesToggle: View {
    @ObservedObject var localeStore: LocaleStore
    let count: Int
    @Binding var isExpanded: Bool

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        HStack(spacing: CrossPasteUISize.tiny2X) {
            Toggle("", isOn: $isExpanded)
                .toggleStyle(.switch)
                .labelsHidden()
                .controlSize(.small)

            Text("\(localeStore.t(isExpanded ? "hide_offline" : "show_offline")) (\(count))")
                .font(theme.font(size: 12, weight: .medium))
                .foregroundStyle(theme.onSurfaceVariant)
        }
    }
}

private struct NearbyRefreshButton: View {
    let searching: Bool
    let onClick: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var rotationAngle: Double = 0

    var body: some View {
        Button(action: onClick) {
            CrossPasteIconView(.refresh, size: CrossPasteUISize.large2X)
                .foregroundStyle(theme.primary)
                .rotationEffect(.degrees(rotationAngle))
                .frame(width: CrossPasteUISize.xxLarge, height: CrossPasteUISize.xxLarge)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(searching)
        .onChange(of: searching) { _, isSearching in
            if isSearching {
                withAnimation(.linear(duration: 1.0).repeatForever(autoreverses: false)) {
                    rotationAngle = 360
                }
            } else {
                withAnimation(.easeOut(duration: 0.2)) {
                    rotationAngle = 0
                }
            }
        }
        .onAppear {
            if searching {
                withAnimation(.linear(duration: 1.0).repeatForever(autoreverses: false)) {
                    rotationAngle = 360
                }
            }
        }
    }
}

// MARK: - Device Row Cards (`DeviceRowContent.kt` 1:1 parity)

private struct DeviceCardContainer<Content: View>: View {
    let isClickable: Bool
    let onClick: (() -> Void)?
    @ViewBuilder let content: () -> Content

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    private var enabled: Bool { isClickable && onClick != nil }

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: CrossPasteUISize.medium, style: .continuous)
        let cardContent = content()
            .padding(CrossPasteUISize.medium)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(
                theme.isDark && isHovered && enabled
                    ? theme.surfaceContainerHighest
                    : theme.sectionCardBackground
            )
            .clipShape(shape)
            .shadow(
                color: !theme.isDark && isHovered && enabled
                    ? Color.black.opacity(0.08)
                    : Color.clear,
                radius: !theme.isDark && isHovered && enabled ? 4 : 0,
                x: 0,
                y: !theme.isDark && isHovered && enabled ? 2 : 0
            )
            .contentShape(shape)

        if enabled, let onClick {
            cardContent
                .onTapGesture(perform: onClick)
                .onHover { hovered in
                    withAnimation(.easeInOut(duration: 0.12)) {
                        isHovered = hovered
                    }
                }
        } else {
            cardContent
        }
    }
}

private struct LocalDeviceRowCard: View {
    @ObservedObject var localeStore: LocaleStore
    let localDevice: LocalDeviceViewModel
    let onClick: () -> Void

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        DeviceCardContainer(isClickable: true, onClick: onClick) {
            HStack(spacing: CrossPasteUISize.medium) {
                DevicePlatformBadge(icon: localDevice.platformKind.icon, tint: theme.primary)

                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: CrossPasteUISize.tiny) {
                        Text(localDevice.deviceName)
                            .font(theme.font(size: 15, weight: .semibold))
                            .foregroundStyle(theme.onBackground)
                            .lineLimit(1)
                            .truncationMode(.tail)

                        Text(localeStore.t("this_device"))
                            .font(theme.font(size: 12, weight: .bold))
                            .foregroundStyle(theme.primary)
                            .lineLimit(1)
                    }

                    Text("\(localDevice.platformDisplayName) \(localDevice.platformVersion)")
                        .font(theme.font(size: 12, weight: .regular))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .lineLimit(1)
                        .truncationMode(.tail)
                }

                Spacer(minLength: 0)
            }
        }
    }
}

private struct PairedDeviceRowCard: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var devicesStore: DevicesStore
    let device: PairedDeviceViewModel
    let isClickable: Bool
    let onClick: (() -> Void)?

    @Environment(\.crossPasteTheme) private var theme
    @State private var isManuallyRefreshing = false
    @State private var connectingVisible = false
    @State private var connectingSince: Date?
    @State private var holdTask: Task<Void, Never>?

    private var rawConnecting: Bool {
        isManuallyRefreshing || device.connectState == .connecting
    }

    var body: some View {
        let visual = SyncStateVisual.resolve(
            device: device,
            connecting: connectingVisible,
            theme: theme
        )

        DeviceCardContainer(isClickable: isClickable, onClick: onClick) {
            HStack(spacing: CrossPasteUISize.medium) {
                DevicePlatformBadge(icon: device.platformKind.icon, tint: visual.iconColor)
                    .fixedSize()

                VStack(alignment: .leading, spacing: 2) {
                    Text(device.displayName)
                        .font(theme.font(size: 15, weight: .semibold))
                        .foregroundStyle(theme.onBackground)
                        .lineLimit(1)
                        .truncationMode(.tail)

                    Text("\(device.platformDisplayName) \(device.platformVersion)")
                        .font(theme.font(size: 12, weight: .regular))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .lineLimit(1)
                        .truncationMode(.tail)

                    if device.isLegacyTransport {
                        let hintText = localeStore.t("legacy_transport_upgrade_hint")
                        HStack(spacing: 4) {
                            CrossPasteIconView(.warning, size: 12)
                            Text(hintText)
                                .font(theme.font(size: 11, weight: .medium))
                                .lineLimit(1)
                                .truncationMode(.tail)
                        }
                        .foregroundStyle(theme.warningColor)
                        .padding(.top, 2)
                        .help(hintText)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .layoutPriority(0)

                HStack(spacing: CrossPasteUISize.tiny) {
                    SyncStateTagView(localeStore: localeStore, style: visual.tag)

                    DeviceActionButtonView(
                        localeStore: localeStore,
                        device: device,
                        connecting: connectingVisible,
                        tagStyle: visual.tag,
                        onRefresh: {
                            guard !isManuallyRefreshing else { return }
                            isManuallyRefreshing = true
                            Task {
                                await devicesStore.refreshDevice(appInstanceId: device.appInstanceId)
                                isManuallyRefreshing = false
                            }
                        },
                        onPair: {
                            devicesStore.toVerifyDevice(appInstanceId: device.appInstanceId)
                        },
                        onUpgrade: {
                            if let url = URL(string: "https://github.com/CrossPaste/crosspaste-desktop/releases") {
                                NSWorkspace.shared.open(url)
                            }
                        }
                    )

                    MyDeviceMenuButton(
                        localeStore: localeStore,
                        onEditNickname: {
                            devicesStore.activeDialog = .editNote(device)
                        },
                        onRemoveDevice: {
                            devicesStore.activeDialog = .removeDevice(device)
                        }
                    )
                }
                .fixedSize(horizontal: true, vertical: false)
                .layoutPriority(1)
            }
        }
        .overlay(
            DeviceContextMenuOverlay(
                editNicknameTitle: localeStore.t("add_nickname"),
                removeDeviceTitle: localeStore.t("remove_device"),
                errorColor: NSColor(argb: theme.palette.scheme.error),
                onEditNickname: {
                    devicesStore.activeDialog = .editNote(device)
                },
                onRemoveDevice: {
                    devicesStore.activeDialog = .removeDevice(device)
                }
            )
        )
        .onAppear {
            syncConnectingIndicator(rawConnecting)
        }
        .onChange(of: rawConnecting) { _, next in
            syncConnectingIndicator(next)
        }
        .onDisappear {
            holdTask?.cancel()
        }
    }

    /// 1:1 port of Kotlin `rememberConnectingIndicator` (holds visible for >= 1s to prevent flicker).
    private func syncConnectingIndicator(_ connecting: Bool) {
        holdTask?.cancel()
        if connecting {
            connectingSince = Date()
            connectingVisible = true
        } else if connectingVisible {
            let elapsed = Date().timeIntervalSince(connectingSince ?? Date())
            let remaining = max(0, 1.0 - elapsed)
            if remaining > 0 {
                holdTask = Task { @MainActor in
                    try? await Task.sleep(nanoseconds: UInt64(remaining * 1_000_000_000))
                    guard !Task.isCancelled else { return }
                    connectingVisible = false
                }
            } else {
                connectingVisible = false
            }
        }
    }
}

private struct NearbyDeviceRowCard: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var devicesStore: DevicesStore
    let device: NearbyDeviceViewModel
    let isClickable: Bool
    let onClick: (() -> Void)?

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        DeviceCardContainer(isClickable: isClickable, onClick: onClick) {
            HStack(spacing: CrossPasteUISize.medium) {
                DevicePlatformBadge(icon: device.platformKind.icon, tint: theme.infoColor)
                    .fixedSize()

                VStack(alignment: .leading, spacing: 2) {
                    Text(device.deviceName)
                        .font(theme.font(size: 15, weight: .semibold))
                        .foregroundStyle(theme.onBackground)
                        .lineLimit(1)
                        .truncationMode(.tail)

                    Text("\(device.platformDisplayName) \(device.platformVersion)")
                        .font(theme.font(size: 12, weight: .regular))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .lineLimit(1)
                        .truncationMode(.tail)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .layoutPriority(0)

                HStack(spacing: CrossPasteUISize.tiny) {
                    CircleIconActionButton(
                        icon: .block,
                        containerColor: theme.errorContainer,
                        contentColor: theme.onErrorContainer,
                        helpText: localeStore.t("block")
                    ) {
                        devicesStore.blockNearbyDevice(appInstanceId: device.appInstanceId)
                    }

                    CircleIconActionButton(
                        icon: .link,
                        containerColor: theme.primaryContainer,
                        contentColor: theme.onPrimaryContainer,
                        helpText: localeStore.t("pair")
                    ) {
                        devicesStore.pairNearbyDevice(appInstanceId: device.appInstanceId)
                    }
                }
                .fixedSize(horizontal: true, vertical: false)
                .layoutPriority(1)
            }
        }
    }
}

private struct DevicePlatformBadge: View {
    let icon: CrossPasteIcon
    let tint: Color
    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        ZStack {
            RoundedRectangle(cornerRadius: CrossPasteUISize.small2X, style: .continuous)
                .fill(theme.contentBackground)
                .frame(width: CrossPasteUISize.xxxxLarge, height: CrossPasteUISize.xxxxLarge)

            CrossPasteIconView(icon, size: CrossPasteUISize.xLarge)
                .foregroundStyle(tint)
        }
    }
}

// MARK: - Sync State Visuals & Action Buttons (`DeviceStateView.kt`, `DeviceActionButton.kt`)

private struct SyncStateTagStyle {
    let labelKey: String
    let containerColor: Color
    let contentColor: Color
    let icon: CrossPasteIcon
}

private struct SyncStateVisual {
    let iconColor: Color
    let tag: SyncStateTagStyle

    static func resolve(
        device: PairedDeviceViewModel,
        connecting: Bool,
        theme: CrossPasteTheme
    ) -> SyncStateVisual {
        if connecting {
            return SyncStateVisual(
                iconColor: theme.primary,
                tag: SyncStateTagStyle(
                    labelKey: "sync_status_connecting",
                    containerColor: theme.primary,
                    contentColor: theme.onPrimary,
                    icon: .autorenew
                )
            )
        }
        switch device.connectState {
        case .connected:
            if device.allowSend && device.allowReceive {
                return SyncStateVisual(
                    iconColor: theme.successColor,
                    tag: SyncStateTagStyle(
                        labelKey: "sync_status_synced",
                        containerColor: theme.successContainer,
                        contentColor: theme.successOnContainer,
                        icon: .syncAlt
                    )
                )
            } else if device.allowSend {
                return SyncStateVisual(
                    iconColor: theme.infoColor,
                    tag: SyncStateTagStyle(
                        labelKey: "sync_status_outgoing_only",
                        containerColor: theme.infoContainer,
                        contentColor: theme.infoOnContainer,
                        icon: .arrowForward
                    )
                )
            } else if device.allowReceive {
                return SyncStateVisual(
                    iconColor: theme.infoColor,
                    tag: SyncStateTagStyle(
                        labelKey: "sync_status_incoming_only",
                        containerColor: theme.infoContainer,
                        contentColor: theme.infoOnContainer,
                        icon: .arrowBack
                    )
                )
            } else {
                return SyncStateVisual(
                    iconColor: theme.neutralColor,
                    tag: SyncStateTagStyle(
                        labelKey: "sync_status_paused",
                        containerColor: theme.neutralContainer,
                        contentColor: theme.neutralOnContainer,
                        icon: .pause
                    )
                )
            }
        case .disconnected:
            return SyncStateVisual(
                iconColor: theme.error,
                tag: SyncStateTagStyle(
                    labelKey: "sync_status_disconnected",
                    containerColor: theme.errorContainer,
                    contentColor: theme.onErrorContainer,
                    icon: .linkOff
                )
            )
        case .unmatched:
            return SyncStateVisual(
                iconColor: theme.warningColor,
                tag: SyncStateTagStyle(
                    labelKey: "sync_status_unmatched",
                    containerColor: theme.warningContainer,
                    contentColor: theme.warningOnContainer,
                    icon: .warning
                )
            )
        case .unverified:
            return SyncStateVisual(
                iconColor: theme.infoColor,
                tag: SyncStateTagStyle(
                    labelKey: "sync_status_unverified",
                    containerColor: theme.warningContainer,
                    contentColor: theme.warningOnContainer,
                    icon: .shield
                )
            )
        case .incompatible:
            return SyncStateVisual(
                iconColor: theme.error,
                tag: SyncStateTagStyle(
                    labelKey: "sync_status_incompatible",
                    containerColor: theme.error,
                    contentColor: theme.onError,
                    icon: .close
                )
            )
        case .connecting:
            return SyncStateVisual(
                iconColor: theme.primary,
                tag: SyncStateTagStyle(
                    labelKey: "sync_status_connecting",
                    containerColor: theme.primary,
                    contentColor: theme.onPrimary,
                    icon: .autorenew
                )
            )
        }
    }
}

private struct SyncStateTagView: View {
    @ObservedObject var localeStore: LocaleStore
    let style: SyncStateTagStyle
    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        HStack(spacing: CrossPasteUISize.tiny3X) {
            CrossPasteIconView(style.icon, size: CrossPasteUISize.small)
                .foregroundStyle(style.contentColor)

            Text(localeStore.t(style.labelKey).uppercased())
                .font(theme.font(size: 11, weight: .bold))
                .foregroundStyle(style.contentColor)
                .lineLimit(1)
                .fixedSize(horizontal: true, vertical: false)
        }
        .padding(.horizontal, CrossPasteUISize.small3X)
        .frame(height: CrossPasteUISize.xLarge)
        .fixedSize(horizontal: true, vertical: false)
        .background(style.containerColor)
        .clipShape(RoundedRectangle(cornerRadius: CrossPasteUISize.tiny, style: .continuous))
        .shadow(color: Color.black.opacity(0.08), radius: 1.5, x: 0, y: 1)
    }
}

private struct DeviceActionButtonView: View {
    @ObservedObject var localeStore: LocaleStore
    let device: PairedDeviceViewModel
    let connecting: Bool
    let tagStyle: SyncStateTagStyle
    let onRefresh: () -> Void
    let onPair: () -> Void
    let onUpgrade: () -> Void

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        switch device.connectState {
        case .connecting, .disconnected:
            CircleIconActionButton(
                icon: .refresh,
                containerColor: tagStyle.containerColor,
                contentColor: tagStyle.contentColor,
                helpText: localeStore.t("refresh"),
                spinning: connecting,
                action: onRefresh
            )
        case .unverified:
            CircleIconActionButton(
                icon: .link,
                containerColor: theme.primaryContainer,
                contentColor: theme.onPrimaryContainer,
                helpText: localeStore.t("pair"),
                action: onPair
            )
        case .incompatible where device.versionRelation == .lowerThan:
            CircleIconActionButton(
                icon: .upgrade,
                containerColor: theme.tertiaryContainer,
                contentColor: theme.onTertiaryContainer,
                helpText: localeStore.t("upgrade"),
                action: onUpgrade
            )
        default:
            EmptyView()
        }
    }
}

private struct MyDeviceMenuButton: View {
    @ObservedObject var localeStore: LocaleStore
    let onEditNickname: () -> Void
    let onRemoveDevice: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false
    @State private var anchorView: NSView?

    var body: some View {
        Button {
            DeviceOverflowMenuPresenter.present(
                from: anchorView,
                editNicknameTitle: localeStore.t("add_nickname"),
                removeDeviceTitle: localeStore.t("remove_device"),
                errorColor: NSColor(argb: theme.palette.scheme.error),
                isRTL: localeStore.swiftUILayoutDirection == .rightToLeft,
                onEditNickname: onEditNickname,
                onRemoveDevice: onRemoveDevice
            )
        } label: {
            Image(systemName: "ellipsis")
                .font(.system(size: 14, weight: .semibold))
                .foregroundStyle(theme.onSurfaceVariant)
                .frame(width: CrossPasteUISize.xxLarge, height: CrossPasteUISize.xxLarge)
                .background(
                    Circle()
                        .fill(
                            theme.onSurface.opacity(
                                isHovered
                                    ? (theme.isDark ? 0.16 : 0.10)
                                    : (theme.isDark ? 0.08 : 0.05)
                            )
                        )
                )
                .contentShape(Circle())
        }
        .buttonStyle(.plain)
        .onHover { hovering in
            withAnimation(.easeInOut(duration: 0.12)) {
                isHovered = hovering
            }
        }
        .background(
            DeviceMenuAnchorRepresentable { view in
                if anchorView !== view {
                    anchorView = view
                }
            }
        )
    }
}

/// Transparent right-click / Control-click interceptor for paired device cards so secondary-clicking
/// anywhere on the row opens the same native `NSMenu` without interfering with left-clicks or hovers.
private struct DeviceContextMenuOverlay: NSViewRepresentable {
    let editNicknameTitle: String
    let removeDeviceTitle: String
    let errorColor: NSColor
    let onEditNickname: () -> Void
    let onRemoveDevice: () -> Void

    func makeNSView(context: Context) -> DeviceContextMenuNSView {
        let view = DeviceContextMenuNSView()
        update(view)
        return view
    }

    func updateNSView(_ nsView: DeviceContextMenuNSView, context: Context) {
        update(nsView)
    }

    private func update(_ view: DeviceContextMenuNSView) {
        view.editNicknameTitle = editNicknameTitle
        view.removeDeviceTitle = removeDeviceTitle
        view.errorColor = errorColor
        view.onEditNickname = onEditNickname
        view.onRemoveDevice = onRemoveDevice
    }
}

private final class DeviceContextMenuNSView: NSView {
    var editNicknameTitle: String = ""
    var removeDeviceTitle: String = ""
    var errorColor: NSColor = .systemRed
    var onEditNickname: () -> Void = {}
    var onRemoveDevice: () -> Void = {}

    override func hitTest(_ point: NSPoint) -> NSView? {
        guard let event = NSApp.currentEvent else { return nil }
        let isContextClick = event.type == .rightMouseDown
            || event.type == .rightMouseUp
            || (event.type == .leftMouseDown && event.modifierFlags.contains(.control))
        return isContextClick ? super.hitTest(point) : nil
    }

    override func menu(for event: NSEvent) -> NSMenu? {
        DeviceOverflowMenuPresenter.buildMenu(
            editNicknameTitle: editNicknameTitle,
            removeDeviceTitle: removeDeviceTitle,
            errorColor: errorColor,
            onEditNickname: onEditNickname,
            onRemoveDevice: onRemoveDevice
        ).menu
    }
}

/// Captures the backing `NSView` for the overflow button so native `NSMenu.popUp` can anchor to it.
private struct DeviceMenuAnchorRepresentable: NSViewRepresentable {
    let onResolve: (NSView) -> Void

    func makeNSView(context: Context) -> NSView {
        let view = NSView(frame: .zero)
        DispatchQueue.main.async {
            onResolve(view)
        }
        return view
    }

    func updateNSView(_ nsView: NSView, context: Context) {
        DispatchQueue.main.async {
            onResolve(nsView)
        }
    }
}

/// Builds and presents the native macOS `NSMenu` for paired-device overflow actions, with native
/// vibrancy material, SF Symbols, and explicit destructive red styling for "Remove Device" that
/// dynamically switches to native highlighted foreground styling on hover/selection.
@MainActor
public enum DeviceOverflowMenuPresenter {
    private final class MenuTarget: NSObject, NSMenuDelegate {
        let onEditNickname: () -> Void
        let onRemoveDevice: () -> Void
        weak var removeItem: NSMenuItem?
        let normalRemoveTitle: NSAttributedString
        let highlightedRemoveTitle: NSAttributedString
        let normalRemoveImage: NSImage?
        let highlightedRemoveImage: NSImage?
        private var isRemoveItemHighlighted = false

        init(
            onEditNickname: @escaping () -> Void,
            onRemoveDevice: @escaping () -> Void,
            normalRemoveTitle: NSAttributedString,
            highlightedRemoveTitle: NSAttributedString,
            normalRemoveImage: NSImage?,
            highlightedRemoveImage: NSImage?
        ) {
            self.onEditNickname = onEditNickname
            self.onRemoveDevice = onRemoveDevice
            self.normalRemoveTitle = normalRemoveTitle
            self.highlightedRemoveTitle = highlightedRemoveTitle
            self.normalRemoveImage = normalRemoveImage
            self.highlightedRemoveImage = highlightedRemoveImage
        }

        @objc func handleEditNickname(_ sender: NSMenuItem) {
            onEditNickname()
        }

        @objc func handleRemoveDevice(_ sender: NSMenuItem) {
            onRemoveDevice()
        }

        func menuWillOpen(_ menu: NSMenu) {
            applyRemoveItemStyle(highlighted: false)
        }

        func menu(_ menu: NSMenu, willHighlight item: NSMenuItem?) {
            applyRemoveItemStyle(highlighted: item != nil && item === removeItem)
        }

        func menuDidClose(_ menu: NSMenu) {
            applyRemoveItemStyle(highlighted: false)
        }

        private func applyRemoveItemStyle(highlighted: Bool) {
            guard isRemoveItemHighlighted != highlighted, let removeItem else { return }
            isRemoveItemHighlighted = highlighted
            if highlighted {
                removeItem.attributedTitle = highlightedRemoveTitle
                removeItem.image = highlightedRemoveImage
            } else {
                removeItem.attributedTitle = normalRemoveTitle
                removeItem.image = normalRemoveImage
            }
        }
    }

    public static func buildMenu(
        editNicknameTitle: String,
        removeDeviceTitle: String,
        errorColor: NSColor,
        onEditNickname: @escaping () -> Void,
        onRemoveDevice: @escaping () -> Void
    ) -> (menu: NSMenu, target: AnyObject) {
        let menuFont = NSFont.menuFont(ofSize: 0)
        let normalRemoveTitle = NSAttributedString(
            string: removeDeviceTitle,
            attributes: [
                .foregroundColor: errorColor,
                .font: menuFont,
            ]
        )
        let highlightedRemoveTitle = NSAttributedString(
            string: removeDeviceTitle,
            attributes: [
                .font: menuFont,
            ]
        )
        let highlightedRemoveImage: NSImage? = NSImage(
            systemSymbolName: "delete.left",
            accessibilityDescription: nil
        ).map { symbol in
            let template = (symbol.copy() as? NSImage) ?? symbol
            template.isTemplate = true
            return template
        }
        let normalRemoveImage: NSImage? = NSImage(
            systemSymbolName: "delete.left",
            accessibilityDescription: nil
        ).map { symbol in
            let colored = symbol.withSymbolConfiguration(
                NSImage.SymbolConfiguration(paletteColors: [errorColor])
            ) ?? (symbol.copy() as? NSImage ?? symbol)
            colored.isTemplate = false
            return colored
        }

        let target = MenuTarget(
            onEditNickname: onEditNickname,
            onRemoveDevice: onRemoveDevice,
            normalRemoveTitle: normalRemoveTitle,
            highlightedRemoveTitle: highlightedRemoveTitle,
            normalRemoveImage: normalRemoveImage,
            highlightedRemoveImage: highlightedRemoveImage
        )
        let menu = NSMenu()
        menu.autoenablesItems = false
        menu.delegate = target

        let editItem = NSMenuItem(
            title: editNicknameTitle,
            action: #selector(MenuTarget.handleEditNickname(_:)),
            keyEquivalent: ""
        )
        editItem.target = target
        editItem.representedObject = target
        editItem.image = NSImage(systemSymbolName: "pencil", accessibilityDescription: nil)
        menu.addItem(editItem)

        menu.addItem(.separator())

        let removeItem = NSMenuItem(
            title: removeDeviceTitle,
            action: #selector(MenuTarget.handleRemoveDevice(_:)),
            keyEquivalent: ""
        )
        removeItem.target = target
        removeItem.representedObject = target
        removeItem.attributedTitle = normalRemoveTitle
        removeItem.image = normalRemoveImage
        target.removeItem = removeItem
        menu.addItem(removeItem)

        return (menu, target)
    }

    public static func present(
        from anchorView: NSView?,
        editNicknameTitle: String,
        removeDeviceTitle: String,
        errorColor: NSColor,
        isRTL: Bool,
        onEditNickname: @escaping () -> Void,
        onRemoveDevice: @escaping () -> Void
    ) {
        let (menu, target) = buildMenu(
            editNicknameTitle: editNicknameTitle,
            removeDeviceTitle: removeDeviceTitle,
            errorColor: errorColor,
            onEditNickname: onEditNickname,
            onRemoveDevice: onRemoveDevice
        )
        withExtendedLifetime(target) {
            if let anchorView, anchorView.window != nil {
                menu.update()
                let bounds = anchorView.bounds
                let menuWidth = menu.size.width > 0 ? menu.size.width : 148
                let x = isRTL ? bounds.minX : bounds.maxX - menuWidth
                let y = anchorView.isFlipped ? bounds.maxY + 4 : bounds.minY - 4
                menu.popUp(positioning: nil, at: NSPoint(x: x, y: y), in: anchorView)
            } else {
                menu.popUp(positioning: nil, at: NSEvent.mouseLocation, in: nil)
            }
        }
    }
}

private struct CircleIconActionButton: View {
    let icon: CrossPasteIcon
    let containerColor: Color
    let contentColor: Color
    let helpText: String
    var spinning: Bool = false
    let action: () -> Void

    @State private var angle: Double = 0

    var body: some View {
        Button(action: action) {
            ZStack {
                Circle()
                    .fill(containerColor)
                    .frame(width: CrossPasteUISize.xxLarge, height: CrossPasteUISize.xxLarge)
                CrossPasteIconView(icon, size: CrossPasteUISize.large)
                    .foregroundStyle(contentColor)
                    .rotationEffect(.degrees(angle))
            }
        }
        .buttonStyle(.plain)
        .help(helpText)
        .onChange(of: spinning) { _, isSpinning in
            if isSpinning {
                withAnimation(.linear(duration: 1.0).repeatForever(autoreverses: false)) {
                    angle = 360
                }
            } else {
                withAnimation(.easeOut(duration: 0.2)) {
                    angle = 0
                }
            }
        }
        .onAppear {
            if spinning {
                withAnimation(.linear(duration: 1.0).repeatForever(autoreverses: false)) {
                    angle = 360
                }
            }
        }
    }
}

// MARK: - Empty / Searching Nearby States (`NotFoundNearByDevices.kt`, `SearchingNearbyDevices.kt`)

private struct SearchingNearbyDevicesCard: View {
    @ObservedObject var localeStore: LocaleStore
    @Environment(\.crossPasteTheme) private var theme
    @State private var pulsing = false
    @State private var ringRotation: Double = 0

    var body: some View {
        VStack(spacing: 0) {
            ZStack {
                // Soft radar pulse halo matching Kotlin `SearchingNearbyDevices.kt`
                Circle()
                    .fill(theme.primary)
                    .frame(width: 56, height: 56)
                    .scaleEffect(pulsing ? 1.18 : 0.84)
                    .opacity(pulsing ? 0.04 : 0.18)

                // Smooth outer circular track + rotating arc (mirrors Kotlin `CircularProgressIndicator`)
                Circle()
                    .stroke(theme.surfaceVariant, lineWidth: 3)
                    .frame(width: 72, height: 72)

                Circle()
                    .trim(from: 0, to: 0.28)
                    .stroke(
                        theme.primary,
                        style: StrokeStyle(lineWidth: 3, lineCap: .round)
                    )
                    .frame(width: 72, height: 72)
                    .rotationEffect(.degrees(ringRotation))

                CrossPasteIconView(.wifiFind, size: 30)
                    .foregroundStyle(theme.primary)
                    .opacity(pulsing ? 1.0 : 0.65)
            }
            .frame(width: 80, height: 80)

            Spacer().frame(height: CrossPasteUISize.xLarge)

            Text(localeStore.t("searching_for_nearby_devices"))
                .font(theme.font(size: 16, weight: .medium))
                .foregroundStyle(theme.onSurface)

            Spacer().frame(height: CrossPasteUISize.tiny)

            Text(localeStore.t("searching_for_nearby_devices_desc"))
                .font(theme.font(size: 14, weight: .regular))
                .foregroundStyle(theme.onSurfaceVariant)
                .multilineTextAlignment(.center)
        }
        .padding(CrossPasteUISize.xLarge)
        .frame(maxWidth: .infinity)
        .background(theme.sectionCardBackground)
        .clipShape(RoundedRectangle(cornerRadius: CrossPasteUISize.xLarge, style: .continuous))
        .onAppear {
            withAnimation(.easeInOut(duration: 1.2).repeatForever(autoreverses: true)) {
                pulsing = true
            }
            withAnimation(.linear(duration: 1.1).repeatForever(autoreverses: false)) {
                ringRotation = 360
            }
        }
    }
}

private struct NotFoundNearbyDevicesCard: View {
    @ObservedObject var localeStore: LocaleStore
    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        VStack(spacing: 0) {
            CrossPasteIconView(.wifiFind, size: 64)
                .foregroundStyle(theme.infoColor)

            Spacer().frame(height: CrossPasteUISize.medium)

            Text(localeStore.t("nearby_devices_not_found"))
                .font(theme.font(size: 16, weight: .medium))
                .foregroundStyle(theme.onSurface)

            Spacer().frame(height: CrossPasteUISize.tiny)

            Text(localeStore.t("nearby_devices_not_found_desc"))
                .font(theme.font(size: 14, weight: .regular))
                .foregroundStyle(theme.onSurfaceVariant)
                .multilineTextAlignment(.center)

            // DesktopPromoteGuide (`DesktopPromoteGuide.kt`)
            Spacer().frame(height: CrossPasteUISize.medium)

            Rectangle()
                .fill(theme.outlineVariant)
                .frame(height: 1)

            Spacer().frame(height: CrossPasteUISize.medium)

            Text(localeStore.t("get_other_platform_crosspaste"))
                .font(theme.font(size: 12, weight: .semibold))
                .foregroundStyle(theme.primary)

            Spacer().frame(height: CrossPasteUISize.small2X)

            Button {
                if let url = URL(string: "https://crosspaste.com/download") {
                    NSWorkspace.shared.open(url)
                }
            } label: {
                HStack(spacing: CrossPasteUISize.tiny3X) {
                    CrossPasteIconView(.download, size: CrossPasteUISize.medium)
                        .foregroundStyle(theme.surface)

                    VStack(alignment: .leading, spacing: 1) {
                        Text(localeStore.t("download"))
                            .font(theme.font(size: 8, weight: .regular))
                            .foregroundStyle(theme.surface)
                        Text("CrossPaste")
                            .font(theme.font(size: 13, weight: .semibold))
                            .foregroundStyle(theme.surface)
                    }
                }
                .padding(.horizontal, CrossPasteUISize.small2X)
                .padding(.vertical, CrossPasteUISize.tiny)
                .background(theme.onSurface)
                .clipShape(RoundedRectangle(cornerRadius: CrossPasteUISize.tiny, style: .continuous))
            }
            .buttonStyle(.plain)
        }
        .padding(CrossPasteUISize.xLarge)
        .frame(maxWidth: .infinity)
        .background(theme.sectionCardBackground)
        .clipShape(RoundedRectangle(cornerRadius: CrossPasteUISize.xLarge, style: .continuous))
    }
}

private struct AddDeviceFloatingButton: View {
    let title: String
    let action: () -> Void
    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: CrossPasteUISize.tiny3X) {
                CrossPasteIconView(.add, size: CrossPasteUISize.small)
                    .foregroundStyle(theme.successOnContainer)
                Text(title)
                    .font(theme.font(size: 13, weight: .medium))
                    .foregroundStyle(theme.successOnContainer)
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.vertical, 10)
            .background(theme.successSurface)
            .clipShape(Capsule())
            .shadow(
                color: Color.black.opacity(theme.isDark ? 0.45 : (isHovered ? 0.16 : 0.10)),
                radius: isHovered ? 8 : 5,
                x: 0,
                y: isHovered ? 4 : 2
            )
        }
        .buttonStyle(.plain)
        .onHover { hovered in
            withAnimation(.easeInOut(duration: 0.15)) {
                isHovered = hovered
            }
        }
    }
}

// MARK: - Detail Sections (`IncompatibleSection.kt`, `SyncControlSection.kt`, `DeviceInfoSection.kt`)

private struct IncompatibleDeviceSection: View {
    @ObservedObject var localeStore: LocaleStore
    let versionRelation: DeviceVersionRelation
    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        VStack(spacing: 0) {
            CrossPasteIconView(.warning, size: 64)
                .foregroundStyle(theme.error.opacity(0.8))

            Spacer().frame(height: CrossPasteUISize.medium)

            Text(localeStore.t("incompatible_with_device"))
                .font(theme.font(size: 16, weight: .bold))
                .foregroundStyle(theme.onErrorContainer)

            Spacer().frame(height: CrossPasteUISize.tiny)

            let detailKey = versionRelation == .lowerThan
                ? "local_version_low_desc"
                : "remote_version_low_desc"
            Text(localeStore.t(detailKey))
                .font(theme.font(size: 14, weight: .regular))
                .foregroundStyle(theme.onErrorContainer.opacity(0.8))
                .multilineTextAlignment(.center)
        }
        .padding(CrossPasteUISize.xLarge)
        .frame(maxWidth: .infinity)
        .background(theme.errorContainer)
        .clipShape(RoundedRectangle(cornerRadius: CrossPasteUISize.xLarge, style: .continuous))
    }
}

private struct SyncControlSection: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var devicesStore: DevicesStore
    let device: PairedDeviceViewModel
    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: CrossPasteUISize.small2X) {
            DeviceSectionHeader(title: localeStore.t("sync_control")) { EmptyView() }

            VStack(spacing: CrossPasteUISize.small2X) {
                SyncControlSwitchRow(
                    title: localeStore.t("allow_send_to"),
                    subtitle: device.displayName,
                    icon: .arrowForward,
                    isOn: Binding(
                        get: { device.allowSend },
                        set: { devicesStore.updateAllowSend(appInstanceId: device.appInstanceId, allowSend: $0) }
                    )
                )

                SyncControlSwitchRow(
                    title: localeStore.t("allow_receive_from"),
                    subtitle: device.displayName,
                    icon: .arrowBack,
                    isOn: Binding(
                        get: { device.allowReceive },
                        set: { devicesStore.updateAllowReceive(appInstanceId: device.appInstanceId, allowReceive: $0) }
                    )
                )
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.vertical, CrossPasteUISize.small2X)
            .background(theme.sectionCardBackground)
            .clipShape(RoundedRectangle(cornerRadius: CrossPasteUISize.xLarge, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: CrossPasteUISize.xLarge, style: .continuous)
                    .stroke(theme.sectionCardBorder, lineWidth: 1)
            )
        }
    }
}

private struct SyncControlSwitchRow: View {
    let title: String
    let subtitle: String
    let icon: CrossPasteIcon
    @Binding var isOn: Bool
    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        HStack(spacing: CrossPasteUISize.medium) {
            ZStack {
                RoundedRectangle(cornerRadius: CrossPasteUISize.small2X, style: .continuous)
                    .fill(theme.secondaryContainer)
                    .frame(width: CrossPasteUISize.xxxxLarge, height: CrossPasteUISize.xxxxLarge)
                CrossPasteIconView(icon, size: 22)
                    .foregroundStyle(theme.onSecondaryContainer)
            }

            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(theme.font(size: 14, weight: .medium))
                    .foregroundStyle(theme.onSurface)
                Text(subtitle)
                    .font(theme.font(size: 12, weight: .regular))
                    .foregroundStyle(theme.onSurfaceVariant)
                    .lineLimit(1)
            }

            Spacer(minLength: 8)

            Toggle("", isOn: $isOn)
                .toggleStyle(.switch)
                .labelsHidden()
        }
    }
}

private struct DeviceInfoSection: View {
    @ObservedObject var localeStore: LocaleStore
    let rows: [(String, String)]
    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: CrossPasteUISize.small2X) {
            DeviceSectionHeader(title: localeStore.t("device_info")) { EmptyView() }

            DeviceInfoCard(rows: rows)
        }
    }
}

private struct DeviceInfoCard: View {
    let rows: [(String, String)]
    var backgroundColor: Color? = nil
    var showBorder: Bool = true
    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: CrossPasteUISize.xLarge, style: .continuous)
        VStack(spacing: 0) {
            ForEach(Array(rows.enumerated()), id: \.offset) { index, row in
                HStack(alignment: .center, spacing: CrossPasteUISize.medium) {
                    Text(row.0)
                        .font(theme.font(size: 14, weight: .medium))
                        .foregroundStyle(theme.onSurfaceVariant)

                    Spacer(minLength: 8)

                    Text(row.1)
                        .font(theme.font(size: 14, weight: .regular))
                        .foregroundStyle(theme.onSurface)
                        .textSelection(.enabled)
                        .multilineTextAlignment(.trailing)
                }
                .padding(.vertical, CrossPasteUISize.small2X)

                if index < rows.count - 1 {
                    Rectangle()
                        .fill(theme.outlineVariant.opacity(0.5))
                        .frame(height: 1)
                }
            }
        }
        .padding(.horizontal, CrossPasteUISize.large2X)
        .padding(.vertical, CrossPasteUISize.tiny)
        .background(backgroundColor ?? theme.sectionCardBackground)
        .clipShape(shape)
        .overlay(
            shape.stroke(showBorder ? theme.sectionCardBorder : Color.clear, lineWidth: 1)
        )
    }
}

// MARK: - Dialogs (`CurrentDeviceDialog`, `AddDeviceDialog`, `EditNoteDialog`, `RemoveDeviceDialog`)

/// Centered in-window modal overlay with scrim backdrop matching Kotlin Compose `Dialog` /
/// `AlertDialog`: clicking outside the card dismisses when `dismissOnClickOutside` is enabled.
public struct DevicesModalOverlay: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var devicesStore: DevicesStore

    @Environment(\.crossPasteTheme) private var theme
    @State private var pairingDismissNonce = 0

    public init(localeStore: LocaleStore, devicesStore: DevicesStore) {
        self.localeStore = localeStore
        self.devicesStore = devicesStore
    }

    public var body: some View {
        if let unverified = devicesStore.snapshot.unverifiedDevice {
            modalContainer(
                dismissOnClickOutside: true,
                onDismiss: {
                    pairingDismissNonce &+= 1
                }
            ) {
                PairingV3TrustDeviceSheet(
                    localeStore: localeStore,
                    devicesStore: devicesStore,
                    device: unverified,
                    dismissNonce: pairingDismissNonce
                )
                .id(unverified.appInstanceId)
            }
        } else if let dialog = devicesStore.activeDialog {
            modalContainer(
                dismissOnClickOutside: true,
                onDismiss: { devicesStore.activeDialog = nil }
            ) {
                switch dialog {
                case .currentDevice:
                    CurrentDeviceSheet(
                        localeStore: localeStore,
                        localDevice: devicesStore.snapshot.localDevice,
                        onDismiss: { devicesStore.activeDialog = nil }
                    )
                case .addDevice:
                    AddDeviceSheet(
                        localeStore: localeStore,
                        devicesStore: devicesStore,
                        onDismiss: { devicesStore.activeDialog = nil }
                    )
                case let .editNote(device):
                    EditNoteSheet(
                        localeStore: localeStore,
                        devicesStore: devicesStore,
                        device: device,
                        onDismiss: { devicesStore.activeDialog = nil }
                    )
                case let .removeDevice(device):
                    RemoveDeviceSheet(
                        localeStore: localeStore,
                        devicesStore: devicesStore,
                        device: device,
                        onDismiss: { devicesStore.activeDialog = nil }
                    )
                }
            }
        }
    }

    private func modalContainer<Content: View>(
        dismissOnClickOutside: Bool,
        onDismiss: @escaping () -> Void,
        @ViewBuilder content: () -> Content
    ) -> some View {
        ZStack {
            Color.black.opacity(theme.isDark ? 0.55 : 0.32)
                .ignoresSafeArea()
                .contentShape(Rectangle())
                .onTapGesture {
                    if dismissOnClickOutside {
                        onDismiss()
                    }
                }

            content()
                .clipShape(RoundedRectangle(cornerRadius: CrossPasteUISize.xLarge, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: CrossPasteUISize.xLarge, style: .continuous)
                        .stroke(theme.outlineVariant.opacity(theme.isDark ? 0.6 : 0.35), lineWidth: 1)
                )
                .shadow(color: Color.black.opacity(theme.isDark ? 0.55 : 0.18), radius: 24, x: 0, y: 10)
        }
        .transition(.opacity)
        .zIndex(50)
    }
}

struct CurrentDeviceSheet: View {
    @ObservedObject var localeStore: LocaleStore
    let localDevice: LocalDeviceViewModel
    let onDismiss: () -> Void
    @Environment(\.crossPasteTheme) private var theme
    @State private var isCloseHovered = false

    var body: some View {
        let unknown = localeStore.t("unknown")
        let rows: [(String, String)] = [
            (localeStore.t("device_name"), localDevice.deviceName),
            (localeStore.t("user_name"), localDevice.userName),
            (localeStore.t("app_version"), localDevice.appVersion),
            (localeStore.t("device_id"), localDevice.deviceId),
            (localeStore.t("os"), "\(localDevice.platformDisplayName) \(localDevice.platformVersion)"),
            (localeStore.t("arch"), localDevice.arch),
            (localeStore.t("port"), localDevice.port == 0 ? unknown : String(localDevice.port)),
        ]

        VStack(alignment: .leading, spacing: CrossPasteUISize.medium) {
            HStack(spacing: CrossPasteUISize.medium) {
                CrossPasteIconView(.devices, size: CrossPasteUISize.xLarge)
                    .foregroundStyle(theme.primary)
                Text(localeStore.t("current_device"))
                    .font(theme.font(size: 20, weight: .semibold))
                    .foregroundStyle(theme.onSurface)
                Spacer()
                Button(action: onDismiss) {
                    CrossPasteIconView(.close, size: 18)
                        .foregroundStyle(theme.onSurfaceVariant)
                        .frame(width: 32, height: 32)
                        .background(
                            Circle()
                                .fill(isCloseHovered ? theme.onSurface.opacity(0.08) : Color.clear)
                        )
                        .contentShape(Circle())
                }
                .buttonStyle(.plain)
                .onHover { isCloseHovered = $0 }
            }

            Text(localeStore.t("current_device_desc"))
                .font(theme.font(size: 13, weight: .regular))
                .foregroundStyle(theme.onSurfaceVariant)
                .fixedSize(horizontal: false, vertical: true)

            DeviceInfoCard(
                rows: rows,
                backgroundColor: theme.surfaceContainer,
                showBorder: false
            )
        }
        .padding(CrossPasteUISize.large2X)
        .frame(width: 380)
        .background(theme.surface)
    }
}

private struct AddDeviceSheet: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var devicesStore: DevicesStore
    let onDismiss: () -> Void
    @Environment(\.crossPasteTheme) private var theme

    @State private var host = ""
    @State private var port = "13129"
    @State private var isLoading = false

    private var isInputValid: Bool {
        Self.isValidHost(host) && Self.validPort(port) != nil
    }

    var body: some View {
        VStack(alignment: .leading, spacing: CrossPasteUISize.xLarge) {
            HStack(spacing: CrossPasteUISize.medium) {
                CrossPasteIconView(.add, size: CrossPasteUISize.xLarge)
                    .foregroundStyle(theme.primary)
                Text(localeStore.t("add_device_manually"))
                    .font(theme.font(size: 20, weight: .semibold))
                    .foregroundStyle(theme.onSurface)
            }

            Text(localeStore.t("add_device_manually_desc"))
                .font(theme.font(size: 13, weight: .regular))
                .foregroundStyle(theme.onSurfaceVariant)
                .fixedSize(horizontal: false, vertical: true)

            VStack(alignment: .leading, spacing: CrossPasteUISize.medium) {
                CrossPasteDialogTextField(
                    label: localeStore.t("ip_or_host"),
                    placeholder: "192.168.0.10 / myhost.local",
                    text: $host,
                    isMonospaced: true,
                    isDisabled: isLoading,
                    onSubmit: submitAddDevice
                )
                .onChange(of: host) { _, next in
                    let sanitized = Self.sanitizeHostInput(next)
                    if sanitized != next {
                        host = sanitized
                    }
                }

                CrossPasteDialogPortField(
                    label: localeStore.t("port"),
                    placeholder: "13129",
                    port: $port,
                    isDisabled: isLoading,
                    onSubmit: submitAddDevice
                )
            }

            HStack(spacing: CrossPasteUISize.tiny) {
                Spacer()
                CrossPasteDialogButton(
                    title: localeStore.t("cancel"),
                    type: .text,
                    isEnabled: !isLoading,
                    action: onDismiss
                )

                CrossPasteDialogButton(
                    title: localeStore.t("confirm"),
                    type: .filled,
                    isEnabled: isInputValid,
                    isLoading: isLoading,
                    action: submitAddDevice
                )
            }
        }
        .padding(CrossPasteUISize.large2X)
        .frame(width: 380)
        .background(theme.surface)
    }

    private func submitAddDevice() {
        guard isInputValid, let portNum = Self.validPort(port), !isLoading else { return }
        let dialedHost = host.trimmingCharacters(in: .whitespacesAndNewlines)
        isLoading = true
        Task {
            let outcome = await devicesStore.addDeviceManually(ip: dialedHost, port: portNum)
            isLoading = false
            if outcome == .added {
                onDismiss()
            }
        }
    }

    private static func sanitizeHostInput(_ raw: String) -> String {
        CrossPasteFFI.sanitizeHostInput(raw: raw)
    }

    private static func isValidHost(_ raw: String) -> Bool {
        CrossPasteFFI.isValidHost(raw: raw)
    }

    private static func validPort(_ raw: String) -> UInt16? {
        CrossPasteFFI.parseValidPort(raw: raw)
    }
}

private struct EditNoteSheet: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var devicesStore: DevicesStore
    let device: PairedDeviceViewModel
    let onDismiss: () -> Void
    @Environment(\.crossPasteTheme) private var theme

    @State private var note: String

    init(
        localeStore: LocaleStore,
        devicesStore: DevicesStore,
        device: PairedDeviceViewModel,
        onDismiss: @escaping () -> Void
    ) {
        self.localeStore = localeStore
        self.devicesStore = devicesStore
        self.device = device
        self.onDismiss = onDismiss
        self._note = State(initialValue: device.displayName)
    }

    private var isValid: Bool {
        !note.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    var body: some View {
        VStack(alignment: .leading, spacing: CrossPasteUISize.xLarge) {
            HStack(spacing: CrossPasteUISize.medium) {
                CrossPasteIconView(.edit, size: CrossPasteUISize.xLarge)
                    .foregroundStyle(theme.primary)
                Text(localeStore.t("nickname_hint"))
                    .font(theme.font(size: 20, weight: .semibold))
                    .foregroundStyle(theme.onSurface)
            }

            Text(localeStore.t("nickname_desc"))
                .font(theme.font(size: 13, weight: .regular))
                .foregroundStyle(theme.onSurfaceVariant)
                .fixedSize(horizontal: false, vertical: true)

            CrossPasteDialogTextField(
                label: localeStore.t("nickname"),
                placeholder: device.noteName ?? device.deviceName,
                text: $note,
                onSubmit: submitNote
            )

            HStack(spacing: CrossPasteUISize.tiny) {
                Spacer()
                CrossPasteDialogButton(
                    title: localeStore.t("cancel"),
                    type: .text,
                    action: onDismiss
                )
                CrossPasteDialogButton(
                    title: localeStore.t("confirm"),
                    type: .filled,
                    isEnabled: isValid,
                    action: submitNote
                )
            }
        }
        .padding(CrossPasteUISize.large2X)
        .frame(width: 380)
        .background(theme.surface)
    }

    private func submitNote() {
        guard isValid else { return }
        devicesStore.updateNoteName(
            appInstanceId: device.appInstanceId,
            noteName: note.trimmingCharacters(in: .whitespacesAndNewlines)
        )
        onDismiss()
    }
}

private struct RemoveDeviceSheet: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var devicesStore: DevicesStore
    let device: PairedDeviceViewModel
    let onDismiss: () -> Void
    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: CrossPasteUISize.xLarge) {
            HStack(spacing: CrossPasteUISize.medium) {
                CrossPasteIconView(.backspace, size: CrossPasteUISize.xLarge)
                    .foregroundStyle(theme.error)
                Text(localeStore.t("remove_device"))
                    .font(theme.font(size: 20, weight: .semibold))
                    .foregroundStyle(theme.onSurface)
            }

            Text("\(device.displayName)\n\n\(localeStore.t("remove_device_confirm_desc"))")
                .font(theme.font(size: 13, weight: .regular))
                .foregroundStyle(theme.onSurfaceVariant)
                .fixedSize(horizontal: false, vertical: true)

            HStack(spacing: CrossPasteUISize.tiny) {
                Spacer()
                CrossPasteDialogButton(
                    title: localeStore.t("cancel"),
                    type: .text,
                    action: onDismiss
                )
                CrossPasteDialogButton(
                    title: localeStore.t("remove_device"),
                    type: .error
                ) {
                    devicesStore.removeDevice(appInstanceId: device.appInstanceId)
                    onDismiss()
                }
            }
        }
        .padding(CrossPasteUISize.large2X)
        .frame(width: 380)
        .background(theme.surface)
    }
}

// MARK: - Pairing v3 Trust Device Dialog (`PairingV3TrustDeviceDialog.kt` 1:1 parity)

struct PairingV3TrustDeviceSheet: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var devicesStore: DevicesStore
    let device: PairedDeviceViewModel
    var dismissNonce: Int = 0
    @Environment(\.crossPasteTheme) private var theme

    @State private var pinInput = ""
    @State private var isLoading = false
    @State private var uiError: PairingV3UiError?
    @State private var recovery: PairingV3Recovery = .none
    @State private var autoConfirmGate = TokenAutoConfirmGate()
    @FocusState private var pinFieldFocused: Bool

    private var session: PairingSessionViewModel? {
        devicesStore.latestInitiatorSession(for: device.appInstanceId)
    }

    private var hasSession: Bool { session != nil }
    private var isTerminal: Bool { session?.state.isTerminal == true }
    private var pinComplete: Bool { PairingTokenCardLogic.isCompleteAsciiPin(pinInput) }

    private var pinBinding: Binding<String> {
        Binding(
            get: { pinInput },
            set: { newValue in
                pinInput = PairingTokenCardLogic.sanitizePinInput(newValue)
            }
        )
    }

    private var canRetry: Bool {
        recovery != .none && (recovery == .retryStart || hasSession)
    }

    private var showConfirm: Bool {
        !isTerminal && uiError == nil
    }

    private var canSubmit: Bool {
        hasSession && !isTerminal && uiError == nil && recovery == .none && pinComplete
    }

    private var canAutoSubmit: Bool {
        canSubmit && !isLoading
    }

    private var inputLocked: Bool {
        isLoading || !hasSession || uiError != nil || recovery != .none
    }

    var body: some View {
        VStack(alignment: .leading, spacing: CrossPasteUISize.xLarge) {
            // Title
            HStack(spacing: CrossPasteUISize.medium) {
                CrossPasteIconView(.key, size: CrossPasteUISize.xLarge)
                    .foregroundStyle(theme.primary)
                Text(localeStore.t("pairing_v3_enter_pin_title"))
                    .font(theme.font(size: 20, weight: .semibold))
                    .foregroundStyle(theme.onSurface)
            }

            // Description
            Text(localeStore.t("pairing_v3_enter_pin_desc", ["device": device.displayName]))
                .font(theme.font(size: 13, weight: .regular))
                .foregroundStyle(theme.onSurfaceVariant)
                .fixedSize(horizontal: false, vertical: true)

            // Peer identity card with key fingerprint
            HStack(spacing: CrossPasteUISize.medium) {
                DevicePlatformBadge(icon: device.platformKind.icon, tint: theme.infoColor)
                VStack(alignment: .leading, spacing: 2) {
                    Text(device.displayName)
                        .font(theme.font(size: 15, weight: .semibold))
                        .foregroundStyle(theme.onBackground)
                        .lineLimit(1)
                    Text("\(device.platformDisplayName) \(device.platformVersion)")
                        .font(theme.font(size: 12, weight: .regular))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .lineLimit(1)
                }
                Spacer(minLength: 4)
                if let fingerprint = session?.peerKeyFingerprintDisplay, !fingerprint.isEmpty {
                    Text(fingerprint)
                        .font(.system(size: 12, weight: .medium, design: .monospaced))
                        .foregroundStyle(theme.onSurfaceVariant)
                }
            }
            .padding(CrossPasteUISize.small2X)
            .background(theme.surfaceContainerHigh)
            .clipShape(RoundedRectangle(cornerRadius: CrossPasteUISize.small2X, style: .continuous))

            // 6-digit PIN input boxes (1:1 port of Kotlin `TokenInputRow.kt`: 36×48 pt, 12 pt radius, SpaceBetween)
            if !isTerminal {
                HStack(spacing: 0) {
                    ForEach(0..<6, id: \.self) { index in
                        let char = index < pinInput.count
                            ? String(pinInput[pinInput.index(pinInput.startIndex, offsetBy: index)])
                            : ""
                        let isActive = pinFieldFocused && index == min(pinInput.count, 5) && !inputLocked
                        let boxShape = RoundedRectangle(
                            cornerRadius: TokenViewMetrics.digitBoxCornerRadius,
                            style: .continuous
                        )
                        Text(char)
                            .font(.system(size: 28, weight: .regular, design: .monospaced))
                            .foregroundStyle(uiError != nil ? theme.error : theme.primary)
                            .frame(
                                width: TokenViewMetrics.digitBoxWidth,
                                height: TokenViewMetrics.digitBoxHeight
                            )
                            .background(theme.surfaceContainerHighest)
                            .clipShape(boxShape)
                            .overlay(
                                boxShape.stroke(
                                    uiError != nil
                                        ? theme.error
                                        : (isActive ? theme.primary : theme.outlineVariant),
                                    lineWidth: isActive || uiError != nil
                                        ? CrossPasteUISize.tiny4X
                                        : CrossPasteUISize.tiny5X
                                )
                            )
                        if index < 5 {
                            Spacer(minLength: 0)
                        }
                    }
                }
                .opacity(inputLocked ? 0.5 : 1.0)
                .background(alignment: .topLeading) {
                    TextField("", text: pinBinding)
                        .textFieldStyle(.plain)
                        .focusEffectDisabled()
                        .foregroundStyle(.clear)
                        .tint(.clear)
                        .focused($pinFieldFocused)
                        .frame(width: 1, height: 1)
                        .clipped()
                        .opacity(0.001)
                        .allowsHitTesting(false)
                        .disabled(inputLocked)
                        .onSubmit {
                            if canSubmit { submitPin() }
                        }
                }
                .contentShape(Rectangle())
                .onTapGesture {
                    if !inputLocked {
                        pinFieldFocused = true
                    }
                }
            }

            // Error / terminal state feedback
            if let uiError {
                Text(localeStore.t(uiError.copyKey))
                    .font(theme.font(size: 12, weight: .regular))
                    .foregroundStyle(theme.error)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if let state = session?.state, state.isTerminal {
                Text(localeStore.t(state.copyKey))
                    .font(theme.font(size: 13, weight: .regular))
                    .foregroundStyle(theme.onSurfaceVariant)
            }

            // Actions
            HStack(spacing: CrossPasteUISize.tiny) {
                Spacer()
                CrossPasteDialogButton(
                    title: localeStore.t(isTerminal ? "pairing_v3_dismiss" : "cancel"),
                    type: .text,
                    isEnabled: !isLoading,
                    action: cancelPairing
                )

                if canRetry {
                    CrossPasteDialogButton(
                        title: localeStore.t("retry"),
                        type: .filled,
                        isEnabled: !isLoading,
                        isLoading: isLoading,
                        action: retryPairing
                    )
                } else if showConfirm {
                    CrossPasteDialogButton(
                        title: localeStore.t("confirm"),
                        type: .filled,
                        isEnabled: canSubmit,
                        isLoading: isLoading,
                        action: submitPin
                    )
                }
            }
        }
        .padding(CrossPasteUISize.large2X)
        .frame(width: 380)
        .background(theme.surface)
        .onAppear {
            if session == nil || session?.state.isTerminal == true {
                startPairing()
            }
            pinFieldFocused = true
        }
        .onChange(of: session?.tokenGeneration) {
            pinInput = ""
            uiError = nil
            recovery = .none
            pinFieldFocused = true
        }
        .onChange(of: canAutoSubmit) { _, ready in
            if ready, autoConfirmGate.tryConsume(canAutoConfirm: canAutoSubmit) {
                submitPin()
            }
        }
        .onChange(of: device.appInstanceId) { _, _ in
            autoConfirmGate = TokenAutoConfirmGate()
        }
        .onChange(of: dismissNonce) { _, _ in
            cancelPairing()
        }
        .onDisappear {
            if let active = devicesStore.latestActiveInitiatorSession(for: device.appInstanceId) {
                devicesStore.pairingV3CancelDetached(sessionId: active.sessionId)
            }
        }
    }

    private func startPairing() {
        guard !isLoading else { return }
        isLoading = true
        uiError = nil
        Task {
            let result = await devicesStore.pairingV3Start(peerAppInstanceId: device.appInstanceId)
            applyResult(result)
        }
    }

    private func submitPin() {
        guard let sessionId = session?.sessionId,
              !isLoading,
              PairingTokenCardLogic.isCompleteAsciiPin(pinInput) else { return }
        autoConfirmGate.markConsumed()
        isLoading = true
        uiError = nil
        let submittedPin = pinInput
        Task {
            let result = await devicesStore.pairingV3SubmitPin(sessionId: sessionId, pin: submittedPin)
            if case let .error(reason, rec) = result,
               reason == .incorrectPin,
               rec == .refreshOffer
            {
                // 1:1 with Kotlin `autoRefreshAfterIncorrectPin`: show incorrect PIN for 1s,
                // then refresh the offer and clear input automatically.
                uiError = .incorrectPin
                recovery = .none
                try? await Task.sleep(nanoseconds: 1_000_000_000)
                uiError = nil
                let refreshed = await devicesStore.pairingV3Recover(sessionId: sessionId)
                pinInput = ""
                applyResult(refreshed)
                pinFieldFocused = true
            } else {
                applyResult(result)
            }
        }
    }

    private func retryPairing() {
        guard !isLoading else { return }
        let currentSessionId = session?.sessionId
        switch recovery {
        case .retryStart:
            startPairing()
        case .refreshOffer, .retryCommit:
            guard let currentSessionId else { return }
            isLoading = true
            uiError = nil
            Task {
                let result = await devicesStore.pairingV3Recover(sessionId: currentSessionId)
                applyResult(result)
            }
        case .restart:
            guard let currentSessionId else { return }
            isLoading = true
            uiError = nil
            Task {
                let result = await devicesStore.pairingV3Restart(
                    sessionId: currentSessionId,
                    peerAppInstanceId: device.appInstanceId
                )
                applyResult(result)
            }
        case .none:
            break
        }
    }

    private func cancelPairing() {
        guard !isLoading else { return }
        isLoading = true
        let currentSession = session
        Task {
            defer { isLoading = false }
            if let currentSession {
                if currentSession.state.isTerminal {
                    _ = await devicesStore.pairingV3Dismiss(sessionId: currentSession.sessionId)
                } else {
                    _ = await devicesStore.pairingV3Cancel(sessionId: currentSession.sessionId)
                }
            }
            devicesStore.ignoreVerifyDevice(appInstanceId: device.appInstanceId)
        }
    }

    private func applyResult(_ result: PairingV3UiResult) {
        isLoading = false
        switch result {
        case .sessionReady, .paired:
            uiError = nil
            recovery = .none
        case let .error(reason, rec):
            uiError = reason
            recovery = rec
        }
    }
}
