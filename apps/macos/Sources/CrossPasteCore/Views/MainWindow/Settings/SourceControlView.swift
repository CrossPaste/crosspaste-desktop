import AppKit
import CrossPasteFFI
import SwiftUI
import UniformTypeIdentifiers

// MARK: - Source Control (`SourceControlContentView.kt` + `SourceExclusionPatternsSection.kt` + `SourceExclusionPickerDialog.kt`)

/// Resolves macOS `.app` bundle localized names and running regular application names for the
/// clipboard source exclusion picker, mirroring Kotlin `MacAppWindowManager.kt`.
public enum MacAppSourceResolver {
    public static func runningAppNames() -> [String] {
        var names: Set<String> = []
        for app in NSWorkspace.shared.runningApplications {
            guard app.activationPolicy == .regular,
                  let name = app.localizedName?.trimmingCharacters(in: .whitespacesAndNewlines),
                  !name.isEmpty
            else { continue }
            names.insert(name)
        }
        return names.sorted()
    }

    public static func resolveAppSource(
        at url: URL,
        preferredLanguages: [String]? = nil
    ) -> String? {
        guard url.pathExtension.caseInsensitiveCompare("app") == .orderedSame else {
            return nil
        }

        let standardizedURL = url.standardizedFileURL
        let bundle = Bundle(url: standardizedURL)
        let bundleId = bundle?.bundleIdentifier

        // 1. Prefer the live `NSRunningApplication.localizedName` so the saved exclusion matches
        //    `NSWorkspace.shared.frontmostApplication?.localizedName` byte-for-byte.
        if preferredLanguages == nil {
            for app in NSWorkspace.shared.runningApplications {
                let matchesURL = app.bundleURL?.standardizedFileURL == standardizedURL
                let matchesId = bundleId != nil && app.bundleIdentifier == bundleId
                if (matchesURL || matchesId),
                   let name = nonEmptyTrimmed(app.localizedName)
                {
                    return name
                }
            }
        }

        let languages = preferredLanguages
            ?? UserDefaults.standard.stringArray(forKey: "AppleLanguages")
            ?? Locale.preferredLanguages

        // 2. For closed apps, resolve the OS-preferred localization directly from the bundle's
        //    `InfoPlist.loctable` (modern macOS system / Xcode 15+ apps) or `<lang>.lproj/InfoPlist.strings`.
        if let bundle {
            if let name = localizedNameFromLoctable(in: bundle, preferredLanguages: languages) {
                return name
            }
            if let name = localizedNameFromLproj(in: bundle, preferredLanguages: languages) {
                return name
            }
            if let name = nonEmptyTrimmed(bundle.localizedInfoDictionary?["CFBundleDisplayName"] as? String)
                ?? nonEmptyTrimmed(bundle.infoDictionary?["CFBundleDisplayName"] as? String)
                ?? nonEmptyTrimmed(bundle.localizedInfoDictionary?["CFBundleName"] as? String)
                ?? nonEmptyTrimmed(bundle.infoDictionary?["CFBundleName"] as? String)
            {
                return name
            }
        }

        return nonEmptyTrimmed(url.deletingPathExtension().lastPathComponent)
    }

    private static func nonEmptyTrimmed(_ value: String?) -> String? {
        guard let trimmed = value?.trimmingCharacters(in: .whitespacesAndNewlines),
              !trimmed.isEmpty
        else { return nil }
        return trimmed
    }

    private static func localizedNameFromLoctable(
        in bundle: Bundle,
        preferredLanguages: [String]
    ) -> String? {
        guard let locURL = bundle.url(forResource: "InfoPlist", withExtension: "loctable"),
              let table = NSDictionary(contentsOf: locURL) as? [String: Any]
        else { return nil }
        let available = Array(table.keys)
        let ordered = Bundle.preferredLocalizations(from: available, forPreferences: preferredLanguages)
        for lang in ordered {
            if let entries = table[lang] as? [String: Any],
               let name = nonEmptyTrimmed(entries["CFBundleDisplayName"] as? String)
                ?? nonEmptyTrimmed(entries["CFBundleName"] as? String)
            {
                return name
            }
        }
        return nil
    }

    private static func localizedNameFromLproj(
        in bundle: Bundle,
        preferredLanguages: [String]
    ) -> String? {
        let ordered = Bundle.preferredLocalizations(
            from: bundle.localizations,
            forPreferences: preferredLanguages
        )
        for lang in ordered {
            guard let plistURL = bundle.url(
                forResource: "InfoPlist",
                withExtension: "strings",
                subdirectory: nil,
                localization: lang
            ),
                let dict = NSDictionary(contentsOf: plistURL) as? [String: Any]
            else { continue }
            if let name = nonEmptyTrimmed(dict["CFBundleDisplayName"] as? String)
                ?? nonEmptyTrimmed(dict["CFBundleName"] as? String)
            {
                return name
            }
        }
        return nil
    }

