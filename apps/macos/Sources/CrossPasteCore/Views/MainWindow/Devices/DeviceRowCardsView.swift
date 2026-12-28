import AppKit
import CrossPasteFFI
import SwiftUI

// MARK: - Device Row Cards (`DeviceRowContent.kt` 1:1 parity)

struct DeviceCardContainer<Content: View>: View {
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

struct LocalDeviceRowCard: View {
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

struct PairedDeviceRowCard: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var devicesStore: DevicesStore
    let device: DeviceUiModel
    let isClickable: Bool
    let onClick: (() -> Void)?

    @Environment(\.crossPasteTheme) private var theme
    @State private var isManuallyRefreshing = false
    @State private var connectingVisible = false
    @State private var connectingSinceUptime: TimeInterval?
    @State private var holdTask: Task<Void, Never>?

    private var rawConnecting: Bool {
        isManuallyRefreshing || (!device.cloudOnline && device.lan?.connectState == .connecting)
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

                    HStack(spacing: 6) {
                        let osLabel = [device.platformDisplayName, device.platformVersion]
                            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
                            .filter { !$0.isEmpty }
                            .joined(separator: " ")
                        if !osLabel.isEmpty {
                            Text(osLabel)
                                .font(theme.font(size: 12, weight: .regular))
                                .foregroundStyle(theme.onSurfaceVariant)
                                .lineLimit(1)
                                .truncationMode(.tail)
                        }
                        DeviceChannelBadgeView(
                            localeStore: localeStore,
                            channel: device.channel,
                            cloudOnline: device.cloudOnline
                        )
                    }

                    if device.lan?.isLegacyTransport == true {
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

                    if device.lan != nil {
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
                }
                .fixedSize(horizontal: true, vertical: false)
                .layoutPriority(1)
            }
        }
        .overlay {
            if device.lan != nil {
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
            }
        }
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
            connectingSinceUptime = ProcessInfo.processInfo.systemUptime
            connectingVisible = true
        } else if connectingVisible {
            let nowUptime = ProcessInfo.processInfo.systemUptime
            let elapsed = max(0, nowUptime - (connectingSinceUptime ?? nowUptime))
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

struct NearbyDeviceRowCard: View {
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

struct DevicePlatformBadge: View {
    let icon: CrossPasteIcon
    let tint: Color
    var backgroundColor: Color? = nil
    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        ZStack {
            RoundedRectangle(cornerRadius: CrossPasteUISize.small2X, style: .continuous)
                .fill(backgroundColor ?? theme.contentBackground)
                .frame(width: CrossPasteUISize.xxxxLarge, height: CrossPasteUISize.xxxxLarge)

            CrossPasteIconView(icon, size: CrossPasteUISize.xLarge)
                .foregroundStyle(tint)
        }
    }
}

// MARK: - Sync State Visuals & Action Buttons (`DeviceStateView.kt`, `DeviceActionButton.kt`)

struct SyncStateTagStyle {
    let labelKey: String
    let containerColor: Color
    let contentColor: Color
    let icon: CrossPasteIcon
}

struct DeviceChannelBadgeView: View {
    @ObservedObject var localeStore: LocaleStore
    let channel: DeviceTransportChannel
    let cloudOnline: Bool

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        let badge = resolveDeviceChannelBadge(channel: channel, cloudOnline: cloudOnline)
        let label = localeStore.t(deviceChannelBadgeI18nKey(badge: badge))
        let (icon, container, content): (CrossPasteIcon, Color, Color) = {
            switch badge {
            case .lanDirect:
                return (.link, theme.neutralContainer, theme.neutralOnContainer)
            case .cloudOnline:
                return (.cloud, theme.infoContainer, theme.infoOnContainer)
            case .cloudOffline:
                return (.cloud, theme.neutralContainer, theme.neutralOnContainer)
            case .dualChannel:
                return (.syncAlt, theme.primaryContainer, theme.onPrimaryContainer)
            }
        }()

        HStack(spacing: 3) {
            CrossPasteIconView(icon, size: 11)
                .foregroundStyle(content)
            Text(label)
                .font(theme.font(size: 10.5, weight: .medium))
                .foregroundStyle(content)
                .lineLimit(1)
        }
        .padding(.horizontal, 6)
        .padding(.vertical, 2)
        .background(Capsule().fill(container))
        .fixedSize(horizontal: true, vertical: false)
    }
}

struct SyncStateVisual {
    let iconColor: Color
    let tag: SyncStateTagStyle

    static func resolve(
        device: DeviceUiModel,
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
        if device.online {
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
        }
        switch device.lan?.connectState {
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
        case .connected, .disconnected, .none:
            return SyncStateVisual(
                iconColor: theme.error,
                tag: SyncStateTagStyle(
                    labelKey: "sync_status_disconnected",
                    containerColor: theme.errorContainer,
                    contentColor: theme.onErrorContainer,
                    icon: .linkOff
                )
            )
        }
    }
}

struct SyncStateTagView: View {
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

struct DeviceActionButtonView: View {
    @ObservedObject var localeStore: LocaleStore
    let device: DeviceUiModel
    let connecting: Bool
    let tagStyle: SyncStateTagStyle
    let onRefresh: () -> Void
    let onPair: () -> Void
    let onUpgrade: () -> Void

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        if let lan = device.lan {
            switch lan.connectState {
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
            case .incompatible where lan.versionRelation == .lowerThan:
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
}

struct MyDeviceMenuButton: View {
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
struct DeviceMenuAnchorRepresentable: NSViewRepresentable {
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

struct CircleIconActionButton: View {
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

