import AppKit
import CrossPasteCore
import CrossPasteFFI
import Foundation
import XCTest

private final class LockedCounter: @unchecked Sendable {
    private let lock = NSLock()
    private var count = 0

    func increment() -> Int {
        lock.lock()
        defer { lock.unlock() }
        count += 1
        return count
    }

    var value: Int {
        lock.lock()
        defer { lock.unlock() }
        return count
    }
}

final class NetworkMonitorAndSettingsTests: XCTestCase {
    func testWakeNotificationDispatchesAndStopsCleanly() {
        let center = NotificationCenter()
        let monitor = MacOSNetworkStateMonitor(
            notificationCenter: center,
            enablePathMonitor: false
        )

        let wakeExpectation = expectation(description: "system wake callback fires")
        let wakeCounter = LockedCounter()

        monitor.start(
            onNetworkChange: {},
            onSystemWake: {
                if wakeCounter.increment() == 1 {
                    wakeExpectation.fulfill()
                }
            }
        )

        center.post(name: NSWorkspace.didWakeNotification, object: nil)
        wait(for: [wakeExpectation], timeout: 2.0)

        monitor.stop()
        center.post(name: NSWorkspace.didWakeNotification, object: nil)

        // Allow any queued work to drain, then confirm no further wake callbacks fire after stop().
        let drain = expectation(description: "drain")
        DispatchQueue.global().asyncAfter(deadline: .now() + 0.1) {
            drain.fulfill()
        }
        wait(for: [drain], timeout: 1.0)

        XCTAssertEqual(wakeCounter.value, 1)
    }

    func testRepeatedStartReplacesPreviousWakeObserverWithoutDuplicatingCallbacks() {
        let center = NotificationCenter()
        let monitor = MacOSNetworkStateMonitor(
            notificationCenter: center,
            enablePathMonitor: false
        )

        let firstCounter = LockedCounter()
        let secondCounter = LockedCounter()
        let secondFired = expectation(description: "second wake handler fires once")

        monitor.start(
            onNetworkChange: {},
            onSystemWake: {
                _ = firstCounter.increment()
            }
        )
        monitor.start(
            onNetworkChange: {},
            onSystemWake: {
                if secondCounter.increment() == 1 {
                    secondFired.fulfill()
                }
            }
        )

        center.post(name: NSWorkspace.didWakeNotification, object: nil)
        wait(for: [secondFired], timeout: 2.0)

        monitor.stop()
        XCTAssertEqual(firstCounter.value, 0)
        XCTAssertEqual(secondCounter.value, 1)
    }

    @MainActor
    func testSetDiscoveryEnabledAndToggleNetworkInterfacesMatchKotlinContract() {
        let store = SettingsStore(allowOfflineMutations: true)
        store.setNetworkInterfacesForTesting([
            NetworkInterfaceViewModel(
                name: "en0",
                hostAddress: "192.168.1.5",
                networkPrefixLength: 24,
                isLikelyVirtual: false
            ),
            NetworkInterfaceViewModel(
                name: "utun3",
                hostAddress: "10.8.0.2",
                networkPrefixLength: 24,
                isLikelyVirtual: true
            ),
        ])

        // Disabling discovery clears useNetworkInterfaces and sets enableDiscovery = false.
        XCTAssertTrue(store.setDiscoveryEnabled(false))
        XCTAssertFalse(store.snapshot.enableDiscovery)
        XCTAssertEqual(store.snapshot.useNetworkInterfaces, [])

        // Re-enabling picks the first (preferred) sorted interface and sets enableDiscovery = true.
        XCTAssertTrue(store.setDiscoveryEnabled(true))
        XCTAssertTrue(store.snapshot.enableDiscovery)
        XCTAssertEqual(store.snapshot.useNetworkInterfaces, ["en0"])

        // Checking a second interface appends it while keeping discovery enabled.
        XCTAssertTrue(store.toggleNetworkInterface("utun3", isChecked: true))
        XCTAssertTrue(store.snapshot.enableDiscovery)
        XCTAssertEqual(store.snapshot.useNetworkInterfaces, ["en0", "utun3"])

        // Unchecking the first interface keeps discovery enabled while another remains.
        XCTAssertTrue(store.toggleNetworkInterface("en0", isChecked: false))
        XCTAssertTrue(store.snapshot.enableDiscovery)
        XCTAssertEqual(store.snapshot.useNetworkInterfaces, ["utun3"])

        // Unchecking the last remaining interface automatically turns discovery off.
        XCTAssertTrue(store.toggleNetworkInterface("utun3", isChecked: false))
        XCTAssertFalse(store.snapshot.enableDiscovery)
        XCTAssertEqual(store.snapshot.useNetworkInterfaces, [])

        // Enabling discovery while offline persists intent with an empty list.
        store.setNetworkInterfacesForTesting([])
        XCTAssertTrue(store.setDiscoveryEnabled(true))
        XCTAssertTrue(store.snapshot.enableDiscovery)
        XCTAssertEqual(store.snapshot.useNetworkInterfaces, [])
    }

