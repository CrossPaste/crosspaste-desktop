import AppKit
import CrossPasteFFI
import Foundation
import SwiftUI

/// Desktop share targets matching Kotlin `DesktopAppShareService.appSharePlatformList` order and styling.
public enum SharePlatform: String, CaseIterable, Identifiable, Equatable, Sendable {
    case x
    case weibo
    case facebook
    case reddit
    case linkedIn
    case telegram
    case mail
    case clipboard

    public var id: String { rawValue }

    public var platformName: String {
        switch self {
        case .x: return "X"
        case .weibo: return "Weibo"
        case .facebook: return "Facebook"
        case .reddit: return "Reddit"
        case .linkedIn: return "LinkedIn"
        case .telegram: return "Telegram"
        case .mail: return "Mail"
        case .clipboard: return "Clipboard"
        }
    }

    public var icon: CrossPasteIcon {
        switch self {
        case .x: return .brandX
        case .weibo: return .brandWeibo
        case .facebook: return .brandFacebook
        case .reddit: return .brandReddit
        case .linkedIn: return .brandLinkedin
        case .telegram: return .brandTelegram
        case .mail: return .customMail
        case .clipboard: return .contentPaste
        }
    }

    /// Rounded tile background ARGB matching each Kotlin `AppSharePlatform.ButtonPlatform()` box.
    public var badgeBackgroundARGB: UInt32 {
        switch self {
        case .x: return 0xFFF2F2F2
        case .weibo: return 0xFFFDECEE
        case .facebook: return 0xFFE7F3FF
        case .reddit: return 0xFFFFE9E0
        case .linkedIn: return 0xFFF5F5F5
        case .telegram: return 0xFFE9F6FB
        case .mail: return 0xFFE8F0FE
        case .clipboard: return 0xFFF1F3F4
        }
    }

    /// Explicit tint ARGB for monochrome icons (`nil` preserves original colors for multicolor SVGs).
    public var iconTintARGB: UInt32? {
        switch self {
        case .x: return 0xFF000000
        case .weibo, .facebook, .reddit, .linkedIn, .telegram: return nil
        case .mail: return 0xFF4285F4
        case .clipboard: return 0xFF5F6368
        }
    }

    /// Platforms that copy `shareText` to the clipboard with `localOnly = true` and emit a
    /// `copy_successful` toast before opening the target app or web composer.
    public var copiesBeforeOpening: Bool {
        switch self {
        case .facebook, .linkedIn, .mail, .clipboard:
            return true
        case .x, .weibo, .reddit, .telegram:
            return false
        }
    }

    public var opensExternalTarget: Bool {
        self != .clipboard
    }
}

/// Localized share text and download URL payload matching Kotlin `DesktopAppShareService`.
public struct SharePayload: Equatable, Sendable {
    public let title: String
    public let content: String
    public let shareURL: String

    public init(title: String, content: String, shareURL: String) {
        self.title = title
        self.content = content
        self.shareURL = shareURL
    }

    public var shareText: String {
        "\(content)\n\(shareURL)"
    }
}

/// Pure share URL construction, RFC 3986 query encoding, local-only clipboard writes, and action
/// execution matching Kotlin `DesktopAppShareService` + `DesktopUISupport`.
public enum ShareService {
    public static let platformColumns = 4
    public static let copyBeforeOpenDelayNanoseconds: UInt64 = 2_000_000_000
    public static let localOnlyPasteboardType = NSPasteboard.PasteboardType("com.crosspaste")

    /// Strict ASCII RFC 3986 unreserved set so query parameter delimiters (`&`, `=`, `+`, `?`, `#`)
    /// and non-ASCII text (CJK, emoji) are always percent-encoded safely.
    private static let queryValueAllowedCharacters = CharacterSet(
        charactersIn: "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~"
    )

