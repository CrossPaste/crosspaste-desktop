import AppKit
import CoreImage
import CoreImage.CIFilterBuiltins
import CrossPasteFFI
import Foundation
import SwiftUI

/// Exact metrics matching Kotlin `TokenView.kt` and `DesktopAppSize.kt`.
public enum TokenViewMetrics {
    /// Kotlin `DesktopAppSize.tokenViewWidth = 320.dp`.
    public static let cardWidth: CGFloat = 320
    /// Kotlin `MaterialTheme.shapes.large = 16.dp`.
    public static let cardCornerRadius: CGFloat = 16
    /// Kotlin `TokenDisplayBox`: `xxxLarge = 36.dp`, `xxxxLarge = 48.dp`.
    public static let digitBoxWidth: CGFloat = CrossPasteUISize.xxxLarge
    public static let digitBoxHeight: CGFloat = CrossPasteUISize.xxxxLarge
    /// Kotlin `MaterialTheme.shapes.medium = 12.dp`.
    public static let digitBoxCornerRadius: CGFloat = 12
    /// Kotlin `Arrangement.spacedBy(small)` (`14.dp`).
    public static let digitBoxSpacing: CGFloat = CrossPasteUISize.small
    /// Kotlin `LinearProgressIndicator`: `fillMaxWidth(0.9f).height(tiny2X)` (`6.dp`).
    public static let progressBarWidthRatio: CGFloat = 0.9
    public static let progressBarHeight: CGFloat = CrossPasteUISize.tiny2X
    /// Top inset below the macOS 28pt `fullSizeContentView` titlebar drag strip so the card's
    /// top-trailing close button is never intercepted by AppKit window dragging.
    public static let topTitlebarOffset: CGFloat = 36
    /// Padding around scrollable multi-card stacks so drop shadows fade completely without clipping.
    public static let shadowBleedingPadding: CGFloat = 28
}

// MARK: - Token Popup Overlay (`TokenView.kt` + `PairingV3TokenCards.kt` 1:1 parity)

private struct TokenCardStackHeightKey: PreferenceKey {
    static var defaultValue: CGFloat = 0
    static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) {
        value = max(value, nextValue())
    }
}

/// Top-centered floating stack of incoming Pairing v3 acceptor PIN cards inside the Main Window.
public struct TokenPopupOverlay: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var devicesStore: DevicesStore

    @Environment(\.crossPasteTheme) private var theme
    @State private var measuredStackHeight: CGFloat = 0

    public init(localeStore: LocaleStore, devicesStore: DevicesStore) {
        self.localeStore = localeStore
        self.devicesStore = devicesStore
    }

    private var visibleSessions: [PairingSessionViewModel] {
        PairingTokenCardLogic.visibleTokenCardSessions(from: devicesStore.snapshot.pairingSessions)
    }

    private var cardStack: some View {
        VStack(spacing: CrossPasteUISize.tiny) {
            ForEach(visibleSessions, id: \.sessionId) { session in
                PairingV3SessionTokenCard(
                    localeStore: localeStore,
                    session: session
                ) {
                    Task {
                        if session.state.isTerminal {
                            _ = await devicesStore.pairingV3Dismiss(sessionId: session.sessionId)
                        } else {
                            _ = await devicesStore.pairingV3Reject(sessionId: session.sessionId)
                        }
                    }
                }
                .transition(.move(edge: .top).combined(with: .opacity))
            }
        }
    }

    public var body: some View {
        Group {
            if visibleSessions.count == 1 {
                // Single card (common case): render directly without a ScrollView so drop shadows
                // feather naturally with zero rectangular viewport clipping.
                cardStack
                    .padding(.top, TokenViewMetrics.topTitlebarOffset + CrossPasteUISize.tiny)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
                    .transition(.opacity)
            } else if visibleSessions.count > 1 {
                GeometryReader { proxy in
                    let shadowPad = TokenViewMetrics.shadowBleedingPadding
                    let topPadding = max(0, TokenViewMetrics.topTitlebarOffset + CrossPasteUISize.tiny - shadowPad)
                    let maxStackHeight = max(
                        220,
                        proxy.size.height - topPadding - CrossPasteUISize.tiny
                    )
                    let viewportHeight = measuredStackHeight > 0
                        ? min(measuredStackHeight, maxStackHeight)
                        : maxStackHeight
                    ScrollView(.vertical, showsIndicators: false) {
                        cardStack
                            .padding(shadowPad)
                            .background(
                                GeometryReader { contentGeo in
                                    Color.clear.preference(
                                        key: TokenCardStackHeightKey.self,
                                        value: contentGeo.size.height
                                    )
                                }
                            )
                    }
                    .onPreferenceChange(TokenCardStackHeightKey.self) { height in
                        if abs(height - measuredStackHeight) > 0.5 {
                            measuredStackHeight = height
                        }
                    }
                    .frame(
                        width: TokenViewMetrics.cardWidth + shadowPad * 2,
                        height: viewportHeight,
                        alignment: .top
                    )
                    .padding(.top, topPadding)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
                }
                .transition(.opacity)
            }
        }
        .animation(.easeInOut(duration: 0.2), value: visibleSessions.map(\.sessionId))
        .onChange(of: visibleSessions.count) { _, count in
            if count <= 1 {
                measuredStackHeight = 0
            }
        }
        .allowsHitTesting(!visibleSessions.isEmpty)
        .zIndex(70)
    }
}