    func testCounterControlLogicMatchesKotlinCounterContract() {
        let min = SyncSettingsSpec.minSyncFileSizeMib

        // Stepping by 1 honors lower bound 0 (Kotlin `rule = { it >= 0 }`) and handles Int64 overflow.
        XCTAssertEqual(CounterControlLogic.steppedValue(current: 512, delta: -1, minimum: min), 511)
        XCTAssertEqual(CounterControlLogic.steppedValue(current: 512, delta: 1, minimum: min), 513)
        XCTAssertEqual(CounterControlLogic.steppedValue(current: 1, delta: -1, minimum: min), 0)
        XCTAssertNil(CounterControlLogic.steppedValue(current: 0, delta: -1, minimum: min))
        XCTAssertFalse(CounterControlLogic.canStep(current: 0, delta: -1, minimum: min))
        XCTAssertTrue(CounterControlLogic.canStep(current: 0, delta: 1, minimum: min))

        // Large CLI/persisted values (> 999_999 MiB, e.g. 1 TiB) step cleanly without clamping.
        XCTAssertEqual(
            CounterControlLogic.steppedValue(current: 1_048_576, delta: -1, minimum: min),
            1_048_575
        )
        XCTAssertEqual(
            CounterControlLogic.steppedValue(current: 1_048_576, delta: 1, minimum: min),
            1_048_577
        )
        XCTAssertNil(CounterControlLogic.steppedValue(current: Int64.max, delta: 1, minimum: min))
        XCTAssertFalse(CounterControlLogic.canStep(current: Int64.max, delta: 1, minimum: min))

        // Live digit-only parsing accepts 0 and any Int64 >= 0, rejecting non-digits and overflow.
        XCTAssertEqual(CounterControlLogic.parseLiveInput("0", minimum: min), 0)
        XCTAssertEqual(CounterControlLogic.parseLiveInput("512", minimum: min), 512)
        XCTAssertEqual(CounterControlLogic.parseLiveInput("1048576", minimum: min), 1_048_576)
        XCTAssertNil(CounterControlLogic.parseLiveInput("", minimum: min))
        XCTAssertNil(CounterControlLogic.parseLiveInput("-1", minimum: min))
        XCTAssertNil(CounterControlLogic.parseLiveInput("1.5", minimum: min))
        XCTAssertNil(CounterControlLogic.parseLiveInput("512MB", minimum: min))
        XCTAssertNil(CounterControlLogic.parseLiveInput("999999999999999999999", minimum: min))

        // Pasting negative or decimal text must NEVER strip characters and persist "1" or "15".
        let negResult = CounterControlLogic.handleDraftChange(
            newText: "-1",
            lastValidText: "512",
            currentValue: 512,
            minimum: min
        )
        XCTAssertEqual(negResult.displayText, "512")
        XCTAssertEqual(negResult.lastValidText, "512")
        XCTAssertNil(negResult.committedValue)

        let decimalResult = CounterControlLogic.handleDraftChange(
            newText: "1.5",
            lastValidText: "512",
            currentValue: 512,
            minimum: min
        )
        XCTAssertEqual(decimalResult.displayText, "512")
        XCTAssertEqual(decimalResult.lastValidText, "512")
        XCTAssertNil(decimalResult.committedValue)

        // Clearing the field temporarily preserves lastValidText without committing.
        let emptyResult = CounterControlLogic.handleDraftChange(
            newText: "",
            lastValidText: "512",
            currentValue: 512,
            minimum: min
        )
        XCTAssertEqual(emptyResult.displayText, "")
        XCTAssertEqual(emptyResult.lastValidText, "512")
        XCTAssertNil(emptyResult.committedValue)

        // Valid whole-string edit commits the parsed Int64 value.
        let validResult = CounterControlLogic.handleDraftChange(
            newText: "1048576",
            lastValidText: "512",
            currentValue: 512,
            minimum: min
        )
        XCTAssertEqual(validResult.displayText, "1048576")
        XCTAssertEqual(validResult.lastValidText, "1048576")
        XCTAssertEqual(validResult.committedValue, 1_048_576)

        // Intermediate pure-digit prefix below minimum (e.g. typing "5" -> "512" when min=256)
        // stays visible without committing until the value reaches the minimum.
        let prefixResult = CounterControlLogic.handleDraftChange(
            newText: "5",
            lastValidText: "2048",
            currentValue: 2048,
            minimum: 256
        )
        XCTAssertEqual(prefixResult.displayText, "5")
        XCTAssertEqual(prefixResult.lastValidText, "2048")
        XCTAssertNil(prefixResult.committedValue)

        let completedPrefix = CounterControlLogic.handleDraftChange(
            newText: "512",
            lastValidText: "2048",
            currentValue: 2048,
            minimum: 256
        )
        XCTAssertEqual(completedPrefix.displayText, "512")
        XCTAssertEqual(completedPrefix.lastValidText, "512")
        XCTAssertEqual(completedPrefix.committedValue, 512)

        // Pure digits exceeding an explicit maximum (e.g. "99" in 10...50) are rejected cleanly.
        let overMax = CounterControlLogic.handleDraftChange(
            newText: "99",
            lastValidText: "20",
            currentValue: 20,
            minimum: 10,
            maximum: 50
        )
        XCTAssertEqual(overMax.displayText, "20")
        XCTAssertEqual(overMax.lastValidText, "20")
        XCTAssertNil(overMax.committedValue)

        // Submit-only mode (e.g. Storage threshold & MCP port) validates text without firing live commits mid-typing.
        let thresholdDraft = CounterControlLogic.handleDraftChange(
            newText: "512",
            lastValidText: "2048",
            currentValue: 2048,
            minimum: 256,
            commitOnSubmitOnly: true
        )
        XCTAssertEqual(thresholdDraft.displayText, "512")
        XCTAssertEqual(thresholdDraft.lastValidText, "512")
        XCTAssertNil(thresholdDraft.committedValue)

        let mcpDraft = CounterControlLogic.handleDraftChange(
            newText: "14000",
            lastValidText: "13130",
            currentValue: 13130,
            minimum: 1024,
            maximum: 65535,
            commitOnSubmitOnly: true
        )
        XCTAssertEqual(mcpDraft.displayText, "14000")
        XCTAssertEqual(mcpDraft.lastValidText, "14000")
        XCTAssertNil(mcpDraft.committedValue)

        // Stepping in commitOnSubmitOnly mode uses the valid draft (14000 -> 14001), falling back
        // to the persisted value only when the draft is empty or out of range.
        let validDraftBase = CounterControlLogic.effectiveStepBase(
            draftText: "14000",
            currentValue: 13130,
            minimum: 1024,
            maximum: 65535,
            commitOnSubmitOnly: true
        )
        XCTAssertEqual(validDraftBase, 14000)
        XCTAssertEqual(
            CounterControlLogic.steppedValue(current: validDraftBase, delta: 1, minimum: 1024, maximum: 65535),
            14001
        )

        let belowMinDraftBase = CounterControlLogic.effectiveStepBase(
            draftText: "999",
            currentValue: 13130,
            minimum: 1024,
            maximum: 65535,
            commitOnSubmitOnly: true
        )
        XCTAssertEqual(belowMinDraftBase, 13130)

        let maxDraftBase = CounterControlLogic.effectiveStepBase(
            draftText: "65535",
            currentValue: 13130,
            minimum: 1024,
            maximum: 65535,
            commitOnSubmitOnly: true
        )
        XCTAssertEqual(maxDraftBase, 65535)
        XCTAssertFalse(
            CounterControlLogic.canStep(current: maxDraftBase, delta: 1, minimum: 1024, maximum: 65535)
        )
    }

