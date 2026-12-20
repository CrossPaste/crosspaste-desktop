import AppKit
import SwiftUI

/// Non-activating transient HUD toast used to notify the user when Accessibility permission is
/// unavailable and CrossPaste falls back to clipboard-only copy.
@MainActor
public final class FallbackHUD {
    private var panel: NSPanel?
    private var dismissTask: Task<Void, Never>?

    public init() {}

    public func show(message: String, duration: Duration = .seconds(2.8)) {
        dismissTask?.cancel()

        let hudView = HStack(spacing: 8) {
            Image(systemName: "doc.on.clipboard")
                .font(.system(size: 14, weight: .semibold))
                .foregroundStyle(.secondary)
            Text(message)
                .font(.system(size: 13, weight: .medium))
                .lineLimit(2)
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 10)
        .background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .strokeBorder(Color.primary.opacity(0.12), lineWidth: 0.5)
        )

        let hosting = NSHostingView(rootView: hudView)
        hosting.layoutSubtreeIfNeeded()
        let size = hosting.fittingSize

        let hudPanel = panel ?? createPanel()
        hudPanel.contentView = hosting
        hudPanel.setContentSize(size)

        if let screen = NSScreen.main ?? NSScreen.screens.first {
            let frame = screen.visibleFrame
            let x = frame.midX - size.width / 2
            let y = frame.minY + 64
            hudPanel.setFrameOrigin(NSPoint(x: x, y: y))
        }

        hudPanel.alphaValue = 1.0
        hudPanel.orderFrontRegardless()
        panel = hudPanel

        dismissTask = Task { @MainActor [weak self] in
            try? await Task.sleep(for: duration)
            guard !Task.isCancelled else { return }
            self?.panel?.orderOut(nil)
        }
    }

    public func dismiss() {
        dismissTask?.cancel()
        panel?.orderOut(nil)
    }

    private func createPanel() -> NSPanel {
        let p = NSPanel(
            contentRect: NSRect(x: 0, y: 0, width: 300, height: 44),
            styleMask: [.nonactivatingPanel, .borderless],
            backing: .buffered,
            defer: false
        )
        p.isFloatingPanel = true
        p.level = .statusBar
        p.backgroundColor = .clear
        p.isOpaque = false
        p.hasShadow = true
        p.ignoresMouseEvents = true
        p.hidesOnDeactivate = false
        p.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .transient]
        return p
    }
}
