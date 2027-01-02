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
                        localDevice: snapshot.localDevice,
                        isClickable: true
                    ) {
                        router.navigate(to: .localDeviceDetail)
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

// MARK: - Local Device Detail Page

public struct LocalDeviceDetailPageView: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var devicesStore: DevicesStore
    @ObservedObject public var settingsStore: SettingsStore

    public init(
        localeStore: LocaleStore,
        devicesStore: DevicesStore,
        settingsStore: SettingsStore
    ) {
        self.localeStore = localeStore
        self.devicesStore = devicesStore
        self.settingsStore = settingsStore
    }

    public var body: some View {
        let localDevice = devicesStore.snapshot.localDevice
        MainWindowScrollView {
            VStack(alignment: .leading, spacing: CrossPasteUISize.xLarge) {
                LocalDeviceRowCard(
                    localeStore: localeStore,
                    localDevice: localDevice,
                    isClickable: false,
                    onClick: nil
                )

                if localDevice.cloudEntitled {
                    LocalCloudSyncControlSection(
                        localeStore: localeStore,
                        localDevice: localDevice,
                        settingsStore: settingsStore
                    )
                }

                DeviceInfoSection(
                    localeStore: localeStore,
                    rows: localInfoRows(for: localDevice)
                )
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.medium)
        }
    }

    private func localInfoRows(for localDevice: LocalDeviceViewModel) -> [(String, String)] {
        let unknown = localeStore.t("unknown")
        return [
            (localeStore.t("device_name"), localDevice.deviceName),
            (localeStore.t("user_name"), localDevice.userName),
            (localeStore.t("app_version"), localDevice.appVersion),
            (localeStore.t("device_id"), localDevice.deviceId),
            (localeStore.t("os"), "\(localDevice.platformDisplayName) \(localDevice.platformVersion)"),
            (localeStore.t("arch"), localDevice.arch),
            (localeStore.t("port"), localDevice.port == 0 ? unknown : String(localDevice.port)),
        ]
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

                        if let lan = device.lan, lan.versionRelation != .equalTo {
                            IncompatibleDeviceSection(
                                localeStore: localeStore,
                                versionRelation: lan.versionRelation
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

    private func pairedInfoRows(for device: DeviceUiModel) -> [(String, String)] {
        let unknown = localeStore.t("unknown")
        let channelLabel = localeStore.t(
            resolveDevicePreferredChannelDetailI18nKey(device: device)
        )
        guard let lan = device.lan else {
            var rows: [(String, String)] = [
                (localeStore.t("device_sync_channel"), channelLabel),
                (localeStore.t("device_id"), device.deviceId),
            ]
            if !device.arch.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                rows.append((localeStore.t("arch"), device.arch))
            }
            return rows
        }
        return [
            (localeStore.t("device_sync_channel"), channelLabel),
            (localeStore.t("app_version"), lan.appVersion),
            (localeStore.t("user_name"), lan.userName),
            (localeStore.t("device_id"), device.deviceId),
            (localeStore.t("arch"), device.arch),
            (localeStore.t("connect_host"), lan.connectHostAddress ?? unknown),
            (localeStore.t("port"), lan.port == 0 ? unknown : String(lan.port)),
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

struct DeviceSectionHeader<Trailing: View>: View {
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

