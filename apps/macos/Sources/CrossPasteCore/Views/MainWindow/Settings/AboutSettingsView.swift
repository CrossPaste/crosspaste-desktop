import AppKit
import CrossPasteFFI
import SwiftUI

// MARK: - About (`AboutContentView.kt`)

struct AboutSettingsView: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var settingsStore: SettingsStore
    @ObservedObject var router: MainWindowRouter

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        MainWindowScrollView {
            VStack(spacing: 0) {
                // Brand Section
                VStack(spacing: 0) {
                    AnimatedCrossPasteLogoView(size: 64) {
                        settingsStore.update(
                            SettingsPatch(enableDebugMode: !settingsStore.snapshot.enableDebugMode)
                        )
                    }

                    Text(settingsStore.snapshot.enableDebugMode ? "CrossPaste [Debug]" : "CrossPaste")
                        .font(theme.font(size: 22, weight: .bold))
                        .foregroundStyle(theme.onSurface)
                        .padding(.top, 10)

                    Text("Version \(settingsStore.snapshot.appVersion)")
                        .font(theme.font(size: 12))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .padding(.top, 3)

                    HStack(spacing: 14) {
                        AboutSocialButton(
                            icon: .brandGithub,
                            iconSize: 19,
                            label: "GitHub",
                            identifier: "AboutSocialButton-github"
                        ) {
                            openURL("https://github.com/CrossPaste")
                        }
                        AboutSocialButton(
                            icon: .brandX,
                            iconSize: 15,
                            label: "X",
                            identifier: "AboutSocialButton-x"
                        ) {
                            openURL("https://x.com/CrossPaste")
                        }
                        AboutSocialButton(
                            icon: .language,
                            iconSize: 19,
                            label: localeStore.t("official_website"),
                            identifier: "AboutSocialButton-website"
                        ) {
                            openURL("https://crosspaste.com")
                        }
                    }
                    .padding(.top, 14)
                }
                .padding(.top, 8)
                .padding(.bottom, 16)

                // Resources Section
                SettingSectionHeader(title: localeStore.t("resources"))
                SettingSectionCard {
                    SettingNavRow(
                        title: localeStore.t("official_website"),
                        subtitle: localeStore.t("official_website_desc"),
                        icon: .language,
                        iconColor: theme.iconColors.blue
                    ) {
                        openURL("https://crosspaste.com")
                    }
                    SettingRowDivider()
                    SettingNavRow(
                        title: localeStore.t("getting_started"),
                        subtitle: localeStore.t("getting_started_desc"),
                        icon: .school,
                        iconColor: theme.iconColors.green
                    ) {
                        if let url = CrossPasteWebURLBuilder.tutorialURL(localeCode: localeStore.snapshot.locale) {
                            openURL(url.absoluteString)
                        }
                    }
                    SettingRowDivider()
                    SettingNavRow(
                        title: localeStore.t("change_log"),
                        subtitle: localeStore.t("change_log_desc"),
                        icon: .autoAwesome,
                        iconColor: theme.iconColors.purple
                    ) {
                        router.navigateAndClearStack(to: .changeLog)
                    }
                }

                // Support Section
                SettingSectionHeader(
                    title: localeStore.t("support"),
                    topPadding: CrossPasteUISize.medium
                )
                SettingSectionCard {
                    SettingNavRow(
                        title: localeStore.t("feedback"),
                        subtitle: localeStore.t("feedback_desc"),
                        icon: .feedback,
                        iconColor: theme.iconColors.amber
                    ) {
                        openURL("https://github.com/CrossPaste/crosspaste-desktop/issues")
                    }
                    SettingRowDivider()
                    SettingNavRow(
                        title: localeStore.t("contact_us"),
                        subtitle: localeStore.t("contact_us_desc"),
                        icon: .mail,
                        iconColor: theme.iconColors.cyan
                    ) {
                        openURL("mailto:support@crosspaste.com")
                    }
                }

                // Footer
                VStack(spacing: 5) {
                    HStack(spacing: 5) {
                        Text("Made with")
                            .font(theme.font(size: 11))
                            .foregroundStyle(theme.onSurfaceVariant)
                        CrossPasteIconView(.favorite, size: 12)
                            .foregroundStyle(theme.error)
                        Text("by CrossPaste Team")
                            .font(theme.font(size: 11))
                            .foregroundStyle(theme.onSurfaceVariant)
                    }
                    Text("© 2024 Compile Future")
                        .font(theme.font(size: 11))
                        .foregroundStyle(theme.onSurfaceVariant)
                }
                .padding(.top, 14)
                .padding(.bottom, 14)
            }
            .padding(.horizontal, CrossPasteUISize.medium)
        }
    }

    private func openURL(_ raw: String) {
        if let url = URL(string: raw) {
            NSWorkspace.shared.open(url)
        }
    }
}

private struct AboutSocialButton: View {
    let icon: CrossPasteIcon
    let iconSize: CGFloat
    let label: String
    let identifier: String
    let action: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    var body: some View {
        Button(action: action) {
            CrossPasteIconView(icon, size: iconSize)
                .foregroundStyle(isHovered ? theme.primary : theme.onSurfaceVariant)
                .frame(width: 38, height: 38)
                .background(
                    Circle()
                        .fill(isHovered ? theme.primaryContainer : theme.sectionCardBackground)
                )
                .overlay(
                    Circle()
                        .stroke(
                            isHovered ? theme.primary.opacity(0.35) : theme.sectionCardBorder,
                            lineWidth: 1
                        )
                )
                .shadow(
                    color: theme.isDark ? Color.clear : Color.black.opacity(isHovered ? 0.08 : 0.04),
                    radius: isHovered ? 3 : 1.5,
                    x: 0,
                    y: 1
                )
                .contentShape(Circle())
        }
        .buttonStyle(AboutSocialButtonStyle())
        .help(label)
        .accessibilityLabel(label)
        .accessibilityIdentifier(identifier)
        .onHover { hovering in
            withAnimation(.easeInOut(duration: 0.15)) {
                isHovered = hovering
            }
        }
    }
}

private struct AboutSocialButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .scaleEffect(configuration.isPressed ? 0.94 : 1.0)
            .animation(.easeOut(duration: 0.1), value: configuration.isPressed)
    }
}

// MARK: - Placeholder Views

struct PlaceholderRouteView: View {
    let icon: CrossPasteIcon
    let title: String
    let subtitle: String

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        VStack(spacing: 12) {
            CrossPasteIconView(icon, size: 36)
                .foregroundStyle(theme.onSurfaceVariant)
            Text(title)
                .font(theme.font(size: 16, weight: .semibold))
                .foregroundStyle(theme.onSurface)
            Text(subtitle)
                .font(theme.font(size: 13))
                .foregroundStyle(theme.onSurfaceVariant)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 300)
        }
        .padding(24)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}
