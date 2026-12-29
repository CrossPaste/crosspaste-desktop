import AppKit
import CrossPasteFFI
import SwiftUI

// MARK: - Extensions Hub (`ExtensionContentView.kt` + `ProxySection.kt`)

public struct ExtensionHubView: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var settingsStore: SettingsStore
    @ObservedObject public var notificationStore: NotificationStore
    @ObservedObject public var pluginsStore: PluginsStore
    @ObservedObject public var router: MainWindowRouter

    @Environment(\.crossPasteTheme) private var theme
    @State private var isProxyExpanded = false

    @MainActor
    public init(
        localeStore: LocaleStore,
        settingsStore: SettingsStore,
        notificationStore: NotificationStore,
        pluginsStore: PluginsStore? = nil,
        router: MainWindowRouter
    ) {
        self.localeStore = localeStore
        self.settingsStore = settingsStore
        self.notificationStore = notificationStore
        self.pluginsStore = pluginsStore ?? PluginsStore()
        self.router = router
    }

    public var body: some View {
        MainWindowScrollView {
            VStack(alignment: .leading, spacing: CrossPasteUISize.tiny) {
                ProxySectionCard(
                    localeStore: localeStore,
                    settingsStore: settingsStore,
                    notificationStore: notificationStore,
                    isExpanded: $isProxyExpanded
                )

                SettingSectionHeader(
                    title: localeStore.t("extension"),
                    topPadding: CrossPasteUISize.medium
                )

                SettingSectionCard {
                    ExtensionNavRow(
                        title: localeStore.t("mcp_settings"),
                        subtitle: localeStore.t("mcp_settings_desc"),
                        icon: .code,
                        iconColor: theme.iconColors.indigo
                    ) {
                        router.navigate(to: .mcpSettings)
                    }
                    SettingRowDivider()
                    ExtensionNavRow(
                        title: localeStore.t("ocr_settings"),
                        subtitle: localeStore.t("ocr_macos_system_desc"),
                        icon: .documentScanner,
                        iconColor: theme.iconColors.violet
                    ) {
                        router.navigate(to: .ocrSettings)
                    }
                    SettingRowDivider()
                    ExtensionNavRow(
                        title: localeStore.t("command_line"),
                        subtitle: localeStore.t("install_cli_tool_desc"),
                        icon: .terminal,
                        iconColor: theme.iconColors.green
                    ) {
                        router.navigate(to: .cliTool)
                    }
                    SettingRowDivider()
                    ExtensionNavRow(
                        title: localeStore.t("plugins"),
                        subtitle: localeStore.t("plugins_desc"),
                        icon: .extension,
                        iconColor: theme.iconColors.purple,
                        showBadge: pluginsStore.crossMousePromo.showExtensionsBadge
                    ) {
                        router.navigate(to: .plugins)
                    }
                }
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.medium)
        }
    }
}

private struct ExtensionNavRow: View {
    let title: String
    let subtitle: String
    let icon: CrossPasteIcon
    let iconColor: IconColorPair
    var showBadge: Bool = false
    let action: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: CrossPasteUISize.medium) {
                SettingIconBadge(icon: icon, iconColor: iconColor)
                VStack(alignment: .leading, spacing: 3) {
                    Text(title)
                        .font(theme.font(size: 14, weight: .regular))
                        .foregroundStyle(theme.onSurface)
                        .lineLimit(1)
                    Text(subtitle)
                        .font(theme.font(size: 12, weight: .regular))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .lineLimit(2)
                }
                Spacer(minLength: CrossPasteUISize.tiny)
                if showBadge {
                    Circle()
                        .fill(theme.error)
                        .frame(width: 6, height: 6)
                }
                CrossPasteIconView(.chevronRight, size: 20)
                    .foregroundStyle(theme.onSurfaceVariant)
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.vertical, 12)
            .frame(minHeight: CrossPasteUISize.settingRowMinHeight)
            .background(isHovered ? theme.onSurface.opacity(0.04) : Color.clear)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { isHovered = $0 }
    }
}

// MARK: - Proxy Section (`ProxySection.kt`)

