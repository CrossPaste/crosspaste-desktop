import AppKit
import CrossPasteFFI
import Foundation
import SwiftUI
import XCTest

@testable import CrossPasteCore

@MainActor
final class ShareRouteTests: XCTestCase {
    func testPlatformCatalogMatchesKotlinOrderStylingAndGrid() {
        XCTAssertEqual(
            SharePlatform.allCases,
            [.x, .weibo, .facebook, .reddit, .linkedIn, .telegram, .mail, .clipboard]
        )
        XCTAssertEqual(
            SharePlatform.allCases.map(\.platformName),
            ["X", "Weibo", "Facebook", "Reddit", "LinkedIn", "Telegram", "Mail", "Clipboard"]
        )

        let rows = ShareService.platformRows()
        XCTAssertEqual(rows.count, 2)
        XCTAssertEqual(rows[0], [.x, .weibo, .facebook, .reddit])
        XCTAssertEqual(rows[1], [.linkedIn, .telegram, .mail, .clipboard])

        // Monochrome platforms supply explicit brand/neutral tint colors; multicolor SVGs keep nil.
        XCTAssertEqual(SharePlatform.x.iconTintARGB, 0xFF000000)
        XCTAssertEqual(SharePlatform.mail.iconTintARGB, 0xFF4285F4)
        XCTAssertEqual(SharePlatform.clipboard.iconTintARGB, 0xFF5F6368)
        for multicolorPlatform in [SharePlatform.weibo, .facebook, .reddit, .linkedIn, .telegram] {
            XCTAssertNil(multicolorPlatform.iconTintARGB)
        }

        // Every platform icon renders cleanly at the 32 pt tile glyph size.
        for platform in SharePlatform.allCases {
            let tint = platform.iconTintARGB.map { NSColor(argb: $0) }
            XCTAssertNotNil(
                platform.icon.nsImage(size: CrossPasteUISize.xxLarge, tintColor: tint),
                "Expected valid icon image for \(platform.platformName)"
            )
        }
    }

    func testDownloadURLAndLocalizedSharePayload() throws {
        XCTAssertEqual(
            CrossPasteWebURLBuilder.downloadURL(localeCode: "zh")?.absoluteString,
            "https://crosspaste.com/download"
        )
        XCTAssertEqual(
            CrossPasteWebURLBuilder.downloadURL(localeCode: "ja")?.absoluteString,
            "https://crosspaste.com/ja/download"
        )
        XCTAssertEqual(
            CrossPasteWebURLBuilder.downloadURL(localeCode: "es")?.absoluteString,
            "https://crosspaste.com/es/download"
        )
        XCTAssertEqual(
            CrossPasteWebURLBuilder.downloadURL(localeCode: "en")?.absoluteString,
            "https://crosspaste.com/en/download"
        )
        XCTAssertEqual(
            CrossPasteWebURLBuilder.downloadURL(localeCode: "zh-Hant")?.absoluteString,
            "https://crosspaste.com/en/download"
        )

        let localeStore = LocaleStore()
        try localeStore.setLocale("en")
        let enPayload = ShareService.payload(localeStore: localeStore)
        XCTAssertEqual(enPayload.shareURL, "https://crosspaste.com/en/download")
        XCTAssertEqual(enPayload.title, localeStore.t("share_title"))
        XCTAssertEqual(enPayload.content, localeStore.t("share_content"))
        XCTAssertEqual(enPayload.shareText, "\(enPayload.content)\nhttps://crosspaste.com/en/download")

        try localeStore.setLocale("zh")
        let zhPayload = ShareService.payload(localeStore: localeStore)
        XCTAssertEqual(zhPayload.shareURL, "https://crosspaste.com/download")
        XCTAssertEqual(zhPayload.shareText, "\(zhPayload.content)\nhttps://crosspaste.com/download")
    }

    func testEncodeQueryValueEscapesDelimitersAndUnicode() {
        let raw = "Try CrossPaste 🚀 & share? a=1+2#top\n中文 -._~"
        let encoded = ShareService.encodeQueryValue(raw)

        XCTAssertFalse(encoded.contains(" "))
        XCTAssertFalse(encoded.contains("&"))
        XCTAssertFalse(encoded.contains("="))
        XCTAssertFalse(encoded.contains("+"))
        XCTAssertFalse(encoded.contains("?"))
        XCTAssertFalse(encoded.contains("#"))
        XCTAssertFalse(encoded.contains("\n"))
        XCTAssertFalse(encoded.contains("中"))
        XCTAssertTrue(encoded.contains("-._~"))
        XCTAssertEqual(encoded.removingPercentEncoding, raw)
    }

