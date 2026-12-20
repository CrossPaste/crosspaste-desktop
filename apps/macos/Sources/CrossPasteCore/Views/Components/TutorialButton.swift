import AppKit
import CrossPasteFFI
import SwiftUI

/// Pure first-launch decision logic mirroring Kotlin `CrossPasteWindows.kt` (`handleFirstLaunch`)
/// and `MainMenuView.kt` / `SideSearchInputView.kt` (`firstLaunchCompleted && config.showTutorial`).
public enum FirstLaunchHandler {
    /// Shows the Main Window and marks first launch completed exactly once on a fresh install.
    public static func handleFirstLaunch(
        firstLaunch: Bool,
        firstLaunchCompleted: Bool,
        showMainWindow: () -> Void,
        markFirstLaunchCompleted: () -> Void
    ) {
        if firstLaunch && !firstLaunchCompleted {
            showMainWindow()
            markFirstLaunchCompleted()
        }
    }

    /// Whether `TutorialButton` should be shown in Main Window sidebar and Search Window top bar.
    public static func shouldShowTutorialButton(
        firstLaunchCompleted: Bool,
        showTutorialConfig: Bool
    ) -> Bool {
        firstLaunchCompleted && showTutorialConfig
    }
}

/// 1:1 native SwiftUI port of Kotlin `TutorialButton.kt`:
/// italic `labelSmall` primary text button that pulses gently 3 times on mount (`1.0 -> 0.95 -> 1.0`,
/// `1000 ms` ease-in-out per leg) and then rests so it never keeps the window redrawing.
public struct TutorialButton: View {
    public static let pulseCount = 3
    public static let tutorialPath = "tutorial/pasteboard"

    @ObservedObject public var localeStore: LocaleStore
    public let action: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var pulseScale: CGFloat = 1.0
    @State private var isHovered: Bool = false

    public init(
        localeStore: LocaleStore,
        action: @escaping () -> Void
    ) {
        self.localeStore = localeStore
        self.action = action
    }

    public var body: some View {
        Button(action: action) {
            Text(localeStore.t("getting_started"))
                .font(theme.font(size: 11, weight: .medium))
                .italic()
                .foregroundStyle(theme.primary)
                .scaleEffect(pulseScale)
                .padding(.horizontal, 12)
                .padding(.vertical, 6)
                .background(
                    Capsule()
                        .fill(isHovered ? theme.primary.opacity(0.08) : Color.clear)
                )
                .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .onHover { hovering in
            isHovered = hovering
        }
        .accessibilityIdentifier("TutorialButton")
        .task {
            pulseScale = 1.0
            for _ in 0..<Self.pulseCount {
                guard !Task.isCancelled else { break }
                withAnimation(.easeInOut(duration: 1.0)) {
                    pulseScale = 0.95
                }
                try? await Task.sleep(for: .milliseconds(1000))
                guard !Task.isCancelled else { break }
                withAnimation(.easeInOut(duration: 1.0)) {
                    pulseScale = 1.0
                }
                try? await Task.sleep(for: .milliseconds(1000))
            }
        }
    }

    /// Opens the localized CrossPaste tutorial page and persists `showTutorial = false`, matching
    /// Kotlin `TutorialButton.kt`.
    @MainActor
    public static func openTutorialAndDismiss(
        localeStore: LocaleStore,
        settingsStore: SettingsStore,
        openURL: (URL) -> Void = { NSWorkspace.shared.open($0) }
    ) {
        if let url = CrossPasteWebURLBuilder.tutorialURL(localeCode: localeStore.snapshot.locale) {
            openURL(url)
        }
        settingsStore.update(SettingsPatch(showTutorial: false))
    }
}