/// Renders one Pairing v3 acceptor session card (1:1 port of Kotlin `PairingV3SessionTokenCard`).
struct PairingV3SessionTokenCard: View {
    @ObservedObject var localeStore: LocaleStore
    let session: PairingSessionViewModel
    let onClose: () -> Void

    @Environment(\.crossPasteTheme) private var theme

    private var hasVisiblePin: Bool {
        session.state == .pinAvailable && session.pin != nil
    }

    private var displayName: String {
        let trimmed = session.peerDisplayName.trimmingCharacters(in: .whitespacesAndNewlines)
        let raw = trimmed.isEmpty ? session.peerAppInstanceId : trimmed
        return raw
            .components(separatedBy: .newlines)
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .filter { !$0.isEmpty }
            .joined(separator: " ")
    }

    private var requestingDeviceText: String? {
        guard !displayName.isEmpty else { return nil }
        // Isolate arbitrary LTR/RTL peer names and neutralize unclosed bidi overrides.
        let isolatedDevice = "\u{2068}\(displayName)\u{2069}"
        return localeStore.t(
            "pairing_v3_requesting_device",
            ["device": isolatedDevice]
        )
    }

    private var fingerprintText: String? {
        guard !session.peerKeyFingerprintDisplay.isEmpty else { return nil }
        // Isolate hex/alphanumeric fingerprint tokens left-to-right inside RTL locales (e.g. Persian).
        let isolatedFingerprint = "\u{2066}\(session.peerKeyFingerprintDisplay)\u{2069}"
        return localeStore.t(
            "pairing_v3_key_fingerprint",
            ["fingerprint": isolatedFingerprint]
        )
    }

    private var closeHelpText: String {
        localeStore.t(session.state.isTerminal ? "pairing_v3_dismiss" : "pairing_v3_reject")
    }

    private var statusColor: Color {
        switch session.state {
        case .trusted:
            return theme.primary
        case .rejected, .cancelled, .expired, .failed:
            return theme.error
        case .intentReceived, .pinAvailable, .pakeNegotiating, .peerConfirmed, .committing:
            return theme.onSurfaceVariant
        }
    }