    func testShareURLsForAllPlatforms() throws {
        let payload = SharePayload(
            title: "Try CrossPaste 🚀 & More",
            content: "Line 1 & Line 2",
            shareURL: "https://crosspaste.com/en/download"
        )

        let xURL = try XCTUnwrap(ShareService.shareURL(for: .x, payload: payload))
        XCTAssertEqual(xURL.host, "x.com")
        XCTAssertEqual(xURL.path, "/intent/post")
        XCTAssertEqual(queryItem("text", in: xURL), payload.shareText)

        let weiboURL = try XCTUnwrap(ShareService.shareURL(for: .weibo, payload: payload))
        XCTAssertEqual(weiboURL.host, "service.weibo.com")
        XCTAssertEqual(weiboURL.path, "/share/share.php")
        XCTAssertEqual(queryItem("title", in: weiboURL), payload.shareText)

        let facebookURL = try XCTUnwrap(ShareService.shareURL(for: .facebook, payload: payload))
        XCTAssertEqual(facebookURL.host, "www.facebook.com")
        XCTAssertEqual(facebookURL.path, "/sharer/sharer.php")
        XCTAssertEqual(queryItem("u", in: facebookURL), payload.shareURL)

        let redditURL = try XCTUnwrap(ShareService.shareURL(for: .reddit, payload: payload))
        XCTAssertEqual(redditURL.host, "www.reddit.com")
        XCTAssertEqual(redditURL.path, "/submit")
        XCTAssertEqual(queryItem("title", in: redditURL), payload.title)
        XCTAssertEqual(queryItem("url", in: redditURL), payload.shareURL)

        let linkedInURL = try XCTUnwrap(ShareService.shareURL(for: .linkedIn, payload: payload))
        XCTAssertEqual(linkedInURL.host, "www.linkedin.com")
        XCTAssertTrue(
            linkedInURL.absoluteString.hasPrefix(
                "https://www.linkedin.com/sharing/share-offsite/?mini=true&url="
            )
        )
        XCTAssertEqual(queryItem("mini", in: linkedInURL), "true")
        XCTAssertEqual(queryItem("url", in: linkedInURL), payload.shareURL)

        let telegramURL = try XCTUnwrap(ShareService.shareURL(for: .telegram, payload: payload))
        XCTAssertEqual(telegramURL.host, "t.me")
        XCTAssertEqual(telegramURL.path, "/share/url")
        XCTAssertEqual(queryItem("url", in: telegramURL), payload.shareURL)
        XCTAssertEqual(queryItem("text", in: telegramURL), payload.content)

        let mailURL = try XCTUnwrap(ShareService.shareURL(for: .mail, payload: payload))
        XCTAssertEqual(mailURL.absoluteString, "mailto:")

        XCTAssertNil(ShareService.shareURL(for: .clipboard, payload: payload))
    }

    func testWriteLocalOnlyTextMarksComCrossPasteOnPrivatePasteboard() {
        let name = NSPasteboard.Name("com.crosspaste.share-test.\(UUID().uuidString)")
        let pasteboard = NSPasteboard(name: name)
        defer { pasteboard.releaseGlobally() }

        let expected = "Share CrossPaste\nhttps://crosspaste.com/download"
        XCTAssertTrue(ShareService.writeLocalOnlyText(expected, to: pasteboard))
        XCTAssertEqual(pasteboard.string(forType: .string), expected)

        let types = pasteboard.pasteboardItems?.first?.types ?? []
        XCTAssertTrue(types.contains(ShareService.localOnlyPasteboardType))
    }