    func testMcpPortDraftSyncPreservesEditsAndUpdatesUntouchedFocusedField() {
        // Unfocused field always refreshes when snapshot port changes.
        XCTAssertTrue(
            McpExtensionView.shouldSyncDraftOnPortChange(
                draftText: "15000",
                previousPort: 13130,
                isFocused: false
            )
        )
        // Focused field still showing the previous persisted port (or resolved default from 0)
        // must refresh so blurring cannot write the stale port back over the new snapshot.
        XCTAssertTrue(
            McpExtensionView.shouldSyncDraftOnPortChange(
                draftText: "13130",
                previousPort: 13130,
                isFocused: true
            )
        )
        XCTAssertTrue(
            McpExtensionView.shouldSyncDraftOnPortChange(
                draftText: "13130",
                previousPort: 0,
                isFocused: true
            )
        )
        // Focused field with an active user edit preserves the user's draft.
        XCTAssertFalse(
            McpExtensionView.shouldSyncDraftOnPortChange(
                draftText: "15000",
                previousPort: 13130,
                isFocused: true
            )
        )
    }

    @MainActor
    func testSyncSettingsSpecMatchesKotlinIconsAndPortFormatting() {
        XCTAssertEqual(SyncSettingsSpec.formatPort(0, unknownLabel: "未知"), "未知")
        XCTAssertEqual(SyncSettingsSpec.formatPort(56349, unknownLabel: "未知"), "56349")

        // Verify 1:1 order and PasteTypeExt icons (Text = Title "T", RTF = Article, File = Docs).
        XCTAssertEqual(
            SyncSettingsSpec.contentTypeItems,
            [
                .init(kind: .text, localizationKey: "sync_text", icon: .title),
                .init(kind: .url, localizationKey: "sync_url", icon: .link),
                .init(kind: .html, localizationKey: "sync_html", icon: .code),
                .init(kind: .rtf, localizationKey: "sync_rtf", icon: .article),
                .init(kind: .image, localizationKey: "sync_image", icon: .image),
                .init(kind: .file, localizationKey: "sync_file", icon: .docs),
                .init(kind: .color, localizationKey: "sync_color", icon: .palette),
            ]
        )

        // Verify toggling each sync and record content type updates the matching SettingsSnapshot field independently.
        let store = SettingsStore(allowOfflineMutations: true)
        for item in SyncSettingsSpec.contentTypeItems {
            XCTAssertTrue(SyncSettingsSpec.isEnabled(item.kind, in: store.snapshot))
            XCTAssertTrue(SyncSettingsSpec.isRecordEnabled(item.kind, in: store.snapshot))
            XCTAssertTrue(store.update(SyncSettingsSpec.patch(for: item.kind, enabled: false)))
            XCTAssertFalse(SyncSettingsSpec.isEnabled(item.kind, in: store.snapshot))
            XCTAssertTrue(SyncSettingsSpec.isRecordEnabled(item.kind, in: store.snapshot))
            XCTAssertTrue(store.update(SyncSettingsSpec.recordPatch(for: item.kind, enabled: false)))
            XCTAssertFalse(SyncSettingsSpec.isRecordEnabled(item.kind, in: store.snapshot))
        }
    }