    var body: some View {
        if hasVisiblePin {
            TimelineView(.periodic(from: .now, by: 0.25)) { timeline in
                let nowMillis = Int64((timeline.date.timeIntervalSince1970 * 1000.0).rounded())
                let secondsRemaining = PairingTokenCardLogic.secondsUntil(
                    expiresAt: session.pinExpiresAt,
                    nowEpochMillis: nowMillis
                )
                let progress = PairingTokenCardLogic.pinProgress(secondsRemaining: secondsRemaining)
                let digits = session.pin.map { $0.map(String.init) }
                TokenPopupCard(
                    title: localeStore.t("pairing_code"),
                    token: digits,
                    progress: progress,
                    deviceDisplayName: requestingDeviceText,
                    statusText: fingerprintText,
                    stateText: localeStore.t("pairing_v3_expires_in", ["seconds": String(secondsRemaining)]),
                    stateColor: statusColor,
                    closeHelpText: closeHelpText,
                    onClose: onClose
                )
            }
        } else {
            TokenPopupCard(
                title: localeStore.t("pairing_code"),
                token: nil,
                progress: 0,
                deviceDisplayName: requestingDeviceText,
                statusText: fingerprintText,
                stateText: localeStore.t(session.state.copyKey),
                stateColor: statusColor,
                closeHelpText: closeHelpText,
                onClose: onClose
            )
        }
    }
}

/// 1:1 port of Kotlin `TokenPopupCard` + `OTPCodeBox` + `TokenDisplayBox` (`TokenView.kt`).
public struct TokenPopupCard: View {
    public let title: String
    public let token: [String]?
    public let progress: Double
    public var deviceDisplayName: String?
    public var statusText: String?
    public var stateText: String?
    public var stateColor: Color?
    public var closeHelpText: String
    public let onClose: () -> Void

    @Environment(\.crossPasteTheme) private var theme
    @State private var isCloseHovered = false

    public init(
        title: String,
        token: [String]?,
        progress: Double,
        deviceDisplayName: String? = nil,
        statusText: String? = nil,
        stateText: String? = nil,
        stateColor: Color? = nil,
        closeHelpText: String = "Close",
        onClose: @escaping () -> Void
    ) {
        self.title = title
        self.token = token
        self.progress = progress
        self.deviceDisplayName = deviceDisplayName
        self.statusText = statusText
        self.stateText = stateText
        self.stateColor = stateColor
        self.closeHelpText = closeHelpText
        self.onClose = onClose
    }

