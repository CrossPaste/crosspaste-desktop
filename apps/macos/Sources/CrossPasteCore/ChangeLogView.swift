import AppKit
import CrossPasteFFI
import SwiftUI

/// Thin Swift adapter over `crosspaste_ui_core::changelog::parse_changelog_inline`.
public enum ChangelogInlineParser {
    public enum Segment: Equatable, Sendable {
        case text(String)
        case bold(String)
        case link(url: String, display: String)
    }

    public static func parse(_ text: String) -> [Segment] {
        CrossPasteFFI.parseChangelogInline(text: text).map { segment in
            switch segment {
            case let .text(value):
                return .text(value)
            case let .bold(value):
                return .bold(value)
            case let .link(url, display):
                return .link(url: url, display: display)
            }
        }
    }

    public static func attributedString(
        for text: String,
        baseColor: Color,
        linkColor: Color
    ) -> AttributedString {
        var attributed = AttributedString()
        for segment in parse(text) {
            switch segment {
            case let .text(s):
                var part = AttributedString(s)
                part.foregroundColor = baseColor
                attributed.append(part)
            case let .bold(s):
                var part = AttributedString(s)
                part.inlinePresentationIntent = .stronglyEmphasized
                part.foregroundColor = baseColor
                attributed.append(part)
            case let .link(url, display):
                var part = AttributedString(display)
                part.foregroundColor = linkColor
                part.underlineStyle = .single
                if let parsedURL = URL(string: url) {
                    part.link = parsedURL
                }
                attributed.append(part)
            }
        }
        return attributed
    }
}

/// 1:1 macOS implementation of Kotlin `ChangeLogContentView.kt`.
public struct ChangeLogView: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var settingsStore: SettingsStore
    @ObservedObject public var updateStore: UpdateCheckStore

    @Environment(\.crossPasteTheme) private var theme
    @State private var showAll = false

    public init(
        localeStore: LocaleStore,
        settingsStore: SettingsStore,
        updateStore: UpdateCheckStore
    ) {
        self.localeStore = localeStore
        self.settingsStore = settingsStore
        self.updateStore = updateStore
    }

    private var entries: [ChangelogEntry] {
        loadChangelogEntriesForLocale(locale: localeStore.snapshot.locale)
    }

    private var currentVersion: String {
        settingsStore.snapshot.appVersion
    }

    public var body: some View {
        let selection = CrossPasteFFI.selectChangelogEntries(
            entries: entries,
            currentVersion: currentVersion
        )
        let primaryEntry = selection.primary
        let restEntries = selection.remaining

        MainWindowScrollView {
            VStack(alignment: .leading, spacing: CrossPasteUISize.medium) {
                if let eval = updateStore.latestEvaluation, eval.hasUpdate {
                    updateAvailableBanner(eval)
                }

                if let primaryEntry {
                    changelogEntryView(primaryEntry)

                    if showAll {
                        ForEach(restEntries, id: \.version) { entry in
                            Rectangle()
                                .fill(theme.outlineVariant)
                                .frame(height: CrossPasteUISize.tiny5X)
                            changelogEntryView(entry)
                        }
                    }

                    if !restEntries.isEmpty {
                        Button {
                            withAnimation(.easeInOut(duration: 0.18)) {
                                showAll.toggle()
                            }
                        } label: {
                            Text(localeStore.t(showAll ? "changelog_show_less" : "changelog_view_full"))
                                .font(theme.font(size: 13, weight: .semibold))
                                .foregroundStyle(theme.primary)
                                .padding(.vertical, 4)
                        }
                        .buttonStyle(.plain)
                    }
                } else {
                    Text(localeStore.t("change_log_desc"))
                        .font(theme.font(size: 14, weight: .regular))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .frame(maxWidth: .infinity, alignment: .center)
                        .padding(.vertical, 48)
                }
            }
            .padding(.horizontal, CrossPasteUISize.medium)
            .padding(.bottom, CrossPasteUISize.xLarge)
        }
        .onAppear {
            markChangelogSeenIfNeeded()
        }
        .onChange(of: settingsStore.snapshot.appVersion) { _, _ in
            markChangelogSeenIfNeeded()
        }
    }

    private func markChangelogSeenIfNeeded() {
        let current = settingsStore.snapshot.appVersion
        guard !current.isEmpty, settingsStore.snapshot.lastSeenChangelogVersion != current else {
            return
        }
        settingsStore.update(SettingsPatch(lastSeenChangelogVersion: current))
    }

    private func updateAvailableBanner(_ eval: UpdateCheckEvaluation) -> some View {
        VStack(alignment: .leading, spacing: CrossPasteUISize.small) {
            Text("\(localeStore.t("update_available")) v\(eval.latestVersion)")
                .font(theme.font(size: 14, weight: .semibold))
                .foregroundStyle(theme.onPrimaryContainer)

            CrossPasteDialogButton(
                title: localeStore.t("update_download"),
                type: .filled
            ) {
                updateStore.triggerUpdateAction()
            }
        }
        .padding(CrossPasteUISize.medium)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(theme.primaryContainer)
        .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
    }

    private func changelogEntryView(_ entry: ChangelogEntry) -> some View {
        VStack(alignment: .leading, spacing: CrossPasteUISize.small) {
            HStack(alignment: .firstTextBaseline, spacing: CrossPasteUISize.tiny) {
                Text("v\(entry.version)")
                    .font(theme.font(size: 20, weight: .bold))
                    .foregroundStyle(theme.onSurface)
                Text(entry.date)
                    .font(theme.font(size: 12, weight: .regular))
                    .foregroundStyle(theme.onSurfaceVariant)
            }

            ForEach(Array(entry.body.enumerated()), id: \.offset) { _, line in
                changelogLineView(line)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder
    private func changelogLineView(_ line: String) -> some View {
        switch CrossPasteFFI.parseChangelogLine(line: line) {
        case .blank:
            Spacer().frame(height: CrossPasteUISize.tiny)
        case let .heading(heading):
            Text(ChangelogInlineParser.attributedString(
                for: heading,
                baseColor: theme.onSurface,
                linkColor: theme.primary
            ))
            .font(theme.font(size: 14, weight: .semibold))
            .fixedSize(horizontal: false, vertical: true)
        case let .bullet(content):
            HStack(alignment: .top, spacing: CrossPasteUISize.tiny) {
                Text("•")
                    .font(theme.font(size: 13, weight: .regular))
                    .foregroundStyle(theme.onSurfaceVariant)
                Text(ChangelogInlineParser.attributedString(
                    for: content,
                    baseColor: theme.onSurfaceVariant,
                    linkColor: theme.primary
                ))
                .font(theme.font(size: 13, weight: .regular))
                .fixedSize(horizontal: false, vertical: true)
            }
        case let .body(text):
            Text(ChangelogInlineParser.attributedString(
                for: text,
                baseColor: theme.onSurfaceVariant,
                linkColor: theme.primary
            ))
            .font(theme.font(size: 13, weight: .regular))
            .fixedSize(horizontal: false, vertical: true)
            .padding(.leading, CrossPasteUISize.small3X)
        }
    }
}
