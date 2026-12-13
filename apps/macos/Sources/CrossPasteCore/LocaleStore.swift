import AppKit
import CrossPasteFFI
import Foundation
import SwiftUI

/// Shared observable localization store backed by the Rust Fluent catalog (`crosspaste-ui-core`).
///
/// Publishes active locale and layout direction (`leftToRight` / `rightToLeft` for Persian `fa`)
/// so SwiftUI views and AppKit menus refresh together whenever the UI language changes.
@MainActor
public final class LocaleStore: ObservableObject {
    @Published public private(set) var snapshot: LocaleSnapshot
    @Published public private(set) var supportedLocales: [LocaleInfo]

    /// Invoked on the main actor whenever the active locale changes, so AppKit menus and relative
    /// timestamps refresh alongside SwiftUI views.
    public var onLocaleChanged: ((LocaleSnapshot) -> Void)?

    private var host: AppHostProtocol?
    private var subscription: LocaleSubscriptionHandle?
    private var listenerBridge: LocaleListenerBridge?

    public init(initialLocale: String = "en") {
        let all = CrossPasteFFI.supportedLocales()
        self.supportedLocales = all
        let matched = all.first(where: { $0.code == initialLocale || $0.legacyCode == initialLocale })
            ?? all.first(where: { $0.code == "en" })
            ?? LocaleInfo(
                code: "en",
                legacyCode: "en",
                displayName: "English",
                layoutDirection: .leftToRight
            )
        self.snapshot = LocaleSnapshot(
            locale: matched.code,
            legacyCode: matched.legacyCode,
            displayName: matched.displayName,
            layoutDirection: matched.layoutDirection,
            revision: 0
        )
    }

    public var swiftUILayoutDirection: SwiftUI.LayoutDirection {
        snapshot.layoutDirection == .rightToLeft ? .rightToLeft : .leftToRight
    }

    public var appKitLayoutDirection: NSUserInterfaceLayoutDirection {
        snapshot.layoutDirection == .rightToLeft ? .rightToLeft : .leftToRight
    }

    public func attach(host: AppHostProtocol) {
        detach()
        self.host = host
        self.supportedLocales = host.supportedLocales()
        applySnapshot(host.currentLocale())

        let bridge = LocaleListenerBridge { [weak self] next in
            self?.applySnapshot(next)
        }
        self.listenerBridge = bridge
        do {
            self.subscription = try host.subscribeLocale(listener: bridge)
        } catch {
            // Host may already be shutting down; retain the last known snapshot.
        }
    }

    public func detach() {
        listenerBridge?.invalidate()
        listenerBridge = nil
        subscription?.cancel()
        subscription = nil
        host = nil
    }

    /// Switches the active locale (persisting to `appConfig.json` when attached to a live host).
    @discardableResult
    public func setLocale(_ code: String) throws -> LocaleSnapshot {
        if let host {
            let next = try host.setLocale(locale: code)
            applySnapshot(next)
            return next
        }
        guard let matched = supportedLocales.first(where: {
            $0.code.caseInsensitiveCompare(code) == .orderedSame
                || $0.legacyCode.caseInsensitiveCompare(code) == .orderedSame
        }) else {
            throw CrossPasteError.InvalidInput(message: "unsupported locale: \(code)")
        }
        let next = LocaleSnapshot(
            locale: matched.code,
            legacyCode: matched.legacyCode,
            displayName: matched.displayName,
            layoutDirection: matched.layoutDirection,
            revision: snapshot.revision + 1
        )
        applySnapshot(next)
        return next
    }

    /// Translates a Fluent message key in the active locale with optional named arguments.
    public func t(_ key: String, _ args: [String: String] = [:]) -> String {
        let ffiArgs = args.map { TextArg(name: $0.key, value: $0.value) }
        if let host {
            return host.translate(key: key, args: ffiArgs)
        }
        return translateForLocale(locale: snapshot.locale, key: key, args: ffiArgs)
    }

    /// Localized label for a clipboard item kind, matching Kotlin's `PasteType` display strings.
    public func pasteKindTitle(for kind: PasteKind) -> String {
        switch kind {
        case .text: return t("text")
        case .html: return t("html")
        case .url: return t("link")
        case .rtf: return t("rtf")
        case .image: return t("image")
        case .file: return t("file")
        case .color: return t("color")
        case .unknown: return t("unknown")
        }
    }

    private func applySnapshot(_ next: LocaleSnapshot) {
        let changed = next.locale != snapshot.locale || next.revision != snapshot.revision
        snapshot = next
        if changed {
            onLocaleChanged?(next)
        }
    }
}