    public var body: some View {
        let shape = RoundedRectangle(cornerRadius: TokenViewMetrics.cardCornerRadius, style: .continuous)

        VStack(spacing: 0) {
            // Header row: centered title + trailing close button (`TokenView.kt` lines 222-246)
            ZStack {
                Text(title)
                    .font(theme.font(size: 22, weight: .regular))
                    .foregroundStyle(theme.onSurfaceVariant)
                    .lineLimit(1)
                    .padding(.horizontal, 36)

                HStack {
                    Spacer()
                    Button(action: onClose) {
                        CrossPasteIconView(.close, size: CrossPasteUISize.medium)
                            .foregroundStyle(isCloseHovered ? theme.onSurface : theme.onSurfaceVariant)
                            .frame(width: 32, height: 32)
                            .background(
                                Circle()
                                    .fill(isCloseHovered ? theme.onSurface.opacity(0.08) : Color.clear)
                            )
                            .contentShape(Circle())
                    }
                    .buttonStyle(.plain)
                    .help(closeHelpText)
                    .accessibilityLabel(closeHelpText)
                    .onHover { hovered in
                        withAnimation(.easeInOut(duration: 0.12)) {
                            isCloseHovered = hovered
                        }
                    }
                }
            }
            .padding(.top, CrossPasteUISize.small)
            .padding(.leading, CrossPasteUISize.small2X)
            .padding(.trailing, CrossPasteUISize.tiny)

            if let deviceDisplayName, !deviceDisplayName.isEmpty {
                Text(deviceDisplayName)
                    .font(theme.font(size: 14, weight: .medium))
                    .foregroundStyle(theme.onSurface)
                    .multilineTextAlignment(.center)
                    .lineLimit(2)
                    .truncationMode(.tail)
                    .padding(.horizontal, CrossPasteUISize.small2X)
                    .padding(.top, 4)
            }

            if let statusText, !statusText.isEmpty {
                Text(statusText)
                    .font(theme.font(size: 12, weight: .regular))
                    .foregroundStyle(theme.onSurfaceVariant)
                    .multilineTextAlignment(.center)
                    .padding(.horizontal, CrossPasteUISize.small2X)
                    .padding(.top, 2)
            }

            if let stateText, !stateText.isEmpty {
                Text(stateText)
                    .font(theme.font(size: 12, weight: .regular))
                    .foregroundStyle(stateColor ?? theme.onSurfaceVariant)
                    .multilineTextAlignment(.center)
                    .padding(.horizontal, CrossPasteUISize.small2X)
                    .padding(.top, 2)
            }

            if let token {
                OTPCodeBox(token: token, progress: progress)
            }
        }
        .padding(.bottom, CrossPasteUISize.small2X)
        .frame(width: TokenViewMetrics.cardWidth)
        .background(
            shape
                .fill(theme.surfaceContainer)
                .shadow(
                    color: Color.black.opacity(theme.isDark ? 0.45 : 0.14),
                    radius: 12,
                    x: 0,
                    y: 4
                )
        )
        .overlay(
            shape.stroke(
                theme.outlineVariant.opacity(theme.isDark ? 0.55 : 0.35),
                lineWidth: 1
            )
        )
    }
}

private struct OTPCodeBox: View {
    let token: [String]
    let progress: Double

    @Environment(\.crossPasteTheme) private var theme

    private var clampedProgress: CGFloat {
        CGFloat(min(1.0, max(0.0, progress)))
    }

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: TokenViewMetrics.digitBoxSpacing) {
                ForEach(Array(token.enumerated()), id: \.offset) { _, char in
                    TokenDisplayBox(char: char)
                }
            }
            // Keep 6-digit PIN order strictly left-to-right even under RTL locales (e.g. Persian).
            .environment(\.layoutDirection, .leftToRight)
            .padding(.vertical, CrossPasteUISize.small2X)

            Spacer()
                .frame(height: CrossPasteUISize.small)

            // Linear progress bar (`fillMaxWidth(0.9f).height(6.dp)`)
            GeometryReader { geo in
                let barWidth = geo.size.width * TokenViewMetrics.progressBarWidthRatio
                ZStack(alignment: .leading) {
                    Capsule()
                        .fill(theme.surfaceVariant)
                        .frame(width: barWidth, height: TokenViewMetrics.progressBarHeight)

                    Capsule()
                        .fill(theme.primary)
                        .frame(
                            width: barWidth * clampedProgress,
                            height: TokenViewMetrics.progressBarHeight
                        )
                        .animation(.linear(duration: 0.25), value: clampedProgress)
                }
                .frame(maxWidth: .infinity, alignment: .center)
            }
            .frame(height: TokenViewMetrics.progressBarHeight)
        }
        .padding(.horizontal, CrossPasteUISize.small2X)
    }
}

private struct TokenDisplayBox: View {
    let char: String

    @Environment(\.crossPasteTheme) private var theme

    var body: some View {
        let shape = RoundedRectangle(
            cornerRadius: TokenViewMetrics.digitBoxCornerRadius,
            style: .continuous
        )
        Text(char)
            .font(.system(size: 28, weight: .regular, design: .monospaced))
            .foregroundStyle(theme.primary)
            .frame(
                width: TokenViewMetrics.digitBoxWidth,
                height: TokenViewMetrics.digitBoxHeight
            )
            .background(theme.surfaceContainerHighest)
            .clipShape(shape)
            .overlay(
                shape.stroke(
                    theme.primary.opacity(0.5),
                    lineWidth: CrossPasteUISize.tiny5X
                )
            )
    }
}

