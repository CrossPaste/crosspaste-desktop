import AppKit
import CrossPasteFFI
import SwiftUI

// MARK: - Detail Sections (`IncompatibleSection.kt`, `SyncControlSection.kt`, `DeviceInfoSection.kt`)

struct IncompatibleDeviceSection: View {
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

struct LocalCloudSyncControlSection: View {
    @ObservedObject var localeStore: LocaleStore
    let localDevice: LocalDeviceViewModel
    @ObservedObject var settingsStore: SettingsStore
    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: CrossPasteUISize.small2X) {
            DeviceSectionHeader(title: localeStore.t("sync_control")) { EmptyView() }

            VStack(spacing: CrossPasteUISize.small2X) {
                SyncControlSwitchRow(
                    title: localeStore.t("cloud_allow_send"),
                    subtitle: "CrossPaste Cloud",
                    icon: .arrowForward,
                    isOn: Binding(
                        get: { localDevice.cloudAllowSend },
                        set: { _ = settingsStore.update(SettingsPatch(cloudAllowSend: $0)) }
                    )
                )

                SyncControlSwitchRow(
                    title: localeStore.t("cloud_allow_receive"),
                    subtitle: "CrossPaste Cloud",
                    icon: .arrowBack,
                    isOn: Binding(
                        get: { localDevice.cloudAllowReceive },
                        set: { _ = settingsStore.update(SettingsPatch(cloudAllowReceive: $0)) }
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

struct SyncControlSection: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var devicesStore: DevicesStore
    let device: DeviceUiModel
    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: CrossPasteUISize.small2X) {
            DeviceSectionHeader(title: localeStore.t("sync_control")) { EmptyView() }

            VStack(spacing: CrossPasteUISize.small2X) {
                if device.lan != nil {
                    SyncControlSwitchRow(
                        title: localeStore.t("allow_send_to"),
                        subtitle: device.displayName,
                        icon: .arrowForward,
                        isOn: Binding(
                            get: { device.allowSend },
                            set: { devicesStore.updateAllowSend(appInstanceId: device.appInstanceId, allowSend: $0) }
                        )
                    )
                }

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

struct DeviceInfoSection: View {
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

struct DeviceInfoCard: View {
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