    public static func payload(
        localeCode: String,
        title: String,
        content: String
    ) -> SharePayload {
        let downloadURL = CrossPasteWebURLBuilder.downloadURL(localeCode: localeCode)?.absoluteString
            ?? "\(CrossPasteWebURLBuilder.homeURL)/en/download"
        return SharePayload(
            title: title,
            content: content,
            shareURL: downloadURL
        )
    }

    @MainActor
    public static func payload(localeStore: LocaleStore) -> SharePayload {
        payload(
            localeCode: localeStore.snapshot.locale,
            title: localeStore.t("share_title"),
            content: localeStore.t("share_content")
        )
    }

    public static func platformRows(columns: Int = platformColumns) -> [[SharePlatform]] {
        let step = max(1, columns)
        let all = SharePlatform.allCases
        return stride(from: 0, to: all.count, by: step).map { index in
            Array(all[index..<min(index + step, all.count)])
        }
    }

    public static func encodeQueryValue(_ value: String) -> String {
        value.addingPercentEncoding(withAllowedCharacters: queryValueAllowedCharacters) ?? value
    }

    public static func shareURL(for platform: SharePlatform, payload: SharePayload) -> URL? {
        switch platform {
        case .x:
            let text = encodeQueryValue(payload.shareText)
            return URL(string: "https://x.com/intent/post?text=\(text)")
        case .weibo:
            let text = encodeQueryValue(payload.shareText)
            return URL(string: "https://service.weibo.com/share/share.php?title=\(text)")
        case .facebook:
            let url = encodeQueryValue(payload.shareURL)
            return URL(string: "https://www.facebook.com/sharer/sharer.php?u=\(url)")
        case .reddit:
            let title = encodeQueryValue(payload.title)
            let url = encodeQueryValue(payload.shareURL)
            return URL(string: "https://www.reddit.com/submit?title=\(title)&url=\(url)")
        case .linkedIn:
            let url = encodeQueryValue(payload.shareURL)
            return URL(string: "https://www.linkedin.com/sharing/share-offsite/?mini=true&url=\(url)")
        case .telegram:
            // Telegram's `/share/url` endpoint requires `url`; omitting it redirects to telegram.org.
            let url = encodeQueryValue(payload.shareURL)
            let text = encodeQueryValue(payload.content)
            return URL(string: "https://t.me/share/url?url=\(url)&text=\(text)")
        case .mail:
            return URL(string: "mailto:")
        case .clipboard:
            return nil
        }
    }

    /// Writes `text` to `pasteboard` with the `com.crosspaste` local-only marker so
    /// `MacosPasteboardService` ignores the self-write instead of recording or syncing it.
    @discardableResult
    public static func writeLocalOnlyText(
        _ text: String,
        to pasteboard: NSPasteboard = .general
    ) -> Bool {
        let item = NSPasteboardItem()
        guard item.setString(text, forType: .string) else {
            return false
        }
        item.setData(Data(), forType: localOnlyPasteboardType)
        pasteboard.clearContents()
        return pasteboard.writeObjects([item])
    }

    /// Executes the Kotlin-parity share action for `platform`.
    @MainActor
    public static func performAction(
        for platform: SharePlatform,
        payload: SharePayload,
        copySuccessfulTitle: String,
        failedToOpenLinkTitle: String,
        failedToOpenEmailTitle: String,
        delayNanoseconds: UInt64 = copyBeforeOpenDelayNanoseconds,
        copyText: (String) -> Bool = { writeLocalOnlyText($0) },
        notify: (String, String?, NotificationMessageType) -> Void,
        openURL: (URL) -> Bool = { NSWorkspace.shared.open($0) },
        sleep: (UInt64) async throws -> Void = { try await Task.sleep(nanoseconds: $0) }
    ) async {
        var didCopy = false
        if platform.copiesBeforeOpening {
            didCopy = copyText(payload.shareText)
            if didCopy {
                notify(copySuccessfulTitle, nil, .success)
            }
        }

        guard let targetURL = shareURL(for: platform, payload: payload) else {
            return
        }

        if didCopy && delayNanoseconds > 0 {
            do {
                try await sleep(delayNanoseconds)
            } catch {
                return
            }
        }

        guard !Task.isCancelled else { return }

        if !openURL(targetURL) {
            if platform == .mail {
                notify(failedToOpenEmailTitle, nil, .error)
            } else {
                notify(failedToOpenLinkTitle, targetURL.absoluteString, .error)
            }
        }
    }
}