// MARK: - Pairing Code Sidebar Screen (`PairingCodeContentView.kt` 1:1 parity)

/// Exact sizing and countdown helpers matching Kotlin `PairingCodeContentView.kt` and `DesktopQRCodeImage.kt`.
public enum PairingCodeMetrics {
    /// Fixed bitmap resolution matching Kotlin `val qrBitmapSize = 512`.
    public static let qrBitmapSize: Int = 512
    /// ZXing `QRCodeWriter` default quiet zone (4 modules per side).
    public static let qrQuietZoneModules: Int = 4
    /// QR display size bounds matching Kotlin `(maxWidth * 0.65f).coerceIn(120.dp, 320.dp)`.
    public static let qrWidthRatio: CGFloat = 0.65
    public static let qrMinDisplaySize: CGFloat = 120
    public static let qrMaxDisplaySize: CGFloat = 320
    /// Default QR token lifetime in seconds matching Kotlin `AppTokenService` (`100 * 300ms = 30s`).
    public static let qrLifetimeSeconds: Int64 = 30

    public static func qrDisplaySize(forAvailableWidth availableWidth: CGFloat) -> CGFloat {
        CGFloat(CrossPasteFFI.pairingQrDisplaySize(availableWidth: Double(availableWidth)))
    }

    /// Whole seconds remaining before the current QR payload expires, clamped to `0...30`.
    /// Returns `30` while loading (`expiresAt <= 0`) so the countdown never flashes `0`.
    public static func qrSecondsRemaining(expiresAt: Int64, nowEpochMillis: Int64) -> Int64 {
        CrossPasteFFI.pairingQrSecondsRemaining(
            expiresAtMs: expiresAt,
            nowEpochMs: nowEpochMillis
        )
    }
}

/// Renders a crisp, pixel-aligned QR code bitmap matching Kotlin `DesktopQRCodeImage.kt`
/// (512x512 RGB with ZXing's 4-module quiet zone and pure white background, no antialiasing).
public enum PairingQRCodeRenderer {
    private static let context = CIContext(options: [.useSoftwareRenderer: false])

    public static func render(
        payload: String,
        pixelSize: Int = PairingCodeMetrics.qrBitmapSize
    ) -> NSImage? {
        guard !payload.isEmpty, pixelSize > 0, let data = payload.data(using: .utf8) else {
            return nil
        }

        let filter = CIFilter.qrCodeGenerator()
        filter.message = data
        // Matches ZXing `QRCodeWriter.encode` default (`ErrorCorrectionLevel.L`).
        filter.correctionLevel = "L"

        guard let outputImage = filter.outputImage else { return nil }
        let extent = outputImage.extent.integral
        guard extent.width > 0, extent.height > 0,
              let rawCGImage = context.createCGImage(outputImage, from: extent)
        else {
            return nil
        }

        let inputWidth = Int(extent.width)
        let inputHeight = Int(extent.height)
        let quietZone = PairingCodeMetrics.qrQuietZoneModules
        let qrWidth = inputWidth + quietZone * 2
        let qrHeight = inputHeight + quietZone * 2
        let multiple = max(1, min(pixelSize / qrWidth, pixelSize / qrHeight))
        let drawWidth = inputWidth * multiple
        let drawHeight = inputHeight * multiple
        let leftPadding = (pixelSize - drawWidth) / 2
        let bottomPadding = (pixelSize - drawHeight) / 2

        let colorSpace = CGColorSpaceCreateDeviceRGB()
        guard let cgContext = CGContext(
            data: nil,
            width: pixelSize,
            height: pixelSize,
            bitsPerComponent: 8,
            bytesPerRow: 0,
            space: colorSpace,
            bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue
        ) else {
            return nil
        }

        cgContext.setFillColor(CGColor(red: 1, green: 1, blue: 1, alpha: 1))
        cgContext.fill(CGRect(x: 0, y: 0, width: pixelSize, height: pixelSize))
        cgContext.interpolationQuality = .none
        cgContext.setShouldAntialias(false)
        cgContext.draw(
            rawCGImage,
            in: CGRect(x: leftPadding, y: bottomPadding, width: drawWidth, height: drawHeight)
        )

        guard let finalImage = cgContext.makeImage() else { return nil }
        return NSImage(cgImage: finalImage, size: NSSize(width: pixelSize, height: pixelSize))
    }
}