private struct ProxySectionCard: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var settingsStore: SettingsStore
    @ObservedObject var notificationStore: NotificationStore
    @Binding var isExpanded: Bool

    @Environment(\.crossPasteTheme) private var theme
    @State private var useManualProxy = false
    @State private var proxyProtocol = "HTTP"
    @State private var hostname = "127.0.0.1"
    @State private var port = "7890"
    @State private var isHeaderHovered = false

    var body: some View {
        SettingSectionCard {
            Button {
                withAnimation(.easeInOut(duration: 0.2)) {
                    isExpanded.toggle()
                }
            } label: {
                HStack(spacing: CrossPasteUISize.medium) {
                    SettingIconBadge(icon: .deviceHub, iconColor: theme.iconColors.cyan)
                    VStack(alignment: .leading, spacing: 3) {
                        Text(localeStore.t("proxy"))
                            .font(theme.font(size: 14, weight: .regular))
                            .foregroundStyle(theme.onSurface)
                        Text(localeStore.t("proxy_extension_network_requests"))
                            .font(theme.font(size: 12, weight: .regular))
                            .foregroundStyle(theme.onSurfaceVariant)
                            .lineLimit(2)
                    }
                    Spacer(minLength: CrossPasteUISize.tiny)
                    CrossPasteIconView(.expandMore, size: 20)
                        .foregroundStyle(theme.onSurfaceVariant)
                        .rotationEffect(.degrees(isExpanded ? 180 : 0))
                }
                .padding(.horizontal, CrossPasteUISize.medium)
                .padding(.vertical, 12)
                .frame(minHeight: CrossPasteUISize.settingRowMinHeight)
                .background(isHeaderHovered ? theme.onSurface.opacity(0.04) : Color.clear)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .onHover { isHeaderHovered = $0 }

            if isExpanded {
                VStack(alignment: .leading, spacing: CrossPasteUISize.small2X) {
                    Rectangle()
                        .fill(theme.outlineVariant)
                        .frame(height: CrossPasteUISize.tiny5X)

                    VStack(alignment: .leading, spacing: CrossPasteUISize.tiny3X) {
                        proxyRadioRow(
                            label: localeStore.t("no_proxy"),
                            selected: !useManualProxy
                        ) {
                            useManualProxy = false
                            settingsStore.update(SettingsPatch(useManualProxy: false))
                        }

                        proxyRadioRow(
                            label: localeStore.t("manual_proxy_configuration"),
                            selected: useManualProxy
                        ) {
                            useManualProxy = true
                        }
                    }

                    if useManualProxy {
                        VStack(alignment: .leading, spacing: CrossPasteUISize.medium) {
                            CrossPasteAnimatedSegmentedControl(
                                items: ["HTTP", "SOCKS"],
                                selectedItem: proxyProtocol,
                                label: { $0 }
                            ) { selected in
                                proxyProtocol = selected
                            }

                            HStack(spacing: CrossPasteUISize.tiny) {
                                CrossPasteDialogTextField(
                                    label: "Host",
                                    placeholder: "127.0.0.1",
                                    text: $hostname
                                )
                                .frame(maxWidth: .infinity)

                                CrossPasteDialogTextField(
                                    label: "Port",
                                    placeholder: "7890",
                                    text: $port
                                )
                                .frame(width: 110)
                            }

                            Button {
                                saveManualProxy()
                            } label: {
                                Text(localeStore.t("save_proxy_settings"))
                                    .font(theme.font(size: 13, weight: .semibold))
                                    .foregroundStyle(theme.onPrimary)
                                    .frame(maxWidth: .infinity)
                                    .padding(.vertical, 10)
                                    .background(Capsule().fill(theme.primary))
                            }
                            .buttonStyle(.plain)
                        }
                        .padding(.leading, CrossPasteUISize.tiny)
                    }
                }
                .padding(.horizontal, CrossPasteUISize.medium)
                .padding(.bottom, CrossPasteUISize.medium)
            }
        }
        .onAppear {
            syncFromSnapshot(settingsStore.snapshot)
        }
        .onChange(of: settingsStore.snapshot) { _, next in
            syncFromSnapshot(next)
        }
    }

    private func syncFromSnapshot(_ snap: SettingsSnapshot) {
        useManualProxy = snap.useManualProxy
        proxyProtocol = snap.proxyType
        hostname = snap.proxyHost
        port = snap.proxyPort
    }

    private func saveManualProxy() {
        guard let validated = CrossPasteFFI.validateManualProxy(
            rawHost: hostname,
            rawPort: port
        ) else {
            notificationStore.pushLocal(
                title: localeStore.t("add_device_check_address"),
                messageType: .error,
                durationMs: 3_000
            )
            return
        }
        let normalizedProtocol = CrossPasteFFI.normalizeProxyType(raw: proxyProtocol)
        let ok = settingsStore.update(
            SettingsPatch(
                useManualProxy: true,
                proxyType: normalizedProtocol,
                proxyHost: validated.host,
                proxyPort: validated.port
            )
        )
        if ok {
            notificationStore.pushLocal(
                title: localeStore.t("save_proxy_settings"),
                message: "\(normalizedProtocol) \(validated.host):\(validated.port)",
                messageType: .success,
                durationMs: 2_500
            )
        }
    }

    private func proxyRadioRow(label: String, selected: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: CrossPasteUISize.small2X) {
                ZStack {
                    Circle()
                        .stroke(selected ? theme.primary : theme.onSurfaceVariant, lineWidth: 2)
                        .frame(width: 18, height: 18)
                    if selected {
                        Circle()
                            .fill(theme.primary)
                            .frame(width: 10, height: 10)
                    }
                }
                Text(label)
                    .font(theme.font(size: 14, weight: .regular))
                    .foregroundStyle(theme.onSurface)
                Spacer(minLength: 0)
            }
            .padding(CrossPasteUISize.tiny)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}

// MARK: - Native macOS Vision OCR Settings