    func testPerformActionDirectOpenPlatformsAndFailureToast() async {
        let payload = SharePayload(
            title: "Try CrossPaste",
            content: "Fast clipboard sync",
            shareURL: "https://crosspaste.com/en/download"
        )

        for platform in [SharePlatform.x, .weibo, .reddit, .telegram] {
            var copied: [String] = []
            var notices: [(String, String?, NotificationMessageType)] = []
            var opened: [URL] = []
            var sleeps: [UInt64] = []

            await ShareService.performAction(
                for: platform,
                payload: payload,
                copySuccessfulTitle: "Copied",
                failedToOpenLinkTitle: "Couldn't open link",
                failedToOpenEmailTitle: "Couldn't open email client",
                copyText: { text in
                    copied.append(text)
                    return true
                },
                notify: { title, message, type in
                    notices.append((title, message, type))
                },
                openURL: { url in
                    opened.append(url)
                    return true
                },
                sleep: { ns in
                    sleeps.append(ns)
                }
            )

            XCTAssertTrue(copied.isEmpty, "\(platform) should not write clipboard")
            XCTAssertTrue(notices.isEmpty, "\(platform) should not emit toast on success")
            XCTAssertTrue(sleeps.isEmpty, "\(platform) should open immediately without delay")
            XCTAssertEqual(opened, [ShareService.shareURL(for: platform, payload: payload)!])
        }

        // Open failure reports `failed_to_open_link` with the target URL.
        var failureNotices: [(String, String?, NotificationMessageType)] = []
        await ShareService.performAction(
            for: .x,
            payload: payload,
            copySuccessfulTitle: "Copied",
            failedToOpenLinkTitle: "Couldn't open link",
            failedToOpenEmailTitle: "Couldn't open email client",
            notify: { title, message, type in
                failureNotices.append((title, message, type))
            },
            openURL: { _ in false }
        )

        XCTAssertEqual(failureNotices.count, 1)
        XCTAssertEqual(failureNotices[0].0, "Couldn't open link")
        XCTAssertEqual(
            failureNotices[0].1,
            ShareService.shareURL(for: .x, payload: payload)?.absoluteString
        )
        XCTAssertEqual(failureNotices[0].2, .error)
    }

    func testPerformActionCopyThenDelayedOpenAndClipboardOnly() async {
        let payload = SharePayload(
            title: "Try CrossPaste",
            content: "Fast clipboard sync",
            shareURL: "https://crosspaste.com/en/download"
        )

        for platform in [SharePlatform.facebook, .linkedIn, .mail] {
            var events: [String] = []
            var openedURL: URL?

            await ShareService.performAction(
                for: platform,
                payload: payload,
                copySuccessfulTitle: "Copied",
                failedToOpenLinkTitle: "Couldn't open link",
                failedToOpenEmailTitle: "Couldn't open email client",
                copyText: { text in
                    XCTAssertEqual(text, payload.shareText)
                    events.append("copy")
                    return true
                },
                notify: { title, message, type in
                    events.append("notify:\(title):\(type)")
                    XCTAssertNil(message)
                },
                openURL: { url in
                    openedURL = url
                    events.append("open")
                    return true
                },
                sleep: { ns in
                    XCTAssertEqual(ns, ShareService.copyBeforeOpenDelayNanoseconds)
                    events.append("sleep")
                }
            )

            XCTAssertEqual(events, ["copy", "notify:Copied:success", "sleep", "open"])
            XCTAssertEqual(openedURL, ShareService.shareURL(for: platform, payload: payload))
        }

        // Mail open failure reports `failed_to_open_email_client` without URL body.
        var mailNotices: [(String, String?, NotificationMessageType)] = []
        await ShareService.performAction(
            for: .mail,
            payload: payload,
            copySuccessfulTitle: "Copied",
            failedToOpenLinkTitle: "Couldn't open link",
            failedToOpenEmailTitle: "Couldn't open email client",
            delayNanoseconds: 0,
            copyText: { _ in true },
            notify: { title, message, type in
                mailNotices.append((title, message, type))
            },
            openURL: { _ in false }
        )
        XCTAssertEqual(mailNotices.count, 2)
        XCTAssertEqual(mailNotices[0].0, "Copied")
        XCTAssertEqual(mailNotices[0].2, .success)
        XCTAssertEqual(mailNotices[1].0, "Couldn't open email client")
        XCTAssertNil(mailNotices[1].1)
        XCTAssertEqual(mailNotices[1].2, .error)

        // Clipboard copies and notifies without sleeping or opening a URL.
        var clipboardCopied: [String] = []
        var clipboardNotices: [(String, NotificationMessageType)] = []
        var clipboardOpened = false
        var clipboardSlept = false
        await ShareService.performAction(
            for: .clipboard,
            payload: payload,
            copySuccessfulTitle: "Copied",
            failedToOpenLinkTitle: "Couldn't open link",
            failedToOpenEmailTitle: "Couldn't open email client",
            copyText: { text in
                clipboardCopied.append(text)
                return true
            },
            notify: { title, _, type in
                clipboardNotices.append((title, type))
            },
            openURL: { _ in
                clipboardOpened = true
                return true
            },
            sleep: { _ in
                clipboardSlept = true
            }
        )
        XCTAssertEqual(clipboardCopied, [payload.shareText])
        XCTAssertEqual(clipboardNotices.count, 1)
        XCTAssertEqual(clipboardNotices[0].0, "Copied")
        XCTAssertEqual(clipboardNotices[0].1, .success)
        XCTAssertFalse(clipboardOpened)
        XCTAssertFalse(clipboardSlept)
    }