    @MainActor
    func testHoverTooltipLayoutMeasuresCompactWrappedPanelSize() {
        let zhRecord = "控制本地剪贴板记录哪些内容类型，与同步设置相互独立。复制包含多种格式的内容时，关闭某类型仅会剔除该部分。"
        let enRecord = "Controls which content types are saved from the local clipboard, independent of sync settings. When a copy contains multiple formats, turning off a type only omits that format."

        let (_, zhMeasure) = HoverTooltipLayout.makeLabel(
            text: zhRecord,
            theme: .dark,
            isRightToLeft: false
        )
        XCTAssertLessThanOrEqual(
            zhMeasure.panelSize.width,
            HoverTooltipLayout.maxTextWidth + HoverTooltipLayout.horizontalPadding * 2 + 2
        )
        XCTAssertGreaterThan(zhMeasure.panelSize.height, 40)
        XCTAssertLessThan(zhMeasure.panelSize.height, 110)

        let (_, enMeasure) = HoverTooltipLayout.makeLabel(
            text: enRecord,
            theme: .light,
            isRightToLeft: false
        )
        XCTAssertLessThanOrEqual(
            enMeasure.panelSize.width,
            HoverTooltipLayout.maxTextWidth + HoverTooltipLayout.horizontalPadding * 2 + 2
        )
        XCTAssertGreaterThan(enMeasure.panelSize.height, 40)
        XCTAssertLessThan(enMeasure.panelSize.height, 130)

        // Placement flips above the anchor when there is not enough room below.
        let screen = NSRect(x: 0, y: 0, width: 1200, height: 800)
        let nearBottom = NSRect(x: 300, y: 20, width: 20, height: 20)
        let flipped = HoverTooltipLayout.panelFrame(
            for: zhMeasure.panelSize,
            anchorOnScreen: nearBottom,
            visibleFrame: screen
        )
        XCTAssertGreaterThanOrEqual(flipped.minY, nearBottom.maxY)
    }
}