public struct OCRSettingsView: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var settingsStore: SettingsStore

    @Environment(\.crossPasteTheme) private var theme
    @State private var selectionMode: MacOSOCRLanguageMode = .auto
    @State private var selectedLanguages: [String] = []
    @State private var usesLanguageCorrection: Bool = MacOSOCRPreferences.usesLanguageCorrection()

    public init(localeStore: LocaleStore, settingsStore: SettingsStore) {
        self.localeStore = localeStore
        self.settingsStore = settingsStore
    }

    private var supportedLanguages: [String] {
        VisionOCRLanguageCatalog.systemSupportedLanguages()
    }

    private var requestStrategy: VisionOCRRequestStrategy {
        VisionOCRLanguageCatalog.resolveRequestStrategy(
            mode: selectionMode,
            preferredLanguages: selectedLanguages,
            supportedLanguages: supportedLanguages
        )
    }

    private var usesMultiScriptAutoFallback: Bool {
        if case .automaticMultiScriptFallback = requestStrategy {
            return true
        }
        return false
    }

    private var availableLanguages: [String] {
        let selectedSet = Set(selectedLanguages)
        let localeCode = localeStore.snapshot.locale
        return supportedLanguages
            .filter { !selectedSet.contains($0) }
            .sorted { lhs, rhs in
                let lhsName = VisionOCRLanguageCatalog.displayName(for: lhs, localeCode: localeCode)
                let rhsName = VisionOCRLanguageCatalog.displayName(for: rhs, localeCode: localeCode)
                return lhsName.localizedStandardCompare(rhsName) == .orderedAscending
            }
    }

    public var body: some View {
        MainWindowScrollView {
            VStack(alignment: .leading, spacing: CrossPasteUISize.tiny) {
                SettingSectionHeader(
                    title: localeStore.t("ocr_recognition_language"),
                    topPadding: 0
                )

                SettingSectionCard {
                    VStack(alignment: .leading, spacing: CrossPasteUISize.small2X) {
                        CrossPasteAnimatedSegmentedControl<MacOSOCRLanguageMode>(
                            items: [.auto, .custom],
                            selectedItem: selectionMode,
                            label: { mode in
                                switch mode {
                                case .auto:
                                    return localeStore.t("ocr_language_auto")
                                case .custom:
                                    return localeStore.t("ocr_language_custom")
                                }
                            }
                        ) { next in
                            selectionMode = next
                            MacOSOCRPreferences.saveMode(
                                next,
                                preservingLanguages: selectedLanguages,
                                supportedLanguages: supportedLanguages
                            )
                        }

                        Text(
                            localeStore.t(
                                selectionMode == .auto
                                    ? "ocr_language_auto_desc"
                                    : "ocr_language_custom_desc"
                            )
                        )
                        .font(theme.font(size: 12, weight: .regular))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .fixedSize(horizontal: false, vertical: true)
                    }
                    .padding(CrossPasteUISize.medium)
                    .frame(maxWidth: .infinity, alignment: .leading)

                    SettingRowDivider(leadingInset: CrossPasteUISize.medium)

                    SettingSwitchRow(
                        title: localeStore.t("ocr_language_correction"),
                        subtitle: localeStore.t("ocr_language_correction_desc"),
                        isOn: usesLanguageCorrection
                    ) { enabled in
                        usesLanguageCorrection = enabled
                        MacOSOCRPreferences.setUsesLanguageCorrection(enabled)
                    }
                }

                if usesMultiScriptAutoFallback {
                    HStack(alignment: .top, spacing: CrossPasteUISize.small2X) {
                        CrossPasteIconView(.infoFilled, size: 16)
                            .foregroundStyle(theme.infoColor)
                            .padding(.top, 1)
                        Text(localeStore.t("ocr_multiscript_auto_fallback_notice"))
                            .font(theme.font(size: 12, weight: .regular))
                            .foregroundStyle(theme.onSurface)
                            .fixedSize(horizontal: false, vertical: true)
                        Spacer(minLength: 0)
                    }
                    .padding(CrossPasteUISize.small2X)
                    .background(theme.infoContainer)
                    .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                    .padding(.top, CrossPasteUISize.tiny3X)
                }

                if selectionMode == .custom {
                    if !selectedLanguages.isEmpty {
                        SettingSectionHeader(
                            title: localeStore.t("ocr_preferred_languages"),
                            topPadding: CrossPasteUISize.medium
                        )

                        SettingSectionCard {
                            ForEach(Array(selectedLanguages.enumerated()), id: \.element) { index, code in
                                if index > 0 {
                                    SettingRowDivider(leadingInset: CrossPasteUISize.medium)
                                }
                                selectedLanguageRow(
                                    index: index,
                                    code: code,
                                    total: selectedLanguages.count
                                )
                            }
                        }
                    }

                    if !availableLanguages.isEmpty {
                        SettingSectionHeader(
                            title: localeStore.t("ocr_available_languages"),
                            topPadding: CrossPasteUISize.medium
                        )

                        SettingSectionCard {
                            ForEach(Array(availableLanguages.enumerated()), id: \.element) { index, code in
                                if index > 0 {
                                    SettingRowDivider(leadingInset: CrossPasteUISize.medium)
                                }
                                availableLanguageRow(code)
                            }
                        }
                    }
                }
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.medium)
        }
        .onAppear {
            loadFromPreferences()
        }
        .onChange(of: settingsStore.snapshot.ocrLanguage) { _, _ in
            // Only refresh from legacy Kotlin ocrLanguage if the user hasn't explicitly configured
            // macOS Vision OCR preferences yet.
            if !MacOSOCRPreferences.hasExplicitLanguagePreference() {
                loadFromPreferences()
            }
        }
    }

    private func loadFromPreferences() {
        let config = MacOSOCRPreferences.load(
            legacyOcrLanguage: settingsStore.snapshot.ocrLanguage,
            supportedLanguages: supportedLanguages
        )
        selectionMode = config.mode
        selectedLanguages = config.preferredLanguages
        usesLanguageCorrection = config.usesLanguageCorrection
    }

    private func selectedLanguageRow(index: Int, code: String, total: Int) -> some View {
        let displayName = VisionOCRLanguageCatalog.displayName(
            for: code,
            localeCode: localeStore.snapshot.locale
        )
        return HStack(spacing: CrossPasteUISize.small2X) {
            Text("\(index + 1)")
                .font(theme.font(size: 13, weight: .medium))
                .foregroundStyle(theme.onSurfaceVariant)
                .frame(width: 18, alignment: .leading)

            VStack(alignment: .leading, spacing: 2) {
                Text(displayName)
                    .font(theme.font(size: 14, weight: .medium))
                    .foregroundStyle(theme.onSurface)
                    .lineLimit(1)
                Text(code)
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(theme.onSurfaceVariant)
            }

            Spacer(minLength: CrossPasteUISize.tiny)

            if total > 1 {
                HStack(spacing: 4) {
                    Button {
                        moveLanguage(from: index, to: index - 1)
                    } label: {
                        CrossPasteIconView(.keyboardArrowUp, size: 16)
                            .foregroundStyle(
                                index > 0 ? theme.onSurfaceVariant : theme.onSurfaceVariant.opacity(0.3)
                            )
                            .frame(width: 24, height: 24)
                    }
                    .buttonStyle(.plain)
                    .disabled(index == 0)

                    Button {
                        moveLanguage(from: index, to: index + 1)
                    } label: {
                        CrossPasteIconView(.keyboardArrowDown, size: 16)
                            .foregroundStyle(
                                index < total - 1
                                    ? theme.onSurfaceVariant
                                    : theme.onSurfaceVariant.opacity(0.3)
                            )
                            .frame(width: 24, height: 24)
                    }
                    .buttonStyle(.plain)
                    .disabled(index >= total - 1)
                }
            }

            ocrActionPill(
                title: localeStore.t("remove"),
                background: theme.error.opacity(0.18),
                foreground: theme.error
            ) {
                removeLanguage(code)
            }
        }
        .padding(.horizontal, CrossPasteUISize.medium)
        .padding(.vertical, 10)
        .frame(minHeight: 48)
    }

    private func availableLanguageRow(_ code: String) -> some View {
        let displayName = VisionOCRLanguageCatalog.displayName(
            for: code,
            localeCode: localeStore.snapshot.locale
        )
        return HStack(spacing: CrossPasteUISize.small2X) {
            VStack(alignment: .leading, spacing: 2) {
                Text(displayName)
                    .font(theme.font(size: 14, weight: .regular))
                    .foregroundStyle(theme.onSurface)
                    .lineLimit(1)
                Text(code)
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(theme.onSurfaceVariant)
            }

            Spacer(minLength: CrossPasteUISize.tiny)

            ocrActionPill(
                title: localeStore.t("add"),
                background: theme.primaryContainer,
                foreground: theme.onPrimaryContainer
            ) {
                addLanguage(code)
            }
        }
        .padding(.horizontal, CrossPasteUISize.medium)
        .padding(.vertical, 10)
        .frame(minHeight: 48)
    }

    private func ocrActionPill(
        title: String,
        background: Color,
        foreground: Color,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            Text(title)
                .font(theme.font(size: 12, weight: .medium))
                .foregroundStyle(foreground)
                .padding(.horizontal, 12)
                .padding(.vertical, 5)
                .background(
                    RoundedRectangle(cornerRadius: 12, style: .continuous)
                        .fill(background)
                )
        }
        .buttonStyle(.plain)
    }

    private func addLanguage(_ code: String) {
        guard !selectedLanguages.contains(code) else { return }
        selectedLanguages.append(code)
        MacOSOCRPreferences.savePreferredLanguages(
            selectedLanguages,
            supportedLanguages: supportedLanguages
        )
    }

    private func removeLanguage(_ code: String) {
        selectedLanguages.removeAll { $0 == code }
        MacOSOCRPreferences.savePreferredLanguages(
            selectedLanguages,
            supportedLanguages: supportedLanguages
        )
    }

    private func moveLanguage(from: Int, to: Int) {
        guard from >= 0, from < selectedLanguages.count,
              to >= 0, to < selectedLanguages.count,
              from != to
        else { return }
        let moved = selectedLanguages.remove(at: from)
        selectedLanguages.insert(moved, at: to)
        MacOSOCRPreferences.savePreferredLanguages(
            selectedLanguages,
            supportedLanguages: supportedLanguages
        )
    }
}