private struct QRCodeLoadingSpinner: View {
    let containerSize: CGFloat

    @Environment(\.crossPasteTheme) private var theme
    @State private var rotationDegrees: Double = 0

    var body: some View {
        let iconSize = min(48, max(28, containerSize * 0.22))
        CrossPasteIconView(.autorenew, size: iconSize)
            .foregroundStyle(theme.primary)
            .rotationEffect(.degrees(rotationDegrees))
            .frame(width: containerSize, height: containerSize)
            .onAppear {
                rotationDegrees = 0
                withAnimation(.linear(duration: 1.0).repeatForever(autoreverses: false)) {
                    rotationDegrees = 360
                }
            }
    }
}

/// 1:1 macOS implementation of Kotlin `PairingCodeContentView.kt`:
/// - Displays the live 30-second rotating QR pairing code (`QRCodeGenerator.encodeSyncInfo`)
/// - Arms and renews the local Pairing v3 acceptance window while visible via a local gesture
/// - Exposes the `allow_remote_show_pairing_code` switch matching `SettingListSwitchItem`.
public struct PairingCodePageView: View {
    @ObservedObject public var localeStore: LocaleStore
    @ObservedObject public var settingsStore: SettingsStore
    @ObservedObject public var devicesStore: DevicesStore
    public var isWindowVisible: Bool
    public var isWindowMiniaturized: Bool
    public var allowLocalPairingAcceptance: Bool

    @Environment(\.crossPasteTheme) private var theme
    @State private var cachedQrPayload: String?
    @State private var cachedQrImage: NSImage?
    @State private var isRemoteToggleHovered = false

    public init(
        localeStore: LocaleStore,
        settingsStore: SettingsStore,
        devicesStore: DevicesStore,
        isWindowVisible: Bool = true,
        isWindowMiniaturized: Bool = false,
        allowLocalPairingAcceptance: Bool = true
    ) {
        self.localeStore = localeStore
        self.settingsStore = settingsStore
        self.devicesStore = devicesStore
        self.isWindowVisible = isWindowVisible
        self.isWindowMiniaturized = isWindowMiniaturized
        self.allowLocalPairingAcceptance = allowLocalPairingAcceptance
    }

    private var shouldActivateLocalAcceptance: Bool {
        isWindowVisible && allowLocalPairingAcceptance
    }

    private var shouldActivatePairingQr: Bool {
        isWindowVisible && !isWindowMiniaturized
    }

    private func refreshRenderedQrImage(for payload: String?) {
        guard payload != cachedQrPayload else { return }
        cachedQrPayload = payload
        if let payload, !payload.isEmpty {
            cachedQrImage = PairingQRCodeRenderer.render(payload: payload)
        } else {
            cachedQrImage = nil
        }
    }