/// Coordinates in-flight delayed share actions so they are deterministically cancelled when
/// leaving the Share route, hiding/closing the Main Window, or triggering another share action.
@MainActor
public final class ShareActionCoordinator {
    private var pendingTask: Task<Void, Never>?
    private var pendingToken: UInt64 = 0

    public init() {}

    public var hasPendingAction: Bool {
        pendingTask != nil
    }

    public func cancelPending() {
        pendingToken &+= 1
        pendingTask?.cancel()
        pendingTask = nil
    }

    public func start(
        platform: SharePlatform,
        payload: SharePayload,
        copySuccessfulTitle: String,
        failedToOpenLinkTitle: String,
        failedToOpenEmailTitle: String,
        delayNanoseconds: UInt64 = ShareService.copyBeforeOpenDelayNanoseconds,
        copyText: @escaping (String) -> Bool = { ShareService.writeLocalOnlyText($0) },
        notify: @escaping (String, String?, NotificationMessageType) -> Void,
        openURL: @escaping (URL) -> Bool = { NSWorkspace.shared.open($0) },
        sleep: @escaping (UInt64) async throws -> Void = { try await Task.sleep(nanoseconds: $0) }
    ) {
        cancelPending()
        let token = pendingToken
        pendingTask = Task { @MainActor [weak self] in
            defer {
                if let self, self.pendingToken == token {
                    self.pendingTask = nil
                }
            }
            await ShareService.performAction(
                for: platform,
                payload: payload,
                copySuccessfulTitle: copySuccessfulTitle,
                failedToOpenLinkTitle: failedToOpenLinkTitle,
                failedToOpenEmailTitle: failedToOpenEmailTitle,
                delayNanoseconds: delayNanoseconds,
                copyText: copyText,
                notify: notify,
                openURL: openURL,
                sleep: sleep
            )
        }
    }
}

/// 1:1 macOS port of Kotlin `ShareContentView.kt` inside `DesktopScreenProvider.ShareScreen()`.
struct ShareRouteView: View {
    @ObservedObject var localeStore: LocaleStore
    @ObservedObject var notificationStore: NotificationStore
    let actionCoordinator: ShareActionCoordinator
    let isWindowVisible: Bool

    @Environment(\.crossPasteTheme) private var theme

    @MainActor
    init(
        localeStore: LocaleStore,
        notificationStore: NotificationStore,
        actionCoordinator: ShareActionCoordinator? = nil,
        isWindowVisible: Bool = true
    ) {
        self.localeStore = localeStore
        self.notificationStore = notificationStore
        self.actionCoordinator = actionCoordinator ?? ShareActionCoordinator()
        self.isWindowVisible = isWindowVisible
    }