// MARK: - CLI Tool Sub-Page (`CliToolContentView.kt` + `CliToolSettingView.kt`)

public struct CliToolView: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var notificationStore: NotificationStore

    @Environment(\.crossPasteTheme) private var theme
    @State private var status: CliToolStatus = CliToolStatus(
        state: .probing,
        commandName: "crosspaste",
        binaryPath: nil,
        linkPath: "/usr/local/bin/crosspaste",
        shells: []
    )
    @State private var isInstalling = false
    @State private var isProbingShells = true

    public init(localeStore: LocaleStore, notificationStore: NotificationStore) {
        self.localeStore = localeStore
        self.notificationStore = notificationStore
    }

    public var body: some View {
        MainWindowScrollView {
            VStack(alignment: .leading, spacing: CrossPasteUISize.tiny) {
                SettingSectionCard {
                    HStack(spacing: CrossPasteUISize.medium) {
                        SettingIconBadge(icon: .terminal, iconColor: theme.iconColors.green)
                        VStack(alignment: .leading, spacing: 3) {
                            Text(localeStore.t(titleKey(for: status.state)))
                                .font(theme.font(size: 14, weight: .regular))
                                .foregroundStyle(theme.onSurface)
                            Text(localeStore.t(subtitleKey(for: status.state)))
                                .font(theme.font(size: 12, weight: .regular))
                                .foregroundStyle(theme.onSurfaceVariant)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                        Spacer(minLength: CrossPasteUISize.tiny)
                        trailingStatusControl
                    }
                    .padding(.horizontal, CrossPasteUISize.medium)
                    .padding(.vertical, 12)
                    .frame(minHeight: CrossPasteUISize.settingRowMinHeight)
                }

                SettingSectionHeader(
                    title: localeStore.t("executable_path"),
                    topPadding: CrossPasteUISize.medium
                )

                SettingSectionCard {
                    VStack(alignment: .leading, spacing: 0) {
                        if let path = status.binaryPath {
                            Text(path)
                                .font(.system(size: 12, design: .monospaced))
                                .foregroundStyle(theme.onSurfaceVariant)
                                .textSelection(.enabled)
                                .fixedSize(horizontal: false, vertical: true)
                        } else if status.state == .probing {
                            Text("…")
                                .font(.system(size: 12, design: .monospaced))
                                .foregroundStyle(theme.onSurfaceVariant)
                        } else {
                            Text(localeStore.t("cli_binary_missing"))
                                .font(theme.font(size: 12, weight: .regular))
                                .foregroundStyle(theme.error)
                        }
                    }
                    .padding(CrossPasteUISize.medium)
                    .frame(maxWidth: .infinity, alignment: .leading)
                }

                SettingSectionHeader(
                    title: localeStore.t("shell_availability"),
                    topPadding: CrossPasteUISize.medium
                )

                SettingSectionCard {
                    if isProbingShells && status.shells.isEmpty {
                        shellRow(shell: "…", resolvedPath: nil, available: false, statusText: "")
                    } else {
                        ForEach(Array(status.shells.enumerated()), id: \.element.shell) { index, shell in
                            if index > 0 {
                                SettingRowDivider()
                            }
                            shellRow(
                                shell: shell.shell,
                                resolvedPath: shell.resolvedPath,
                                available: shell.available,
                                statusText: localeStore.t(shell.available ? "available" : "unavailable")
                            )
                        }
                    }
                }
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.medium)
        }
        .onAppear {
            refreshStatus()
        }
    }

    @ViewBuilder
    private var trailingStatusControl: some View {
        switch status.state {
        case .installed:
            Text(localeStore.t("cli_tool_installed"))
                .font(theme.font(size: 12, weight: .regular))
                .foregroundStyle(theme.onSurfaceVariant)
        case .notInstalled, .needsRepair:
            let actionKey = status.state == .needsRepair ? "repair" : "install"
            Button {
                performInstall()
            } label: {
                Text(localeStore.t(isInstalling ? "installing" : actionKey))
                    .font(theme.font(size: 13, weight: .semibold))
                    .foregroundStyle(isInstalling ? theme.onSurfaceVariant : theme.primary)
            }
            .buttonStyle(.plain)
            .disabled(isInstalling)
        case .binaryMissing:
            Text(localeStore.t("cli_binary_missing"))
                .font(theme.font(size: 12, weight: .regular))
                .foregroundStyle(theme.error)
        case .translocated, .conflict, .externallyManaged, .probing:
            EmptyView()
        }
    }

    private func shellRow(
        shell: String,
        resolvedPath: String?,
        available: Bool,
        statusText: String
    ) -> some View {
        HStack(spacing: CrossPasteUISize.medium) {
            VStack(alignment: .leading, spacing: 2) {
                Text(shell)
                    .font(.system(size: 13, design: .monospaced))
                    .foregroundStyle(theme.onSurface)
                if let resolvedPath, !resolvedPath.isEmpty {
                    Text(resolvedPath)
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
            }
            Spacer(minLength: CrossPasteUISize.tiny)
            if !statusText.isEmpty {
                Text(statusText)
                    .font(theme.font(size: 12, weight: .regular))
                    .foregroundStyle(available ? theme.primary : theme.error)
            }
        }
        .padding(.horizontal, CrossPasteUISize.medium)
        .padding(.vertical, 10)
        .frame(minHeight: 44)
    }

    private func titleKey(for state: CliSymlinkState) -> String {
        switch state {
        case .probing, .binaryMissing, .externallyManaged:
            return "command_line"
        case .installed, .notInstalled, .needsRepair, .translocated, .conflict:
            return "install_cli_tool"
        }
    }

    private func subtitleKey(for state: CliSymlinkState) -> String {
        switch state {
        case .translocated:
            return "cli_tool_translocated_desc"
        case .conflict:
            return "cli_tool_conflict_desc"
        case .externallyManaged:
            return "cli_tool_external_desc"
        case .binaryMissing:
            #if DEBUG
            return "cli_binary_missing_dev_desc"
            #else
            return "cli_binary_missing_desc"
            #endif
        case .notInstalled, .needsRepair, .installed, .probing:
            return "install_cli_tool_desc"
        }
    }

    private func refreshStatus() {
        isProbingShells = true
        DispatchQueue.global(qos: .userInitiated).async {
            let next = inspectCliTool(probeShells: true)
            Task { @MainActor in
                status = next
                isProbingShells = false
            }
        }
    }

    private func performInstall() {
        guard !isInstalling else { return }
        isInstalling = true
        DispatchQueue.global(qos: .userInitiated).async {
            let result = installCliTool()
            let refreshed = inspectCliTool(probeShells: true)
            Task { @MainActor in
                isInstalling = false
                status = refreshed
                switch result {
                case .success:
                    notificationStore.pushLocal(
                        title: localeStore.t("cli_tool_installed"),
                        message: refreshed.linkPath,
                        messageType: .success,
                        durationMs: 3_000
                    )
                case .cancelled:
                    break
                case .failure:
                    notificationStore.pushLocal(
                        title: localeStore.t("install_cli_tool_failed"),
                        messageType: .error,
                        durationMs: 4_000
                    )
                }
            }
        }
    }
}

// MARK: - MCP & Plugins Extension Sub-Pages

public struct McpExtensionView: View {
    public static let defaultPort: UInt16 = 13130
    public static let validPortRange: ClosedRange<Int> = 1024 ... 65535
    public static let httpPath: String = "/mcp"

    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var settingsStore: SettingsStore
    @ObservedObject public var notificationStore: NotificationStore

    @Environment(\.crossPasteTheme) private var theme
    @State private var portText: String = ""
    @State private var lastValidPortText: String = ""
    @State private var isUpdatingServer: Bool = false
    @FocusState private var isPortFieldFocused: Bool

    public init(
        localeStore: LocaleStore,
        settingsStore: SettingsStore,
        notificationStore: NotificationStore
    ) {
        self.localeStore = localeStore
        self.settingsStore = settingsStore
        self.notificationStore = notificationStore
    }

    public static func resolvedPort(from rawPort: UInt16) -> UInt16 {
        CrossPasteFFI.mcpResolvePort(rawPort: rawPort)
    }

    public static func shouldSyncDraftOnPortChange(
        draftText: String,
        previousPort: UInt16,
        isFocused: Bool
    ) -> Bool {
        !isFocused || draftText == "\(resolvedPort(from: previousPort))"
    }

    public static func mcpEndpointURL(port: UInt16) -> String {
        CrossPasteFFI.mcpEndpointUrl(port: port)
    }

    public static func claudeCommand(port: UInt16) -> String {
        CrossPasteFFI.mcpClaudeCommand(port: port)
    }

    private var displayPort: UInt16 {
        Self.resolvedPort(from: settingsStore.snapshot.mcpServerPort)
    }

    private var mcpCommand: String {
        Self.claudeCommand(port: displayPort)
    }

    public var body: some View {
        MainWindowScrollView {
            VStack(alignment: .leading, spacing: CrossPasteUISize.tiny) {
                SettingSectionCard {
                    SettingSwitchRow(
                        title: localeStore.t("mcp_server"),
                        icon: .code,
                        iconColor: theme.iconColors.indigo,
                        isOn: settingsStore.snapshot.enableMcpServer
                    ) { enabled in
                        updateMcpEnabled(enabled)
                    }
                    .disabled(isUpdatingServer)

                    SettingRowDivider()

                    HStack(spacing: CrossPasteUISize.medium) {
                        SettingIconBadge(icon: .code, iconColor: theme.iconColors.indigo)
                        Text(localeStore.t("mcp_server_port"))
                            .font(theme.font(size: 14, weight: .regular))
                            .foregroundStyle(theme.onSurface)
                            .lineLimit(1)
                        Spacer(minLength: CrossPasteUISize.tiny)
                        portStepperControl
                    }
                    .padding(.horizontal, CrossPasteUISize.medium)
                    .padding(.vertical, 10)
                    .frame(minHeight: CrossPasteUISize.settingRowMinHeight)
                }

                SettingSectionHeader(
                    title: localeStore.t("mcp_claude_config_hint"),
                    topPadding: CrossPasteUISize.medium
                )

                SettingSectionCard {
                    VStack(alignment: .leading, spacing: CrossPasteUISize.small2X) {
                        Text(mcpCommand)
                            .font(.system(size: 12, design: .monospaced))
                            .foregroundStyle(theme.onSurfaceVariant)
                            .textSelection(.enabled)
                            .fixedSize(horizontal: false, vertical: true)

                        Button {
                            NSPasteboard.general.clearContents()
                            NSPasteboard.general.setString(mcpCommand, forType: .string)
                            notificationStore.pushLocal(
                                title: localeStore.t("mcp_config_copied"),
                                messageType: .success,
                                durationMs: 2_500
                            )
                        } label: {
                            Text(localeStore.t("mcp_copy_config"))
                                .font(theme.font(size: 13, weight: .semibold))
                                .foregroundStyle(theme.onPrimary)
                                .padding(.horizontal, 16)
                                .padding(.vertical, 8)
                                .background(Capsule().fill(theme.primary))
                        }
                        .buttonStyle(.plain)
                    }
                    .padding(CrossPasteUISize.medium)
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.medium)
        }
        .onAppear {
            let text = "\(displayPort)"
            portText = text
            lastValidPortText = text
        }
        .onChange(of: settingsStore.snapshot.mcpServerPort) { oldPort, newPort in
            if Self.shouldSyncDraftOnPortChange(
                draftText: portText,
                previousPort: oldPort,
                isFocused: isPortFieldFocused
            ) {
                let text = "\(Self.resolvedPort(from: newPort))"
                portText = text
                lastValidPortText = text
            }
        }
        .onChange(of: isPortFieldFocused) { _, focused in
            if !focused && !isUpdatingServer {
                commitPortText()
            }
        }
    }

    private var effectivePortStepBase: Int64 {
        CounterControlLogic.effectiveStepBase(
            draftText: portText,
            currentValue: Int64(displayPort),
            minimum: Int64(Self.validPortRange.lowerBound),
            maximum: Int64(Self.validPortRange.upperBound),
            commitOnSubmitOnly: true
        )
    }

    private var portStepperControl: some View {
        let minPort = Int64(Self.validPortRange.lowerBound)
        let maxPort = Int64(Self.validPortRange.upperBound)
        let base = effectivePortStepBase
        let canIncrement = !isUpdatingServer
            && CounterControlLogic.canStep(current: base, delta: 1, minimum: minPort, maximum: maxPort)
        let canDecrement = !isUpdatingServer
            && CounterControlLogic.canStep(current: base, delta: -1, minimum: minPort, maximum: maxPort)
        let shape = RoundedRectangle(cornerRadius: CrossPasteUISize.tiny, style: .continuous)

        return HStack(spacing: 0) {
            TextField("", text: $portText)
                .textFieldStyle(.plain)
                .font(theme.font(size: 13, weight: .medium).monospacedDigit())
                .foregroundStyle(isUpdatingServer ? theme.onSurface.opacity(0.38) : theme.onSurface)
                .multilineTextAlignment(.center)
                .frame(width: 68)
                .padding(.horizontal, CrossPasteUISize.tiny)
                .focused($isPortFieldFocused)
                .disabled(isUpdatingServer)
                .onChange(of: portText) { _, newValue in
                    let outcome = CounterControlLogic.handleDraftChange(
                        newText: newValue,
                        lastValidText: lastValidPortText,
                        currentValue: Int64(displayPort),
                        minimum: minPort,
                        maximum: maxPort,
                        commitOnSubmitOnly: true
                    )
                    if outcome.displayText != newValue {
                        portText = outcome.displayText
                    }
                    lastValidPortText = outcome.lastValidText
                }
                .onSubmit {
                    commitPortText()
                }

            Rectangle()
                .fill(theme.outlineVariant)
                .frame(width: CrossPasteUISize.tiny5X, height: CrossPasteUISize.xxxLarge)

            VStack(spacing: 0) {
                mcpPortChevronButton(systemImage: "chevron.up", isEnabled: canIncrement) {
                    stepPort(by: 1)
                }
                Rectangle()
                    .fill(theme.outlineVariant)
                    .frame(width: 24, height: CrossPasteUISize.tiny5X)
                mcpPortChevronButton(systemImage: "chevron.down", isEnabled: canDecrement) {
                    stepPort(by: -1)
                }
            }
        }
        .frame(height: CrossPasteUISize.xxxLarge)
        .background(theme.surface)
        .clipShape(shape)
        .overlay(
            shape.stroke(
                isPortFieldFocused ? theme.primary : theme.outlineVariant,
                lineWidth: CrossPasteUISize.tiny5X
            )
        )
    }

    private func mcpPortChevronButton(
        systemImage: String,
        isEnabled: Bool,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            Image(systemName: systemImage)
                .font(.system(size: 9, weight: .semibold))
                .foregroundStyle(
                    isEnabled ? theme.onSurfaceVariant : theme.onSurfaceVariant.opacity(0.38)
                )
                .frame(width: 24, height: 17.5)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!isEnabled)
    }

    private func updateMcpEnabled(_ enabled: Bool) {
        guard !isUpdatingServer else { return }
        isUpdatingServer = true
        settingsStore.updateAsync(SettingsPatch(enableMcpServer: enabled)) { ok in
            isUpdatingServer = false
            if !ok {
                notificationStore.pushLocal(
                    title: localeStore.t("mcp_server_update_failed"),
                    message: settingsStore.lastErrorMessage,
                    messageType: .error,
                    durationMs: 3_500
                )
            }
        }
    }

    private func stepPort(by delta: Int64) {
        guard let next = CounterControlLogic.steppedValue(
            current: effectivePortStepBase,
            delta: delta,
            minimum: Int64(Self.validPortRange.lowerBound),
            maximum: Int64(Self.validPortRange.upperBound)
        ) else {
            return
        }
        let text = "\(next)"
        portText = text
        lastValidPortText = text
        commitPort(UInt16(next))
    }

    private func commitPortText() {
        guard let parsed = CounterControlLogic.parseLiveInput(
            portText,
            minimum: Int64(Self.validPortRange.lowerBound),
            maximum: Int64(Self.validPortRange.upperBound)
        ) else {
            let text = "\(displayPort)"
            portText = text
            lastValidPortText = text
            return
        }
        let text = "\(parsed)"
        portText = text
        lastValidPortText = text
        commitPort(UInt16(parsed))
    }

    private func commitPort(_ port: UInt16) {
        guard port != displayPort, !isUpdatingServer else {
            let text = "\(displayPort)"
            portText = text
            lastValidPortText = text
            return
        }
        isUpdatingServer = true
        settingsStore.updateAsync(SettingsPatch(mcpServerPort: port)) { ok in
            isUpdatingServer = false
            let text = "\(displayPort)"
            portText = text
            lastValidPortText = text
            if !ok {
                notificationStore.pushLocal(
                    title: localeStore.t("mcp_server_update_failed"),
                    message: settingsStore.lastErrorMessage,
                    messageType: .error,
                    durationMs: 3_500
                )
            }
        }
    }
}

public struct PluginsExtensionView: View {
    private static let disabledContentAlpha: Double = 0.38

    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var settingsStore: SettingsStore
    @ObservedObject public var pluginsStore: PluginsStore

    @Environment(\.crossPasteTheme) private var theme

    public init(
        localeStore: LocaleStore,
        settingsStore: SettingsStore,
        pluginsStore: PluginsStore? = nil
    ) {
        self.localeStore = localeStore
        self.settingsStore = settingsStore
        self.pluginsStore = pluginsStore ?? PluginsStore()
    }

    private var resolvedPluginsDir: String {
        if !pluginsStore.pluginsDirectory.isEmpty {
            return pluginsStore.pluginsDirectory
        }
        return settingsStore.pluginsDirectory() ?? ""
    }

    public var body: some View {
        ZStack {
            MainWindowScrollView {
                VStack(alignment: .leading, spacing: CrossPasteUISize.tiny) {
                    SettingSectionCard {
                        Button {
                            let dir = resolvedPluginsDir
                            if !dir.isEmpty {
                                NSWorkspace.shared.open(URL(fileURLWithPath: dir))
                            }
                        } label: {
                            HStack(spacing: CrossPasteUISize.medium) {
                                SettingIconBadge(icon: .folder, iconColor: theme.iconColors.amber)
                                VStack(alignment: .leading, spacing: 3) {
                                    Text(localeStore.t("plugin_directory"))
                                        .font(theme.font(size: 14, weight: .regular))
                                        .foregroundStyle(theme.onSurface)
                                    Text(resolvedPluginsDir.isEmpty ? "—" : resolvedPluginsDir)
                                        .font(theme.font(size: 12, weight: .regular))
                                        .foregroundStyle(theme.onSurfaceVariant)
                                        .lineLimit(1)
                                        .truncationMode(.middle)
                                }
                                Spacer(minLength: CrossPasteUISize.tiny)
                                CrossPasteIconView(.chevronRight, size: 20)
                                    .foregroundStyle(theme.onSurfaceVariant)
                            }
                            .padding(.horizontal, CrossPasteUISize.medium)
                            .padding(.vertical, 12)
                            .frame(minHeight: CrossPasteUISize.settingRowMinHeight)
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)

                        SettingRowDivider()

                        Button {
                            pluginsStore.reload(refreshCatalogForce: true)
                        } label: {
                            HStack(spacing: CrossPasteUISize.medium) {
                                SettingIconBadge(icon: .refresh, iconColor: theme.iconColors.blue)
                                VStack(alignment: .leading, spacing: 3) {
                                    Text(localeStore.t("plugin_reload"))
                                        .font(theme.font(size: 14, weight: .regular))
                                        .foregroundStyle(theme.onSurface)
                                    Text(localeStore.t("plugin_reload_desc"))
                                        .font(theme.font(size: 12, weight: .regular))
                                        .foregroundStyle(theme.onSurfaceVariant)
                                        .lineLimit(2)
                                }
                                Spacer(minLength: CrossPasteUISize.tiny)
                                if pluginsStore.isReloading {
                                    ProgressView()
                                        .controlSize(.small)
                                }
                            }
                            .padding(.horizontal, CrossPasteUISize.medium)
                            .padding(.vertical, 12)
                            .frame(minHeight: CrossPasteUISize.settingRowMinHeight)
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                    }

                    SettingSectionHeader(
                        title: localeStore.t("installed_plugins"),
                        topPadding: CrossPasteUISize.medium
                    )

                    SettingSectionCard {
                        if pluginsStore.plugins.isEmpty {
                            Text(localeStore.t("no_plugins_found"))
                                .font(theme.font(size: 13, weight: .regular))
                                .foregroundStyle(theme.onSurfaceVariant)
                                .fixedSize(horizontal: false, vertical: true)
                                .padding(CrossPasteUISize.medium)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        } else {
                            ForEach(Array(pluginsStore.plugins.enumerated()), id: \.element.directoryPath) { index, plugin in
                                if index > 0 {
                                    SettingRowDivider()
                                }
                                pluginRow(plugin)
                            }
                        }
                    }

                    CrossMouseOfficialPluginSection(
                        localeStore: localeStore,
                        pluginsStore: pluginsStore
                    )
                }
                .padding(.horizontal, CrossPasteUISize.medium)
                .padding(.bottom, CrossPasteUISize.medium)
            }

            if let plugin = pluginsStore.pendingEnablePlugin {
                enablePluginDialog(for: plugin)
            } else if let official = pluginsStore.pendingUninstallPlugin {
                uninstallPluginDialog(for: official)
            }
        }
        .onAppear {
            // Opening the page clears the Extensions/Plugins red-dot badge permanently, picks up
            // plugins copied in since the last scan, and checks official plugin release metadata.
            pluginsStore.markCrossMousePluginsPageViewed()
            pluginsStore.reload(refreshCatalogForce: false)
        }
        .onDisappear {
            pluginsStore.pendingEnablePlugin = nil
            pluginsStore.pendingUninstallPlugin = nil
        }
    }

    @ViewBuilder
    private func pluginRow(_ plugin: PluginItemViewModel) -> some View {
        let titleColor = plugin.toggleable
            ? theme.onSurface
            : theme.onSurface.opacity(Self.disabledContentAlpha)
        let subtitleColor: Color = if plugin.hasErrorStatus {
            theme.error
        } else if plugin.toggleable {
            theme.onSurfaceVariant
        } else {
            theme.onSurface.opacity(Self.disabledContentAlpha)
        }

        HStack(spacing: CrossPasteUISize.medium) {
            HStack(spacing: CrossPasteUISize.medium) {
                SettingIconBadge(icon: .`extension`, iconColor: theme.iconColors.purple)

                VStack(alignment: .leading, spacing: 3) {
                    Text(plugin.displayName)
                        .font(theme.font(size: 14, weight: .regular))
                        .foregroundStyle(titleColor)
                        .lineLimit(1)
                        .truncationMode(.tail)

                    Text(plugin.statusText)
                        .font(theme.font(size: 12, weight: .regular))
                        .foregroundStyle(subtitleColor)
                        .lineLimit(2)
                        .truncationMode(.tail)
                }

                Spacer(minLength: CrossPasteUISize.tiny)
            }
            .contentShape(Rectangle())
            .onTapGesture {
                guard plugin.toggleable else { return }
                handleToggle(plugin: plugin, enabled: !plugin.enabled)
            }

            let official: OfficialPluginViewModel? = {
                guard let candidate = pluginsStore.officialPlugin(for: plugin.id),
                      candidate.installedDirectory == plugin.directoryPath
                else {
                    return nil
                }
                return candidate
            }()
            if let official, official.hasUpdate, official.action == .update {
                Button {
                    pluginsStore.installOrUpdateOfficialPlugin(pluginId: official.pluginId)
                } label: {
                    Text(localeStore.t("plugin_official_update"))
                        .font(theme.font(size: 11.5, weight: .semibold))
                        .foregroundStyle(theme.onPrimary)
                        .padding(.horizontal, 10)
                        .padding(.vertical, 4)
                        .background(Capsule().fill(theme.primary))
                }
                .buttonStyle(.plain)
                .help(official.primaryActionLabel)
            }

            if plugin.hasSettingsUi {
                let settingsLabel = localeStore.t("plugin_open_settings")
                Button {
                    pluginsStore.openSettings(directoryPath: plugin.directoryPath)
                } label: {
                    CrossPasteIconView(.settings, size: 16)
                        .foregroundStyle(theme.onSurfaceVariant)
                        .frame(width: 28, height: 28)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help(settingsLabel)
                .accessibilityLabel(settingsLabel)
            }

            if plugin.canRestart {
                let restartLabel = localeStore.t("plugin_restart")
                Button {
                    pluginsStore.restartServicePlugin(directoryPath: plugin.directoryPath)
                } label: {
                    CrossPasteIconView(.refresh, size: 16)
                        .foregroundStyle(theme.onSurfaceVariant)
                        .frame(width: 28, height: 28)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help(restartLabel)
                .accessibilityLabel(restartLabel)
            }

            if let official, official.canUninstall {
                let uninstallLabel = localeStore.t("plugin_official_uninstall")
                Button {
                    pluginsStore.pendingUninstallPlugin = official
                } label: {
                    CrossPasteIconView(.delete, size: 16)
                        .foregroundStyle(theme.onSurfaceVariant)
                        .frame(width: 28, height: 28)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help(uninstallLabel)
                .accessibilityLabel(uninstallLabel)
            }

            Toggle(
                "",
                isOn: Binding(
                    get: { plugin.enabled },
                    set: { newValue in
                        handleToggle(plugin: plugin, enabled: newValue)
                    }
                )
            )
            .labelsHidden()
            .toggleStyle(.switch)
            .controlSize(.small)
            .disabled(!plugin.toggleable)
        }
        .padding(.horizontal, CrossPasteUISize.medium)
        .padding(.vertical, 10)
        .frame(minHeight: 60)
    }

    private func handleToggle(plugin: PluginItemViewModel, enabled: Bool) {
        guard plugin.toggleable else { return }
        if enabled {
            pluginsStore.pendingEnablePlugin = plugin
        } else {
            pluginsStore.setEnabled(directoryPath: plugin.directoryPath, enabled: false)
        }
    }

    @ViewBuilder
    private func enablePluginDialog(for plugin: PluginItemViewModel) -> some View {
        let hostsText: String = if plugin.hosts.isEmpty {
            localeStore.t("plugin_no_declared_hosts")
        } else {
            localeStore.t(
                "plugin_declared_hosts",
                ["hosts": plugin.hosts.joined(separator: ", ")]
            )
        }
        let metadataLine = CrossPasteFFI.formatPluginMetadataLine(plugin: plugin)

        ZStack {
            Color.black.opacity(theme.isDark ? 0.45 : 0.25)
                .ignoresSafeArea()
                .onTapGesture {
                    pluginsStore.pendingEnablePlugin = nil
                }

            VStack(alignment: .leading, spacing: CrossPasteUISize.medium) {
                Text(
                    localeStore.t(
                        "enable_plugin_title",
                        ["name": plugin.displayName]
                    )
                )
                .font(theme.font(size: 17, weight: .semibold))
                .foregroundStyle(theme.onSurface)

                ScrollView {
                    VStack(alignment: .leading, spacing: CrossPasteUISize.medium) {
                        Text(
                            localeStore.t(
                                plugin.isService
                                    ? "enable_service_plugin_warning"
                                    : "enable_plugin_warning"
                            )
                        )
                        .font(theme.font(size: 13, weight: .regular))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .fixedSize(horizontal: false, vertical: true)

                        Text(metadataLine)
                            .font(theme.font(size: 12, weight: .regular))
                            .foregroundStyle(theme.onSurface)
                            .fixedSize(horizontal: false, vertical: true)

                        if plugin.isService {
                            if plugin.capabilityLabels.isEmpty {
                                Text(localeStore.t("plugin_no_declared_capabilities"))
                                    .font(theme.font(size: 12, weight: .regular))
                                    .foregroundStyle(theme.onSurface)
                                    .fixedSize(horizontal: false, vertical: true)
                            } else {
                                VStack(alignment: .leading, spacing: 4) {
                                    Text(localeStore.t("plugin_declared_capabilities"))
                                        .font(theme.font(size: 12, weight: .semibold))
                                        .foregroundStyle(theme.onSurface)
                                    ForEach(Array(plugin.capabilityLabels.enumerated()), id: \.offset) { _, label in
                                        Text("• \(label)")
                                            .font(theme.font(size: 12, weight: .regular))
                                            .foregroundStyle(theme.onSurface)
                                            .fixedSize(horizontal: false, vertical: true)
                                    }
                                }
                            }
                        }

                        Text(hostsText)
                            .font(theme.font(size: 12, weight: .regular))
                            .foregroundStyle(theme.onSurface)
                            .fixedSize(horizontal: false, vertical: true)

                        if let notice = plugin.licenseNotice, !notice.isEmpty {
                            Text(notice)
                                .font(theme.font(size: 11.5, weight: .regular))
                                .foregroundStyle(theme.onSurfaceVariant)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .frame(maxHeight: 220)

                HStack(spacing: CrossPasteUISize.tiny) {
                    Spacer()
                    CrossPasteDialogButton(
                        title: localeStore.t("cancel"),
                        type: .text
                    ) {
                        pluginsStore.pendingEnablePlugin = nil
                    }
                    CrossPasteDialogButton(
                        title: localeStore.t("enable"),
                        type: .filled
                    ) {
                        let dir = plugin.directoryPath
                        let approval: PluginEnableApproval? = {
                            guard let id = plugin.id, let version = plugin.version else {
                                return nil
                            }
                            return PluginEnableApproval(
                                id: id,
                                version: version,
                                runtime: plugin.runtime,
                                pasteTypes: plugin.pasteTypes,
                                hosts: plugin.hosts,
                                capabilities: plugin.capabilities
                            )
                        }()
                        pluginsStore.pendingEnablePlugin = nil
                        pluginsStore.setEnabled(
                            directoryPath: dir,
                            enabled: true,
                            approval: approval
                        )
                    }
                }
            }
            .padding(CrossPasteUISize.xLarge)
            .frame(width: 360)
            .background(theme.sectionCardBackground)
            .clipShape(RoundedRectangle(cornerRadius: 16, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 16, style: .continuous)
                    .stroke(theme.outlineVariant, lineWidth: 1)
            )
            .shadow(color: Color.black.opacity(theme.isDark ? 0.5 : 0.18), radius: 20, x: 0, y: 8)
        }
    }

    @ViewBuilder
    private func uninstallPluginDialog(for official: OfficialPluginViewModel) -> some View {
        ZStack {
            Color.black.opacity(theme.isDark ? 0.45 : 0.25)
                .ignoresSafeArea()
                .onTapGesture {
                    pluginsStore.pendingUninstallPlugin = nil
                }

            VStack(alignment: .leading, spacing: CrossPasteUISize.medium) {
                Text(
                    localeStore.t(
                        "plugin_official_uninstall_confirm_title",
                        ["name": official.displayName]
                    )
                )
                .font(theme.font(size: 17, weight: .semibold))
                .foregroundStyle(theme.onSurface)

                Text(localeStore.t("plugin_official_uninstall_confirm_desc"))
                    .font(theme.font(size: 13, weight: .regular))
                    .foregroundStyle(theme.onSurfaceVariant)
                    .fixedSize(horizontal: false, vertical: true)

                HStack(spacing: CrossPasteUISize.tiny) {
                    Spacer()
                    CrossPasteDialogButton(
                        title: localeStore.t("cancel"),
                        type: .text
                    ) {
                        pluginsStore.pendingUninstallPlugin = nil
                    }
                    CrossPasteDialogButton(
                        title: localeStore.t("plugin_official_uninstall"),
                        type: .filled
                    ) {
                        pluginsStore.uninstallOfficialPlugin(
                            pluginId: official.pluginId,
                            expectedDirectory: official.installedDirectory
                        )
                    }
                }
            }
            .padding(CrossPasteUISize.xLarge)
            .frame(width: 360)
            .background(theme.sectionCardBackground)
            .clipShape(RoundedRectangle(cornerRadius: 16, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 16, style: .continuous)
                    .stroke(theme.outlineVariant, lineWidth: 1)
            )
            .shadow(color: Color.black.opacity(theme.isDark ? 0.5 : 0.18), radius: 20, x: 0, y: 8)
        }
    }
}