    public var body: some View {
        let snapshot = devicesStore.snapshot
        let isLocked = snapshot.acceptanceLocked
        let cardShape = RoundedRectangle(cornerRadius: CrossPasteUISize.xLarge, style: .continuous)
        let qrBoxShape = RoundedRectangle(cornerRadius: CrossPasteUISize.xLarge, style: .continuous)

        GeometryReader { proxy in
            let qrDisplaySize = PairingCodeMetrics.qrDisplaySize(forAvailableWidth: proxy.size.width)

            MainWindowScrollView {
                VStack(spacing: 0) {
                    // Top QR scanner icon badge (`xxxxLarge` 48x48, `mediumRoundedCornerShape` 16pt)
                    ZStack {
                        RoundedRectangle(cornerRadius: CrossPasteUISize.medium, style: .continuous)
                            .fill(theme.primaryContainer)
                            .frame(width: CrossPasteUISize.xxxxLarge, height: CrossPasteUISize.xxxxLarge)

                        CrossPasteIconView(.qrCodeScanner, size: CrossPasteUISize.xxLarge)
                            .foregroundStyle(theme.onPrimaryContainer)
                    }

                    Spacer().frame(height: CrossPasteUISize.medium)

                    // Conditional Pairing v3 acceptance-window lock banner
                    if isLocked {
                        Text(localeStore.t("pairing_v3_window_locked"))
                            .font(theme.font(size: 12, weight: .regular))
                            .foregroundStyle(theme.onErrorContainer)
                            .multilineTextAlignment(.center)
                            .padding(.horizontal, CrossPasteUISize.medium)
                            .padding(.vertical, CrossPasteUISize.small2X)
                            .background(theme.errorContainer)
                            .clipShape(RoundedRectangle(cornerRadius: CrossPasteUISize.medium, style: .continuous))

                        Spacer().frame(height: CrossPasteUISize.medium)
                    }

                    // Title (`headlineSmall` 24pt Bold)
                    Text(localeStore.t("qr_scan_title"))
                        .font(theme.font(size: 24, weight: .bold))
                        .foregroundStyle(theme.onSurface)
                        .multilineTextAlignment(.center)

                    Spacer().frame(height: CrossPasteUISize.tiny)

                    // Subtitle (`bodySmall` 12pt)
                    Text(localeStore.t("qr_scan_instruction"))
                        .font(theme.font(size: 12, weight: .regular))
                        .foregroundStyle(theme.onSurfaceVariant)
                        .multilineTextAlignment(.center)

                    Spacer().frame(height: CrossPasteUISize.medium)

                    // Elevated white QR card (`xLargeRoundedCornerShape` 24pt, soft shadow)
                    ZStack {
                        if let qrImage = cachedQrImage {
                            Image(nsImage: qrImage)
                                .interpolation(.none)
                                .resizable()
                                .aspectRatio(contentMode: .fit)
                                .frame(width: qrDisplaySize, height: qrDisplaySize)
                                .clipShape(qrBoxShape)
                                .accessibilityLabel(localeStore.t("qr_scan_title"))
                        } else {
                            QRCodeLoadingSpinner(containerSize: qrDisplaySize)
                        }
                    }
                    .frame(width: qrDisplaySize, height: qrDisplaySize)
                    .background(
                        qrBoxShape
                            .fill(Color.white)
                            .shadow(
                                color: Color.black.opacity(theme.isDark ? 0.35 : 0.14),
                                radius: 6,
                                x: 0,
                                y: 2
                            )
                    )

                    Spacer().frame(height: CrossPasteUISize.medium)

                    // Security protection row (`verified_user` 16pt + `labelSmall`)
                    HStack(spacing: CrossPasteUISize.tiny3X) {
                        CrossPasteIconView(.verifiedUser, size: CrossPasteUISize.medium)
                            .foregroundStyle(theme.successColor)
                        Text(localeStore.t("qr_security_protection"))
                            .font(theme.font(size: 11, weight: .medium))
                            .foregroundStyle(theme.onSurfaceVariant)
                    }

                    Spacer().frame(height: CrossPasteUISize.tiny)

                    // Live 30s expiry countdown (`labelSmall`, `letterSpacing = 0.5.sp`, `outline`)
                    TimelineView(.periodic(from: .now, by: 0.25)) { timeline in
                        let nowMillis = Int64((timeline.date.timeIntervalSince1970 * 1000.0).rounded())
                        let secondsRemaining = PairingCodeMetrics.qrSecondsRemaining(
                            expiresAt: devicesStore.snapshot.qrCodeExpiresAt,
                            nowEpochMillis: nowMillis
                        )
                        Text(
                            localeStore.t(
                                "qr_expiry_info",
                                ["seconds": String(secondsRemaining)]
                            )
                        )
                        .font(theme.font(size: 11, weight: .medium).monospacedDigit())
                        .tracking(0.5)
                        .foregroundStyle(theme.outline)
                    }

                    Spacer().frame(height: CrossPasteUISize.medium)

                    // `SettingListSwitchItem` (`allow_remote_show_pairing_code`, transparent container, minHeight 60pt)
                    HStack(spacing: CrossPasteUISize.medium) {
                        Text(localeStore.t("allow_remote_show_pairing_code"))
                            .font(theme.font(size: 14, weight: .regular))
                            .foregroundStyle(theme.onSurface)
                            .lineLimit(1)
                            .truncationMode(.tail)
                        Spacer(minLength: CrossPasteUISize.tiny)
                        Toggle(
                            "",
                            isOn: Binding(
                                get: { settingsStore.snapshot.enableRemoteShowPairingCode },
                                set: { next in
                                    settingsStore.update(SettingsPatch(enableRemoteShowPairingCode: next))
                                }
                            )
                        )
                        .toggleStyle(.switch)
                        .labelsHidden()
                    }
                    .padding(.horizontal, CrossPasteUISize.medium)
                    .padding(.vertical, 12)
                    .frame(minHeight: CrossPasteUISize.settingRowMinHeight)
                    .background(
                        RoundedRectangle(cornerRadius: CrossPasteUISize.small2X, style: .continuous)
                            .fill(isRemoteToggleHovered ? theme.onSurface.opacity(0.04) : Color.clear)
                    )
                    .contentShape(Rectangle())
                    .onTapGesture {
                        let next = !settingsStore.snapshot.enableRemoteShowPairingCode
                        settingsStore.update(SettingsPatch(enableRemoteShowPairingCode: next))
                    }
                    .onHover { hovered in
                        isRemoteToggleHovered = hovered
                    }

                    Spacer().frame(height: CrossPasteUISize.tiny)
                }
                .padding(.horizontal, CrossPasteUISize.xxLarge)
                .padding(.vertical, CrossPasteUISize.tiny)
                .frame(width: proxy.size.width)
                .frame(minHeight: proxy.size.height, alignment: .center)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(theme.sectionCardBackground)
        .clipShape(cardShape)
        .padding(.horizontal, CrossPasteUISize.medium)
        .padding(.bottom, CrossPasteUISize.medium)
        // Mirrors Kotlin `PairingV3AcceptanceWindowEffect` + `DisposableEffect(appTokenApi.startRefresh)`:
        // - Local Pairing v3 acceptance opens only on local user gesture and closes on hide/leave.
        // - QR bearer token rotation starts whenever the page is visible and stops on hide/leave.
        .onAppear {
            devicesStore.setLocalPairingAcceptanceActive(shouldActivateLocalAcceptance)
            devicesStore.setPairingQrActive(shouldActivatePairingQr)
            refreshRenderedQrImage(for: devicesStore.snapshot.qrCodePayload)
        }
        .onChange(of: shouldActivateLocalAcceptance) { _, active in
            devicesStore.setLocalPairingAcceptanceActive(active)
        }
        .onChange(of: shouldActivatePairingQr) { _, active in
            devicesStore.setPairingQrActive(active)
        }
        .onChange(of: devicesStore.snapshot.qrCodePayload) { _, payload in
            refreshRenderedQrImage(for: payload)
        }
        .onDisappear {
            devicesStore.setLocalPairingAcceptanceActive(false)
            devicesStore.setPairingQrActive(false)
        }
    }
}