    var body: some View {
        let payload = ShareService.payload(localeStore: localeStore)
        let rows = ShareService.platformRows()

        MainWindowScrollView {
            VStack(spacing: CrossPasteUISize.xxLarge) {
                // Share text preview card (`SettingSectionCard` + `Box(padding = 16)`)
                SettingSectionCard {
                    ZStack(alignment: .topTrailing) {
                        Text(payload.shareText)
                            .font(theme.font(size: 14, weight: .regular))
                            .foregroundStyle(theme.onSurfaceVariant)
                            .lineSpacing(4)
                            .fixedSize(horizontal: false, vertical: true)
                            .textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(.trailing, CrossPasteUISize.xxLarge)

                        CrossPasteIconView(.share, size: CrossPasteUISize.xLarge)
                            .foregroundStyle(theme.primary)
                    }
                    .padding(CrossPasteUISize.medium)
                }

                // 4-column share platform grid card (`SettingSectionCard` + 4x2 grid)
                SettingSectionCard {
                    VStack(spacing: CrossPasteUISize.xLarge) {
                        ForEach(Array(rows.enumerated()), id: \.offset) { _, rowPlatforms in
                            HStack(spacing: CrossPasteUISize.medium) {
                                ForEach(rowPlatforms) { platform in
                                    SharePlatformItemView(platform: platform) {
                                        triggerShare(platform: platform, payload: payload)
                                    }
                                    .frame(maxWidth: .infinity)
                                }

                                ForEach(
                                    0..<max(0, ShareService.platformColumns - rowPlatforms.count),
                                    id: \.self
                                ) { _ in
                                    Color.clear
                                        .frame(maxWidth: .infinity)
                                        .frame(height: 1)
                                }
                            }
                        }
                    }
                    .padding(CrossPasteUISize.medium)
                }
            }
            .padding(.horizontal, CrossPasteUISize.xxLarge)
            .padding(.top, CrossPasteUISize.xxLarge)
            .padding(.bottom, CrossPasteUISize.xxLarge)
        }
        .onChange(of: isWindowVisible) { _, visible in
            if !visible {
                actionCoordinator.cancelPending()
            }
        }
        .onDisappear {
            actionCoordinator.cancelPending()
        }
    }

    private func triggerShare(platform: SharePlatform, payload: SharePayload) {
        let notificationStore = self.notificationStore
        actionCoordinator.start(
            platform: platform,
            payload: payload,
            copySuccessfulTitle: localeStore.t("copy_successful"),
            failedToOpenLinkTitle: localeStore.t("failed_to_open_link"),
            failedToOpenEmailTitle: localeStore.t("failed_to_open_email_client"),
            notify: { title, message, type in
                notificationStore.pushLocal(
                    title: title,
                    message: message,
                    messageType: type
                )
            }
        )
    }
}

private struct SharePlatformItemView: View {
    let platform: SharePlatform
    let action: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isHovered = false

    var body: some View {
        Button(action: action) {
            VStack(spacing: 0) {
                ZStack {
                    RoundedRectangle(
                        cornerRadius: CrossPasteUISize.medium,
                        style: .continuous
                    )
                    .fill(Color(argb: platform.badgeBackgroundARGB))
                    .frame(
                        width: CrossPasteUISize.huge,
                        height: CrossPasteUISize.huge
                    )

                    if let tintARGB = platform.iconTintARGB {
                        CrossPasteIconView(platform.icon, size: CrossPasteUISize.xxLarge)
                            .foregroundStyle(Color(argb: tintARGB))
                    } else {
                        CrossPasteIconView(platform.icon, size: CrossPasteUISize.xxLarge)
                    }
                }

                Spacer()
                    .frame(height: CrossPasteUISize.tiny)

                Text(platform.platformName)
                    .font(theme.font(size: 12, weight: .medium))
                    .foregroundStyle(theme.sectionTitleColor)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }
            .padding(.vertical, CrossPasteUISize.tiny)
            .frame(maxWidth: .infinity)
            .background(
                RoundedRectangle(
                    cornerRadius: CrossPasteUISize.small2X,
                    style: .continuous
                )
                .fill(isHovered ? theme.onSurface.opacity(0.06) : Color.clear)
            )
            .contentShape(
                RoundedRectangle(
                    cornerRadius: CrossPasteUISize.small2X,
                    style: .continuous
                )
            )
        }
        .buttonStyle(SharePlatformButtonStyle())
        .accessibilityLabel(platform.platformName)
        .onHover { hovered in
            withAnimation(.easeInOut(duration: 0.12)) {
                isHovered = hovered
            }
        }
    }
}

private struct SharePlatformButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .scaleEffect(configuration.isPressed ? 0.96 : 1.0)
            .animation(.easeOut(duration: 0.1), value: configuration.isPressed)
    }
}