    public static func mergedCandidates(
        historySources: [String],
        runningApps: [String],
        exclusions: [String]
    ) -> [String] {
        let excludedSet = Set(exclusions)
        let combined = Set(historySources).union(runningApps)
        return combined
            .filter { !$0.isEmpty && !excludedSet.contains($0) }
            .sorted()
    }

    public static func resolveAppIcon(for source: String, cachedPath: String?) -> NSImage? {
        if let cachedPath, let image = NSImage(contentsOfFile: cachedPath) {
            return image
        }
        if let running = NSWorkspace.shared.runningApplications.first(where: { $0.localizedName == source }),
           let icon = running.icon
        {
            return icon
        }
        let candidatePaths = [
            "/Applications/\(source).app",
            "/System/Applications/\(source).app",
            "/System/Applications/Utilities/\(source).app",
        ]
        for path in candidatePaths where FileManager.default.fileExists(atPath: path) {
            return NSWorkspace.shared.icon(forFile: path)
        }
        return nil
    }
}

struct SourceControlView: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var settingsStore: SettingsStore

    @Environment(\.crossPasteTheme) private var theme
    @State private var patternInput: String = ""
    @State private var showPicker = false

    private var canSubmitPattern: Bool {
        !patternInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    var body: some View {
        let s = settingsStore.snapshot
        MainWindowScrollView {
            VStack(spacing: CrossPasteUISize.tiny) {
                // Card 1: Add app to exclusion list
                SettingSectionCard {
                    HStack(spacing: CrossPasteUISize.medium) {
                        SettingIconBadge(icon: .add, iconColor: theme.iconColors.green)
                        VStack(alignment: .leading, spacing: 3) {
                            Text(localeStore.t("source_exclusion_add_app"))
                                .font(theme.font(size: 14, weight: .regular))
                                .foregroundStyle(theme.onSurface)
                                .lineLimit(1)
                            Text(localeStore.t("source_exclusion_add_app_desc"))
                                .font(theme.font(size: 12, weight: .regular))
                                .foregroundStyle(theme.onSurfaceVariant)
                                .lineLimit(1)
                                .truncationMode(.tail)
                        }
                        Spacer(minLength: CrossPasteUISize.tiny)
                        Button {
                            showPicker = true
                        } label: {
                            Text(localeStore.t("add"))
                                .font(theme.font(size: 12, weight: .medium))
                                .foregroundStyle(theme.onSecondaryContainer)
                                .padding(.horizontal, 12)
                                .frame(height: 28)
                                .background(
                                    Capsule()
                                        .fill(theme.secondaryContainer)
                                )
                        }
                        .buttonStyle(.plain)
                    }
                    .padding(.horizontal, CrossPasteUISize.medium)
                    .padding(.vertical, 12)
                    .frame(minHeight: CrossPasteUISize.settingRowMinHeight)
                }

                // Card 2: Substring match rules (`SourceExclusionPatternsSection.kt`)
                SettingSectionCard {
                    HStack(spacing: CrossPasteUISize.medium) {
                        SettingIconBadge(icon: .search, iconColor: theme.iconColors.blue)
                        VStack(alignment: .leading, spacing: 3) {
                            Text(localeStore.t("source_exclusion_patterns"))
                                .font(theme.font(size: 14, weight: .regular))
                                .foregroundStyle(theme.onSurface)
                                .lineLimit(1)
                            Text(localeStore.t("source_exclusion_patterns_desc"))
                                .font(theme.font(size: 12, weight: .regular))
                                .foregroundStyle(theme.onSurfaceVariant)
                                .lineLimit(1)
                                .truncationMode(.tail)
                        }
                        Spacer(minLength: 0)
                    }
                    .padding(.horizontal, CrossPasteUISize.medium)
                    .padding(.vertical, 12)
                    .frame(minHeight: CrossPasteUISize.settingRowMinHeight)

                    HStack(spacing: CrossPasteUISize.medium) {
                        TextField(
                            localeStore.t("source_exclusion_pattern_hint"),
                            text: $patternInput
                        )
                        .textFieldStyle(.roundedBorder)
                        .font(theme.font(size: 13))
                        .onSubmit {
                            submitPattern()
                        }

                        Button {
                            submitPattern()
                        } label: {
                            Text(localeStore.t("add"))
                                .font(theme.font(size: 12, weight: .medium))
                                .foregroundStyle(
                                    canSubmitPattern
                                        ? theme.onSecondaryContainer
                                        : theme.onSurface.opacity(0.38)
                                )
                                .padding(.horizontal, 12)
                                .frame(height: 28)
                                .background(
                                    Capsule()
                                        .fill(
                                            canSubmitPattern
                                                ? theme.secondaryContainer
                                                : theme.onSurface.opacity(0.08)
                                        )
                                )
                        }
                        .buttonStyle(.plain)
                        .disabled(!canSubmitPattern)
                    }
                    .padding(.leading, CrossPasteUISize.settingDividerLeadingInset)
                    .padding(.trailing, CrossPasteUISize.medium)
                    .padding(.bottom, CrossPasteUISize.medium)

                    ForEach(s.sourceExclusionPatterns, id: \.self) { pattern in
                        SettingRowDivider()
                        HStack(spacing: CrossPasteUISize.medium) {
                            CrossPasteIconView(.search, size: 18)
                                .foregroundStyle(theme.onSurfaceVariant)
                                .frame(width: 24, height: 24)
                            Text(pattern)
                                .font(theme.font(size: 14))
                                .foregroundStyle(theme.onSurface)
                                .lineLimit(1)
                                .truncationMode(.tail)
                            Spacer(minLength: CrossPasteUISize.tiny)
                            SourceRemovalButton(
                                tooltip: localeStore.t("source_exclusion_remove")
                            ) {
                                settingsStore.removeSourceExclusionPattern(pattern)
                            }
                        }
                        .padding(.horizontal, CrossPasteUISize.medium)
                        .padding(.vertical, CrossPasteUISize.tiny)
                    }
                }

                // Card 3: Excluded apps list
                if s.sourceExclusions.isEmpty {
                    Text(localeStore.t("source_exclusion_empty"))
                        .font(theme.font(size: 13))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .multilineTextAlignment(.center)
                        .frame(maxWidth: .infinity)
                        .padding(CrossPasteUISize.medium)
                } else {
                    SettingSectionCard {
                        ForEach(Array(s.sourceExclusions.enumerated()), id: \.element) { index, source in
                            if index > 0 {
                                SettingRowDivider()
                            }
                            HStack(spacing: CrossPasteUISize.medium) {
                                SourceExclusionAppIcon(
                                    source: source,
                                    cachedPath: settingsStore.resolveSourceIconPath(for: source),
                                    size: 28
                                )
                                Text(source)
                                    .font(theme.font(size: 14))
                                    .foregroundStyle(theme.onSurface)
                                    .lineLimit(1)
                                    .truncationMode(.tail)
                                Spacer(minLength: CrossPasteUISize.tiny)
                                SourceRemovalButton(
                                    tooltip: localeStore.t("source_exclusion_remove")
                                ) {
                                    settingsStore.removeSourceExclusion(source)
                                }
                            }
                            .padding(.horizontal, CrossPasteUISize.medium)
                            .padding(.vertical, CrossPasteUISize.tiny)
                        }
                    }
                }
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.medium)
        }
        .sheet(isPresented: $showPicker) {
            SourceExclusionPickerSheet(
                localeStore: localeStore,
                settingsStore: settingsStore,
                exclusions: s.sourceExclusions,
                onPick: { source in
                    settingsStore.addSourceExclusion(source)
                    showPicker = false
                },
                onBrowse: {
                    showPicker = false
                    browseForApp()
                },
                onDismiss: {
                    showPicker = false
                }
            )
            .environment(\.crossPasteTheme, theme)
            .environment(\.layoutDirection, localeStore.swiftUILayoutDirection)
            .environment(\.colorScheme, theme.colorScheme)
            .preferredColorScheme(theme.colorScheme)
        }
    }

    private func submitPattern() {
        guard canSubmitPattern else { return }
        _ = settingsStore.addSourceExclusionPattern(patternInput)
        patternInput = ""
    }

    private func browseForApp() {
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = false
        panel.allowedContentTypes = [.applicationBundle]
        panel.directoryURL = URL(fileURLWithPath: "/Applications", isDirectory: true)
        guard panel.runModal() == .OK, let url = panel.url else { return }
        if let source = MacAppSourceResolver.resolveAppSource(at: url) {
            settingsStore.addSourceExclusion(source)
        } else {
            settingsStore.lastErrorMessage = localeStore.t("source_exclusion_add_app_invalid_desc")
        }
    }
}