    func testPerformActionCancellationDuringDelaySkipsOpeningURL() async {
        let payload = SharePayload(
            title: "Try CrossPaste",
            content: "Fast clipboard sync",
            shareURL: "https://crosspaste.com/en/download"
        )

        var opened = false
        await ShareService.performAction(
            for: .facebook,
            payload: payload,
            copySuccessfulTitle: "Copied",
            failedToOpenLinkTitle: "Couldn't open link",
            failedToOpenEmailTitle: "Couldn't open email client",
            copyText: { _ in true },
            notify: { _, _, _ in },
            openURL: { _ in
                opened = true
                return true
            },
            sleep: { _ in
                throw CancellationError()
            }
        )

        XCTAssertFalse(opened)
    }

    func testHidingMainWindowCancelsPendingDelayedShareAction() async {
        let localeStore = LocaleStore()
        let settingsStore = SettingsStore()
        let coordinator = ShareActionCoordinator()
        let controller = MainWindowController(
            localeStore: localeStore,
            settingsStore: settingsStore,
            shareActionCoordinator: coordinator
        )
        defer { controller.hide() }

        controller.show(route: .share)
        XCTAssertTrue(controller.isVisible)

        let payload = SharePayload(
            title: "Try CrossPaste",
            content: "Fast clipboard sync",
            shareURL: "https://crosspaste.com/en/download"
        )
        var opened = false
        var copied = false

        coordinator.start(
            platform: .facebook,
            payload: payload,
            copySuccessfulTitle: "Copied",
            failedToOpenLinkTitle: "Couldn't open link",
            failedToOpenEmailTitle: "Couldn't open email client",
            delayNanoseconds: 150_000_000,
            copyText: { _ in
                copied = true
                return true
            },
            notify: { _, _, _ in },
            openURL: { _ in
                opened = true
                return true
            }
        )

        XCTAssertTrue(coordinator.hasPendingAction)

        // Allow the task to enter the delay after copying, then close/hide the main window
        // while staying on `.share` (mirroring the red close button / `windowShouldClose`).
        try? await Task.sleep(nanoseconds: 25_000_000)
        XCTAssertTrue(copied)
        XCTAssertFalse(opened)

        controller.hide()
        XCTAssertFalse(controller.isVisible)
        XCTAssertEqual(controller.router.currentRoute, .share)
        XCTAssertFalse(coordinator.hasPendingAction)

        // Wait past the original delay to ensure the cancelled action never opens the browser.
        try? await Task.sleep(nanoseconds: 200_000_000)
        XCTAssertFalse(opened)
    }

    func testShareRouteViewHostsCleanlyAtMainWindowContentWidth() {
        let localeStore = LocaleStore()
        let notificationStore = NotificationStore()
        let view = ShareRouteView(
            localeStore: localeStore,
            notificationStore: notificationStore
        )
        .environment(\.crossPasteTheme, .light)

        let hosting = NSHostingView(rootView: view)
        hosting.frame = NSRect(x: 0, y: 0, width: MainWindowMetrics.contentWidth, height: 636)
        hosting.layoutSubtreeIfNeeded()
        XCTAssertEqual(hosting.frame.width, MainWindowMetrics.contentWidth)
    }

    private func queryItem(_ name: String, in url: URL) -> String? {
        URLComponents(url: url, resolvingAgainstBaseURL: false)?
            .queryItems?
            .first(where: { $0.name == name })?
            .value
    }
}