private struct SourceRemovalButton: View {
    let tooltip: String
    let action: () -> Void

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        Button(action: action) {
            CrossPasteIconView(.remove, size: 16)
                .foregroundStyle(theme.onErrorContainer)
                .frame(width: 28, height: 28)
                .background(
                    Circle()
                        .fill(theme.errorContainer)
                )
        }
        .buttonStyle(.plain)
        .help(tooltip)
    }
}

private struct SourceExclusionAppIcon: View {
    let source: String
    let cachedPath: String?
    let size: CGFloat

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        if let nsImage = MacAppSourceResolver.resolveAppIcon(for: source, cachedPath: cachedPath) {
            Image(nsImage: nsImage)
                .resizable()
                .interpolation(.high)
                .aspectRatio(contentMode: .fit)
                .frame(width: size, height: size)
                .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
        } else {
            ZStack {
                RoundedRectangle(cornerRadius: 6, style: .continuous)
                    .fill(theme.surfaceContainerHighest)
                    .frame(width: size, height: size)
                CrossPasteIconView(.desktopWindows, size: size * 0.6)
                    .foregroundStyle(theme.onSurfaceVariant)
            }
        }
    }
}

private struct SourceExclusionPickerSheet: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var settingsStore: SettingsStore
    let exclusions: [String]
    let onPick: (String) -> Void
    let onBrowse: () -> Void
    let onDismiss: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var candidates: [String]? = nil

    var body: some View {
        VStack(alignment: .leading, spacing: CrossPasteUISize.medium) {
            HStack(spacing: CrossPasteUISize.medium) {
                CrossPasteIconView(.add, size: 22)
                    .foregroundStyle(theme.primary)
                Text(localeStore.t("source_exclusion_pick_title"))
                    .font(theme.font(size: 18, weight: .semibold))
                    .foregroundStyle(theme.onSurface)
            }

            Text(localeStore.t("source_exclusion_pick_desc"))
                .font(theme.font(size: 13))
                .foregroundStyle(theme.onSurfaceVariant)

            Group {
                if let list = candidates {
                    if list.isEmpty {
                        Text(localeStore.t("source_exclusion_no_candidates"))
                            .font(theme.font(size: 13))
                            .foregroundStyle(theme.onSurfaceVariant)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(.vertical, CrossPasteUISize.tiny)
                    } else {
                        ScrollView {
                            LazyVStack(spacing: 0) {
                                ForEach(list, id: \.self) { source in
                                    SourceCandidateRow(
                                        source: source,
                                        cachedPath: settingsStore.resolveSourceIconPath(for: source)
                                    ) {
                                        onPick(source)
                                    }
                                }
                            }
                        }
                        .frame(maxHeight: 240)
                        .background(
                            RoundedRectangle(cornerRadius: 10, style: .continuous)
                                .fill(theme.surfaceContainerHigh)
                        )
                    }
                } else {
                    HStack {
                        Spacer()
                        ProgressView()
                            .controlSize(.small)
                        Spacer()
                    }
                    .padding(.vertical, CrossPasteUISize.medium)
                }
            }

            HStack(spacing: CrossPasteUISize.tiny) {
                Spacer()
                CrossPasteDialogButton(
                    title: localeStore.t("cancel"),
                    type: .text,
                    action: onDismiss
                )

                CrossPasteDialogButton(
                    title: localeStore.t("source_exclusion_browse"),
                    type: .tonal,
                    action: onBrowse
                )
            }
        }
        .padding(20)
        .frame(width: 380)
        .background(theme.contentBackground)
        .onAppear {
            let history = settingsStore.distinctPasteSources()
            let running = MacAppSourceResolver.runningAppNames()
            candidates = MacAppSourceResolver.mergedCandidates(
                historySources: history,
                runningApps: running,
                exclusions: exclusions
            )
        }
    }
}

private struct SourceCandidateRow: View {
    let source: String
    let cachedPath: String?
    let onTap: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    var body: some View {
        Button(action: onTap) {
            HStack(spacing: CrossPasteUISize.medium) {
                SourceExclusionAppIcon(source: source, cachedPath: cachedPath, size: 28)
                Text(source)
                    .font(theme.font(size: 14))
                    .foregroundStyle(theme.onSurface)
                    .lineLimit(1)
                    .truncationMode(.tail)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.vertical, CrossPasteUISize.tiny)
            .background(isHovered ? theme.onSurface.opacity(0.06) : Color.clear)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { isHovered = $0 }
    }
}

