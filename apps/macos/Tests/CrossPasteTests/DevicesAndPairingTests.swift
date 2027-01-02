import AppKit
import CrossPasteCore
import CrossPasteFFI
import Foundation
import SwiftUI
import XCTest

final class DevicesAndPairingTests: XCTestCase {
    @MainActor
    func testDeviceRoutesAndNotificationStoreLifecycle() {
        let localRoute = MainWindowRoute.localDeviceDetail
        XCTAssertEqual(localRoute.titleKey, "current_device")
        XCTAssertEqual(localRoute.sidebarRoot, .devices)

        let deviceRoute = MainWindowRoute.deviceDetail("peer-1")
        XCTAssertEqual(deviceRoute.titleKey, "device_detail")
        XCTAssertEqual(deviceRoute.sidebarRoot, .devices)

        let nearbyRoute = MainWindowRoute.nearbyDeviceDetail("nearby-1")
        XCTAssertEqual(nearbyRoute.titleKey, "nearby_device_detail")
        XCTAssertEqual(nearbyRoute.sidebarRoot, .devices)

        let notificationStore = NotificationStore()
        notificationStore.pushLocal(
            title: "Device blocked",
            message: "Hidden from nearby list",
            messageType: .info,
            durationMs: nil
        )
        XCTAssertEqual(notificationStore.activeToasts.count, 1)
        let toastId = notificationStore.activeToasts[0].id
        notificationStore.dismiss(id: toastId)
        XCTAssertTrue(notificationStore.activeToasts.isEmpty)
    }

    private func makeTestPairedDevice(
        appInstanceId: String,
        name: String,
        connectState: DeviceConnectState = .unverified,
        isLegacyTransport: Bool = false
    ) -> DeviceUiModel {
        let lanOnline = connectState == .connected
        return DeviceUiModel(
            appInstanceId: appInstanceId,
            deviceId: "dev-\(appInstanceId)",
            deviceName: name,
            noteName: nil,
            displayName: name,
            platformKind: .macos,
            platformDisplayName: "macOS",
            platformVersion: "15.0",
            arch: "aarch64",
            channel: .lan,
            online: lanOnline,
            lanOnline: lanOnline,
            cloudOnline: false,
            allowSend: true,
            allowReceive: true,
            lan: DeviceLanInfo(
                userName: "tester",
                appVersion: "3.0.0",
                connectHostAddress: "127.0.0.1",
                port: 12345,
                connectState: connectState,
                allowSend: true,
                allowReceive: true,
                versionRelation: .equalTo,
                isLegacyTransport: isLegacyTransport
            ),
            cloud: nil
        )
    }

    private func makeTestDevicesSnapshot(
        revision: UInt64,
        unverifiedDevice: DeviceUiModel?,
        pairingSessions: [PairingSessionViewModel] = [],
        acceptanceOpenUntil: Int64 = 0,
        acceptanceLocked: Bool = false,
        showPairingCodeSeq: UInt64 = 0,
        qrCodePayload: String? = nil,
        qrCodeExpiresAt: Int64 = 0
    ) -> DevicesSnapshot {
        let base = DevicesStore.defaultSnapshot()
        return DevicesSnapshot(
            revision: revision,
            localDevice: base.localDevice,
            onlineDevices: [],
            offlineDevices: [],
            nearbyDevices: [],
            blockedDevices: [],
            searchingNearby: false,
            unverifiedDevice: unverifiedDevice,
            pairingSessions: pairingSessions,
            acceptanceOpenUntil: acceptanceOpenUntil,
            acceptanceLocked: acceptanceLocked,
            showPairingCodeSeq: showPairingCodeSeq,
            qrCodePayload: qrCodePayload,
            qrCodeExpiresAt: qrCodeExpiresAt
        )
    }

    @MainActor
    private func clickWindowPoint(_ point: CGPoint, in window: NSWindow) {
        let down = NSEvent.mouseEvent(
            with: .leftMouseDown,
            location: point,
            modifierFlags: [],
            timestamp: ProcessInfo.processInfo.systemUptime,
            windowNumber: window.windowNumber,
            context: nil,
            eventNumber: 1,
            clickCount: 1,
            pressure: 1.0
        )!
        let up = NSEvent.mouseEvent(
            with: .leftMouseUp,
            location: point,
            modifierFlags: [],
            timestamp: ProcessInfo.processInfo.systemUptime + 0.01,
            windowNumber: window.windowNumber,
            context: nil,
            eventNumber: 2,
            clickCount: 1,
            pressure: 0.0
        )!
        window.sendEvent(down)
        window.sendEvent(up)
    }

    @MainActor
    func testDevicesModalOverlaySwitchingUnverifiedDeviceStartsPairingForNextDevice() async {
        let host = FakeAppHost()
        let peerA = makeTestPairedDevice(appInstanceId: "peer-a", name: "Peer A")
        let peerB = makeTestPairedDevice(appInstanceId: "peer-b", name: "Peer B")
        host.currentDevicesSnapshot = makeTestDevicesSnapshot(revision: 1, unverifiedDevice: peerA)

        let store = DevicesStore()
        store.attach(host: host)
        let localeStore = LocaleStore()

        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 640, height: 520),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        let hostingView = NSHostingView(
            rootView: DevicesModalOverlay(localeStore: localeStore, devicesStore: store)
                .frame(width: 640, height: 520)
        )
        hostingView.frame = NSRect(x: 0, y: 0, width: 640, height: 520)
        window.contentView = hostingView
        window.orderFrontRegardless()
        defer {
            window.orderOut(nil)
            window.contentView = nil
        }
        window.layoutIfNeeded()
        hostingView.layoutSubtreeIfNeeded()

        for _ in 0..<40 {
            if host.startedPairingPeers.contains("peer-a") { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.startedPairingPeers, ["peer-a"])

        host.lastDevicesListener?.onDevicesChanged(
            snapshot: makeTestDevicesSnapshot(revision: 2, unverifiedDevice: peerB)
        )
        for _ in 0..<40 {
            if host.startedPairingPeers.contains("peer-b") { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.startedPairingPeers, ["peer-a", "peer-b"])

        window.contentView = nil
        store.detach()
    }

    @MainActor
    func testDevicesModalOverlayScrimClickBlockedWhilePairingLoadingAndCancelsWhenIdle() async {
        let host = FakeAppHost()
        let peerA = makeTestPairedDevice(appInstanceId: "peer-a", name: "Peer A")
        host.currentDevicesSnapshot = makeTestDevicesSnapshot(revision: 1, unverifiedDevice: peerA)

        let startEntered = LockedBox(false)
        let allowStartFinish = DispatchSemaphore(value: 0)
        host.pairingStartHandler = { peerId in
            startEntered.withLock { $0 = true }
            _ = allowStartFinish.wait(timeout: .now() + 5)
            return .sessionReady(
                sessionId: "sess-\(peerId)",
                tokenGeneration: 1,
                pinExpiresAt: 9_999_999_999,
                peerKeyFingerprintDisplay: "ABCD 1234"
            )
        }

        let store = DevicesStore()
        store.attach(host: host)
        let localeStore = LocaleStore()

        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 640, height: 520),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        let hostingView = NSHostingView(
            rootView: DevicesModalOverlay(localeStore: localeStore, devicesStore: store)
                .frame(width: 640, height: 520)
        )
        hostingView.frame = NSRect(x: 0, y: 0, width: 640, height: 520)
        window.contentView = hostingView
        window.orderFrontRegardless()
        defer {
            window.orderOut(nil)
            window.contentView = nil
        }
        window.layoutIfNeeded()
        hostingView.layoutSubtreeIfNeeded()

        // Wait until pairingV3Start is actually in flight (isLoading == true) without blocking MainActor.
        for _ in 0..<80 {
            if startEntered.withLock({ $0 }) { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertTrue(startEntered.withLock({ $0 }))

        // Click outside scrim while loading: must NOT dismiss or ignore verification.
        clickWindowPoint(CGPoint(x: 16, y: 16), in: window)
        try? await Task.sleep(nanoseconds: 120_000_000)
        XCTAssertTrue(host.ignoredVerifyPeers.isEmpty)
        XCTAssertTrue(host.cancelledPairingSessions.isEmpty)

        // Publish active session and let pairingV3Start finish so the dialog becomes idle.
        let activeSession = PairingSessionViewModel(
            sessionId: "sess-a",
            role: .initiator,
            peerDisplayName: "Peer A",
            peerAppInstanceId: "peer-a",
            peerKeyFingerprintDisplay: "ABCD 1234",
            pin: nil,
            pinExpiresAt: 9_999_999_999,
            tokenGeneration: 1,
            state: .pinAvailable,
            createdAt: 1
        )
        host.lastDevicesListener?.onDevicesChanged(
            snapshot: makeTestDevicesSnapshot(
                revision: 2,
                unverifiedDevice: peerA,
                pairingSessions: [activeSession]
            )
        )
        allowStartFinish.signal()
        try? await Task.sleep(nanoseconds: 150_000_000)

        // Now clicking outside scrim must go through cancelPairing() (cancel session + ignore verify).
        clickWindowPoint(CGPoint(x: 16, y: 16), in: window)
        for _ in 0..<40 {
            if host.ignoredVerifyPeers.contains("peer-a") { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.cancelledPairingSessions, ["sess-a"])
        XCTAssertEqual(host.ignoredVerifyPeers, ["peer-a"])

        window.contentView = nil
        store.detach()
    }

    private func makeTestPairingSession(
        id: String,
        role: PairingRole,
        state: PairingSessionState,
        pin: String? = "482910",
        generation: Int64 = 1,
        expiresAt: Int64 = 9_999_999_999_000
    ) -> PairingSessionViewModel {
        PairingSessionViewModel(
            sessionId: id,
            role: role,
            peerDisplayName: "Pixel 9",
            peerAppInstanceId: "peer-\(id)",
            peerKeyFingerprintDisplay: "AB12-CD34",
            pin: pin,
            pinExpiresAt: expiresAt,
            tokenGeneration: generation,
            state: state,
            createdAt: 100
        )
    }

    func testPairingTokenCardLogicFiltersSessionsAndComputesCountdown() {
        let sessions = [
            makeTestPairingSession(id: "init-1", role: .initiator, state: .pinAvailable),
            makeTestPairingSession(id: "acc-pin", role: .acceptor, state: .pinAvailable),
            makeTestPairingSession(id: "acc-expired", role: .acceptor, state: .expired, pin: nil),
            makeTestPairingSession(id: "acc-failed", role: .acceptor, state: .failed, pin: nil),
            makeTestPairingSession(id: "acc-rejected", role: .acceptor, state: .rejected, pin: nil),
            makeTestPairingSession(id: "acc-trusted", role: .acceptor, state: .trusted, pin: nil),
            makeTestPairingSession(id: "acc-cancelled", role: .acceptor, state: .cancelled, pin: nil),
        ]

        // Visible cards keep active, expired, and failed acceptor sessions; hide initiator,
        // rejected, trusted, and cancelled.
        let visibleIds = PairingTokenCardLogic.visibleTokenCardSessions(from: sessions).map(\.sessionId)
        XCTAssertEqual(visibleIds, ["acc-pin", "acc-expired", "acc-failed"])

        // Only trusted and cancelled auto-dismiss (rejected stays in the store for the peer).
        let selfDismissIds = PairingTokenCardLogic.selfDismissingSessionIds(from: sessions)
        XCTAssertEqual(selfDismissIds, ["acc-trusted", "acc-cancelled"])

        // Countdown rounds up so a still-valid PIN never renders 0 seconds, and clamps at 0.
        XCTAssertEqual(PairingTokenCardLogic.secondsUntil(expiresAt: 10_001, nowEpochMillis: 10_000), 1)
        XCTAssertEqual(PairingTokenCardLogic.secondsUntil(expiresAt: 40_000, nowEpochMillis: 10_000), 30)
        XCTAssertEqual(PairingTokenCardLogic.secondsUntil(expiresAt: 9_500, nowEpochMillis: 10_000), 0)
        XCTAssertEqual(PairingTokenCardLogic.pinProgress(secondsRemaining: 15), 0.5, accuracy: 0.0001)
        XCTAssertEqual(PairingTokenCardLogic.pinProgress(secondsRemaining: 45), 1.0, accuracy: 0.0001)
        XCTAssertEqual(PairingTokenCardLogic.pinProgress(secondsRemaining: 0), 0.0, accuracy: 0.0001)
    }

    @MainActor
    func testDevicesStoreWakesMainWindowAndAutoDismissesAcceptorSessions() async {
        let host = FakeAppHost()
        host.currentDevicesSnapshot = makeTestDevicesSnapshot(revision: 1, unverifiedDevice: nil)

        let store = DevicesStore()
        var wakeCount = 0
        store.onRequestShowMainWindow = {
            wakeCount += 1
        }
        store.attach(host: host)
        XCTAssertEqual(wakeCount, 0)

        // Remote `/sync/showPairingCode` bumps `showPairingCodeSeq` -> brings Main Window forward.
        host.lastDevicesListener?.onDevicesChanged(
            snapshot: makeTestDevicesSnapshot(
                revision: 2,
                unverifiedDevice: nil,
                showPairingCodeSeq: 1
            )
        )
        for _ in 0..<40 {
            if wakeCount >= 1 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(wakeCount, 1)

        // Incoming acceptor session appears -> wakes once.
        let pinGen1 = makeTestPairingSession(id: "s1", role: .acceptor, state: .pinAvailable, pin: "111222", generation: 1)
        host.lastDevicesListener?.onDevicesChanged(
            snapshot: makeTestDevicesSnapshot(
                revision: 3,
                unverifiedDevice: nil,
                pairingSessions: [pinGen1],
                showPairingCodeSeq: 1
            )
        )
        for _ in 0..<40 {
            if wakeCount >= 2 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(wakeCount, 2)

        // Rotating the PIN generation for the same session must NOT steal focus again.
        let pinGen2 = makeTestPairingSession(id: "s1", role: .acceptor, state: .pinAvailable, pin: "333444", generation: 2)
        host.lastDevicesListener?.onDevicesChanged(
            snapshot: makeTestDevicesSnapshot(
                revision: 4,
                unverifiedDevice: nil,
                pairingSessions: [pinGen2],
                showPairingCodeSeq: 1
            )
        )
        try? await Task.sleep(nanoseconds: 100_000_000)
        XCTAssertEqual(wakeCount, 2)

        // Transitioning to TRUSTED auto-dismisses `s1`; REJECTED (`s2`) must NOT be dismissed.
        let trusted = makeTestPairingSession(id: "s1", role: .acceptor, state: .trusted, pin: nil)
        let rejected = makeTestPairingSession(id: "s2", role: .acceptor, state: .rejected, pin: nil)
        host.lastDevicesListener?.onDevicesChanged(
            snapshot: makeTestDevicesSnapshot(
                revision: 5,
                unverifiedDevice: nil,
                pairingSessions: [trusted, rejected],
                showPairingCodeSeq: 1
            )
        )
        for _ in 0..<40 {
            if host.dismissedPairingSessions.contains("s1") { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.dismissedPairingSessions, ["s1"])
        XCTAssertFalse(host.dismissedPairingSessions.contains("s2"))

        // Explicit reject forwards to the host.
        let didReject = await store.pairingV3Reject(sessionId: "s3")
        XCTAssertTrue(didReject)
        XCTAssertEqual(host.rejectedPairingSessions, ["s3"])

        store.detach()
    }

    @MainActor
    func testTokenPopupOverlayRendersAcceptorCardAndPairingCodePageManagesWindow() async {
        let host = FakeAppHost()
        let activeAcceptor = makeTestPairingSession(
            id: "acc-1",
            role: .acceptor,
            state: .pinAvailable,
            pin: "654321",
            expiresAt: Int64(Date().timeIntervalSince1970 * 1000.0) + 25_000
        )
        host.currentDevicesSnapshot = makeTestDevicesSnapshot(
            revision: 1,
            unverifiedDevice: nil,
            pairingSessions: [activeAcceptor]
        )

        let store = DevicesStore()
        store.attach(host: host)
        let localeStore = LocaleStore()
        let settingsStore = SettingsStore()

        // Verify TokenPopupOverlay mounts and lays out cleanly at Kotlin's 320pt width.
        let overlayWindow = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 600, height: 700),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        let overlayHost = NSHostingView(
            rootView: TokenPopupOverlay(localeStore: localeStore, devicesStore: store)
                .frame(width: 600, height: 700)
        )
        overlayHost.frame = NSRect(x: 0, y: 0, width: 600, height: 700)
        overlayWindow.contentView = overlayHost
        overlayWindow.orderFrontRegardless()
        overlayWindow.layoutIfNeeded()
        overlayHost.layoutSubtreeIfNeeded()
        XCTAssertEqual(TokenViewMetrics.cardWidth, 320)
        overlayWindow.orderOut(nil)
        overlayWindow.contentView = nil

        // Verify PairingCodePageView opens the local acceptance window on appear and closes on disappear.
        let pageWindow = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 440, height: 636),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        let pageHost = NSHostingView(
            rootView: PairingCodePageView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                devicesStore: store
            )
            .frame(width: 440, height: 636)
        )
        pageHost.frame = NSRect(x: 0, y: 0, width: 440, height: 636)
        pageWindow.contentView = pageHost
        pageWindow.orderFrontRegardless()
        pageWindow.layoutIfNeeded()
        pageHost.layoutSubtreeIfNeeded()

        for _ in 0..<40 {
            if host.acceptanceWindowEvents.contains("open") { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.acceptanceWindowEvents, ["open"])

        pageWindow.orderOut(nil)
        pageWindow.contentView = nil
        for _ in 0..<40 {
            if host.acceptanceWindowEvents.contains("close") { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.acceptanceWindowEvents, ["open", "close"])

        store.detach()
    }

    @MainActor
    func testMainWindowCloseClosesPairingAcceptanceWindowAndReopenRestoresIt() async {
        let host = FakeAppHost()
        let localeStore = LocaleStore()
        let settingsStore = SettingsStore()
        let devicesStore = DevicesStore()
        devicesStore.attach(host: host)
        let controller = MainWindowController(
            localeStore: localeStore,
            settingsStore: settingsStore,
            devicesStore: devicesStore
        )
        defer {
            controller.hide()
            devicesStore.detach()
        }

        controller.show(route: .pairingCode)
        XCTAssertTrue(controller.isVisible)

        for _ in 0..<40 {
            if host.acceptanceWindowEvents.count >= 1 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.acceptanceWindowEvents, ["open"])

        // Trigger the real AppKit close button path (`performClose` -> `windowShouldClose` -> `hide`).
        let mainWindow = NSApp.windows.first { $0.delegate === controller }
        XCTAssertNotNil(mainWindow)
        mainWindow?.performClose(nil)
        XCTAssertFalse(controller.isVisible)

        for _ in 0..<40 {
            if host.acceptanceWindowEvents.count >= 2 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.acceptanceWindowEvents, ["open", "close"])

        // Re-showing the Main Window while still on `.pairingCode` re-opens the acceptance window.
        controller.show()
        XCTAssertTrue(controller.isVisible)
        for _ in 0..<40 {
            if host.acceptanceWindowEvents.count >= 3 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.acceptanceWindowEvents, ["open", "close", "open"])

        // Hiding again closes cleanly.
        controller.hide()
        for _ in 0..<40 {
            if host.acceptanceWindowEvents.count >= 4 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.acceptanceWindowEvents, ["open", "close", "open", "close"])
    }

    @MainActor
    func testPairingRouteRapidReentrySerializesCloseBeforeReopen() async {
        let host = FakeAppHost()
        let localeStore = LocaleStore()
        let settingsStore = SettingsStore()
        let devicesStore = DevicesStore()
        devicesStore.attach(host: host)
        let controller = MainWindowController(
            localeStore: localeStore,
            settingsStore: settingsStore,
            devicesStore: devicesStore
        )
        defer {
            controller.hide()
            devicesStore.detach()
        }

        controller.show(route: .pairingCode)
        let mainWindow = NSApp.windows.first { $0.delegate === controller }
        mainWindow?.layoutIfNeeded()

        for _ in 0..<40 {
            if host.acceptanceWindowEvents.count >= 1 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.acceptanceWindowEvents, ["open"])

        // Delay the upcoming `close` from leaving `.pairingCode` while we immediately re-enter.
        let closeEntered = LockedBox(false)
        let allowCloseFinish = DispatchSemaphore(value: 0)
        host.onCloseAcceptanceWindow = {
            let alreadyEntered = closeEntered.withLock { flag -> Bool in
                let prev = flag
                flag = true
                return prev
            }
            if !alreadyEntered {
                _ = allowCloseFinish.wait(timeout: .now() + 5)
            }
        }

        controller.router.navigateAndClearStack(to: .devices)
        mainWindow?.layoutIfNeeded()
        for _ in 0..<80 {
            if closeEntered.withLock({ $0 }) { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertTrue(closeEntered.withLock { $0 })

        // Re-enter `.pairingCode` before the previous `close` finishes.
        controller.router.navigateAndClearStack(to: .pairingCode)
        mainWindow?.layoutIfNeeded()
        try? await Task.sleep(nanoseconds: 50_000_000)

        // While `close` is still in flight, the new `open` must wait rather than run out of order.
        XCTAssertEqual(host.acceptanceWindowEvents, ["open"])

        allowCloseFinish.signal()
        for _ in 0..<80 {
            if host.acceptanceWindowEvents.count >= 3 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.acceptanceWindowEvents, ["open", "close", "open"])
    }

    @MainActor
    func testRemoteWakeDoesNotOpenLocalPairingAcceptanceUntilUserReenters() async {
        let host = FakeAppHost()
        host.currentDevicesSnapshot = makeTestDevicesSnapshot(revision: 1, unverifiedDevice: nil)
        let localeStore = LocaleStore()
        let settingsStore = SettingsStore()
        let devicesStore = DevicesStore()
        let controller = MainWindowController(
            localeStore: localeStore,
            settingsStore: settingsStore,
            devicesStore: devicesStore
        )
        devicesStore.onRequestShowMainWindow = { [weak controller] in
            controller?.show(trigger: .system)
        }
        devicesStore.attach(host: host)
        defer {
            controller.hide()
            devicesStore.detach()
        }

        // User visits Pairing Code page and then closes the Main Window.
        controller.show(route: .pairingCode)
        for _ in 0..<40 {
            if host.acceptanceWindowEvents.count >= 1 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.acceptanceWindowEvents, ["open"])

        let mainWindow = NSApp.windows.first { $0.delegate === controller }
        mainWindow?.performClose(nil)
        XCTAssertFalse(controller.isVisible)
        for _ in 0..<40 {
            if host.acceptanceWindowEvents.count >= 2 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.acceptanceWindowEvents, ["open", "close"])

        // Remote `/sync/showPairingCode` wakes the Main Window via `.system`.
        let incoming = makeTestPairingSession(id: "remote-1", role: .acceptor, state: .pinAvailable, pin: "998877")
        host.lastDevicesListener?.onDevicesChanged(
            snapshot: makeTestDevicesSnapshot(
                revision: 2,
                unverifiedDevice: nil,
                pairingSessions: [incoming],
                showPairingCodeSeq: 1
            )
        )
        for _ in 0..<40 {
            if controller.isVisible { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertTrue(controller.isVisible)
        mainWindow?.layoutIfNeeded()
        try? await Task.sleep(nanoseconds: 150_000_000)

        // Remote wake must NOT call `pairingV3OpenAcceptanceWindow` (`WindowOpenSource::Local`).
        XCTAssertEqual(host.acceptanceWindowEvents, ["open", "close"])

        // Leaving and re-entering `.pairingCode` as a local navigation restores local acceptance.
        controller.router.navigateAndClearStack(to: .devices)
        mainWindow?.layoutIfNeeded()
        try? await Task.sleep(nanoseconds: 50_000_000)
        controller.router.navigateAndClearStack(to: .pairingCode)
        mainWindow?.layoutIfNeeded()
        for _ in 0..<40 {
            if host.acceptanceWindowEvents.count >= 3 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.acceptanceWindowEvents, ["open", "close", "open"])
    }

    @MainActor
    func testVisiblePairingCodePageActivatesAcceptanceWindowAfterLateHostAttach() async {
        let host = FakeAppHost()
        let localeStore = LocaleStore()
        let settingsStore = SettingsStore()
        let devicesStore = DevicesStore()
        let controller = MainWindowController(
            localeStore: localeStore,
            settingsStore: settingsStore,
            devicesStore: devicesStore
        )
        defer {
            controller.hide()
            devicesStore.detach()
        }

        // Open Pairing Code page before the Rust host finishes attaching (startup race).
        controller.show(route: .pairingCode)
        let mainWindow = NSApp.windows.first { $0.delegate === controller }
        mainWindow?.layoutIfNeeded()
        XCTAssertTrue(host.acceptanceWindowEvents.isEmpty)

        // Once the host attaches, the already-visible Pairing Code page must open immediately.
        devicesStore.attach(host: host)
        for _ in 0..<40 {
            if host.acceptanceWindowEvents.count >= 1 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.acceptanceWindowEvents, ["open"])

        // Hiding closes the window that was activated on late attach.
        controller.hide()
        for _ in 0..<40 {
            if host.acceptanceWindowEvents.count >= 2 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.acceptanceWindowEvents, ["open", "close"])
    }

    @MainActor
    func testSystemWakeFromMinimizedPairingPageKeepsAcceptanceOpen() async {
        let host = FakeAppHost()
        host.currentDevicesSnapshot = makeTestDevicesSnapshot(revision: 1, unverifiedDevice: nil)
        let localeStore = LocaleStore()
        let settingsStore = SettingsStore()
        let devicesStore = DevicesStore()
        let controller = MainWindowController(
            localeStore: localeStore,
            settingsStore: settingsStore,
            devicesStore: devicesStore
        )
        devicesStore.onRequestShowMainWindow = { [weak controller] in
            controller?.show(trigger: .system)
        }
        devicesStore.attach(host: host)
        defer {
            controller.hide()
            devicesStore.detach()
        }

        controller.show(route: .pairingCode)
        for _ in 0..<40 {
            if host.acceptanceWindowEvents.count >= 1 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.acceptanceWindowEvents, ["open"])

        let mainWindow = NSApp.windows.first { $0.delegate === controller }
        XCTAssertNotNil(mainWindow)
        mainWindow?.miniaturize(nil)
        for _ in 0..<40 {
            if mainWindow?.isMiniaturized == true || !controller.isVisible { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertFalse(controller.isVisible)

        // Remote `/sync/showPairingCode` wakes the minimized window via `.system`.
        let incoming = makeTestPairingSession(id: "remote-min-1", role: .acceptor, state: .pinAvailable, pin: "112233")
        host.lastDevicesListener?.onDevicesChanged(
            snapshot: makeTestDevicesSnapshot(
                revision: 2,
                unverifiedDevice: nil,
                pairingSessions: [incoming],
                showPairingCodeSeq: 1
            )
        )
        for _ in 0..<40 {
            if controller.isVisible { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertTrue(controller.isVisible)
        try? await Task.sleep(nanoseconds: 150_000_000)

        // Restoring from minimize must neither close the shared acceptance window nor emit a duplicate open.
        XCTAssertEqual(host.acceptanceWindowEvents, ["open"])

        // Explicit hide still closes the acceptance window cleanly.
        controller.hide()
        for _ in 0..<40 {
            if host.acceptanceWindowEvents.count >= 2 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.acceptanceWindowEvents, ["open", "close"])
    }

    @MainActor
    func testMultiTokenCardOverlayDoesNotInterceptClickBelowCards() async {
        let host = FakeAppHost()
        let expiresAt = Int64(Date().timeIntervalSince1970 * 1000.0) + 25_000
        let first = makeTestPairingSession(id: "multi-1", role: .acceptor, state: .pinAvailable, pin: "123456", expiresAt: expiresAt)
        let second = makeTestPairingSession(id: "multi-2", role: .acceptor, state: .pinAvailable, pin: "654321", expiresAt: expiresAt)
        host.currentDevicesSnapshot = makeTestDevicesSnapshot(
            revision: 1,
            unverifiedDevice: nil,
            pairingSessions: [first, second]
        )

        let store = DevicesStore()
        store.attach(host: host)
        let localeStore = LocaleStore()

        let tapped = LockedBox(false)
        let rootView = ZStack {
            VStack {
                Spacer()
                Button("Bottom Target") {
                    tapped.withLock { $0 = true }
                }
                .frame(width: 240, height: 48)
                .padding(.bottom, 24)
            }
            .frame(width: 600, height: 700)

            TokenPopupOverlay(localeStore: localeStore, devicesStore: store)
        }
        .frame(width: 600, height: 700)

        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 600, height: 700),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        let hostingView = NSHostingView(rootView: rootView)
        hostingView.frame = NSRect(x: 0, y: 0, width: 600, height: 700)
        window.contentView = hostingView
        window.orderFrontRegardless()
        defer {
            window.orderOut(nil)
            window.contentView = nil
            store.detach()
        }

        // Allow SwiftUI's preference pass to measure the 2-card content height and shrink the viewport.
        for _ in 0..<6 {
            window.layoutIfNeeded()
            hostingView.layoutSubtreeIfNeeded()
            try? await Task.sleep(nanoseconds: 25_000_000)
        }

        // Click the bottom button centered horizontally inside the scroll viewport width (y=48 in AppKit coords).
        clickWindowPoint(CGPoint(x: 300, y: 48), in: window)
        for _ in 0..<20 {
            if tapped.withLock({ $0 }) { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertTrue(tapped.withLock { $0 }, "Click below two visible token cards must reach underlying controls")
    }

    func testPairingCodeMetricsAndQRCodeRendererMatchKotlin() {
        // Kotlin: `(maxWidth * 0.65f).coerceIn(120.dp, 320.dp)`
        XCTAssertEqual(PairingCodeMetrics.qrDisplaySize(forAvailableWidth: 100), 120, accuracy: 0.001)
        XCTAssertEqual(PairingCodeMetrics.qrDisplaySize(forAvailableWidth: 408), 265.2, accuracy: 0.001)
        XCTAssertEqual(PairingCodeMetrics.qrDisplaySize(forAvailableWidth: 600), 320, accuracy: 0.001)

        // Countdown helper
        XCTAssertEqual(PairingCodeMetrics.qrSecondsRemaining(expiresAt: 0, nowEpochMillis: 10_000), 30)
        XCTAssertEqual(PairingCodeMetrics.qrSecondsRemaining(expiresAt: 32_000, nowEpochMillis: 10_000), 22)
        XCTAssertEqual(PairingCodeMetrics.qrSecondsRemaining(expiresAt: 10_100, nowEpochMillis: 10_000), 1)
        XCTAssertEqual(PairingCodeMetrics.qrSecondsRemaining(expiresAt: 9_000, nowEpochMillis: 10_000), 0)
        XCTAssertEqual(PairingCodeMetrics.qrSecondsRemaining(expiresAt: 90_000, nowEpochMillis: 10_000), 30)

        // QR Renderer
        XCTAssertNil(PairingQRCodeRenderer.render(payload: ""))
        guard let image = PairingQRCodeRenderer.render(payload: "CrossPaste-QR-Test-Payload-123456"),
              let cgImage = image.cgImage(forProposedRect: nil, context: nil, hints: nil)
        else {
            XCTFail("Expected rendered 512x512 QR code CGImage")
            return
        }
        XCTAssertEqual(cgImage.width, PairingCodeMetrics.qrBitmapSize)
        XCTAssertEqual(cgImage.height, PairingCodeMetrics.qrBitmapSize)

        // Verify corner quiet zone is pure white and interior contains dark QR modules.
        let bitmap = NSBitmapImageRep(cgImage: cgImage)
        let corner = bitmap.colorAt(x: 2, y: 2)?.usingColorSpace(.deviceRGB)
        XCTAssertEqual(Double(corner?.redComponent ?? 0), 1.0, accuracy: 0.01)
        XCTAssertEqual(Double(corner?.greenComponent ?? 0), 1.0, accuracy: 0.01)
        XCTAssertEqual(Double(corner?.blueComponent ?? 0), 1.0, accuracy: 0.01)

        var sawDarkPixel = false
        for y in stride(from: 64, to: 448, by: 4) {
            for x in stride(from: 64, to: 448, by: 4) {
                if let c = bitmap.colorAt(x: x, y: y)?.usingColorSpace(.deviceRGB),
                   c.redComponent < 0.1, c.greenComponent < 0.1, c.blueComponent < 0.1
                {
                    sawDarkPixel = true
                    break
                }
            }
            if sawDarkPixel { break }
        }
        XCTAssertTrue(sawDarkPixel, "Rendered QR bitmap must contain dark modules")
    }

    @MainActor
    func testPairingCodePageStartsAndStopsQrRefreshAcrossVisibilityAndLateAttach() async {
        let host = FakeAppHost()
        let localeStore = LocaleStore()
        let settingsStore = SettingsStore()
        let store = DevicesStore(
            initialSnapshot: makeTestDevicesSnapshot(
                revision: 1,
                unverifiedDevice: nil,
                qrCodePayload: "dGVzdC1xci1wYXlsb2Fk",
                qrCodeExpiresAt: Int64((Date().timeIntervalSince1970 + 22) * 1000)
            )
        )

        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 440, height: 636),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        let hostingView = NSHostingView(
            rootView: PairingCodePageView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                devicesStore: store,
                isWindowVisible: true,
                allowLocalPairingAcceptance: true
            )
            .frame(width: 440, height: 636)
        )
        hostingView.frame = NSRect(x: 0, y: 0, width: 440, height: 636)
        window.contentView = hostingView
        window.orderFrontRegardless()
        window.layoutIfNeeded()
        hostingView.layoutSubtreeIfNeeded()

        // Attach after page already appeared -> desired QR active state must be applied.
        store.attach(host: host)
        for _ in 0..<40 {
            if host.qrEvents.contains("start") { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.qrEvents, ["start"])

        window.orderOut(nil)
        window.contentView = nil
        for _ in 0..<40 {
            if host.qrEvents.contains("stop") { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.qrEvents, ["start", "stop"])

        store.detach()
    }

    @MainActor
    func testMiniaturizingAndDeminiaturizingMainWindowPausesAndResumesPairingQr() async {
        let host = FakeAppHost()
        let localeStore = LocaleStore()
        let settingsStore = SettingsStore()
        let devicesStore = DevicesStore()
        let controller = MainWindowController(
            localeStore: localeStore,
            settingsStore: settingsStore,
            devicesStore: devicesStore
        )
        devicesStore.attach(host: host)
        defer {
            controller.hide()
            devicesStore.detach()
        }

        controller.show(route: .pairingCode)
        for _ in 0..<40 {
            if host.qrEvents.count >= 1 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.qrEvents, ["start"])

        let mainWindow = NSApp.windows.first { $0.delegate === controller }
        XCTAssertNotNil(mainWindow)
        mainWindow?.miniaturize(nil)
        for _ in 0..<40 {
            if mainWindow?.isMiniaturized == true && host.qrEvents.count >= 2 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.qrEvents, ["start", "stop"])

        // Deminiaturizing while still on `.pairingCode` resumes QR rotation.
        mainWindow?.deminiaturize(nil)
        for _ in 0..<40 {
            if mainWindow?.isMiniaturized == false && host.qrEvents.count >= 3 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.qrEvents, ["start", "stop", "start"])

        // Switching away while minimized must NOT resume QR rotation on deminiaturize.
        mainWindow?.miniaturize(nil)
        for _ in 0..<40 {
            if mainWindow?.isMiniaturized == true && host.qrEvents.count >= 4 { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        XCTAssertEqual(host.qrEvents, ["start", "stop", "start", "stop"])

        controller.router.navigateAndClearStack(to: .devices)
        mainWindow?.deminiaturize(nil)
        for _ in 0..<40 {
            if mainWindow?.isMiniaturized == false { break }
            try? await Task.sleep(nanoseconds: 25_000_000)
        }
        try? await Task.sleep(nanoseconds: 100_000_000)
        XCTAssertEqual(host.qrEvents, ["start", "stop", "start", "stop"])
    }

    func testTokenAutoConfirmGateConsumesOnlyOnceAndRespectsManualSubmission() {
        var gate = TokenAutoConfirmGate()
        XCTAssertFalse(gate.tryConsume(canAutoConfirm: false))
        XCTAssertFalse(gate.consumed)

        XCTAssertTrue(gate.tryConsume(canAutoConfirm: true))
        XCTAssertTrue(gate.consumed)

        XCTAssertFalse(gate.tryConsume(canAutoConfirm: false))
        XCTAssertFalse(gate.tryConsume(canAutoConfirm: true))

        var manualGate = TokenAutoConfirmGate()
        manualGate.markConsumed()
        XCTAssertTrue(manualGate.consumed)
        XCTAssertFalse(manualGate.tryConsume(canAutoConfirm: true))

        // Regression (#289): pasting "12-345" (6 raw chars, 5 digits) must sanitize before
        // checking completion so it neither submits an incomplete PIN nor consumes the gate.
        var pasteGate = TokenAutoConfirmGate()
        let pastedIncomplete = PairingTokenCardLogic.sanitizePinInput("12-345")
        XCTAssertEqual(pastedIncomplete, "12345")
        XCTAssertFalse(PairingTokenCardLogic.isCompleteAsciiPin(pastedIncomplete))
        XCTAssertFalse(pasteGate.tryConsume(canAutoConfirm: PairingTokenCardLogic.isCompleteAsciiPin(pastedIncomplete)))
        XCTAssertFalse(pasteGate.consumed)

        let fullWidthDigits = PairingTokenCardLogic.sanitizePinInput("１２３４５６")
        XCTAssertEqual(fullWidthDigits, "")
        XCTAssertFalse(PairingTokenCardLogic.isCompleteAsciiPin("１２３４５６"))

        let pastedComplete = PairingTokenCardLogic.sanitizePinInput("12-34 56")
        XCTAssertEqual(pastedComplete, "123456")
        XCTAssertTrue(PairingTokenCardLogic.isCompleteAsciiPin(pastedComplete))
        XCTAssertTrue(pasteGate.tryConsume(canAutoConfirm: PairingTokenCardLogic.isCompleteAsciiPin(pastedComplete)))
        XCTAssertTrue(pasteGate.consumed)
    }

    @MainActor
    func testDevicesStoreSerializesPerDevicePermissionMutationsInOrder() async {
        let host = FakeAppHost()
        let firstEntered = DispatchSemaphore(value: 0)
        let allowFirstFinish = DispatchSemaphore(value: 0)
        host.onUpdateDeviceAllowSend = { peerId, allowSend in
            if peerId == "peer-1" && allowSend == false {
                firstEntered.signal()
                _ = allowFirstFinish.wait(timeout: .now() + 2)
            }
        }

        let store = DevicesStore()
        store.attach(host: host)

        // Rapidly flip allowSend false -> true and allowReceive false -> true on the same device.
        store.updateAllowSend(appInstanceId: "peer-1", allowSend: false)
        store.updateAllowSend(appInstanceId: "peer-1", allowSend: true)
        store.updateAllowReceive(appInstanceId: "peer-1", allowReceive: false)
        store.updateAllowReceive(appInstanceId: "peer-1", allowReceive: true)

        XCTAssertEqual(firstEntered.wait(timeout: .now() + 2), .success)
        // Brief pause while first call is held: later calls for peer-1 must wait behind it.
        try? await Task.sleep(nanoseconds: 50_000_000)
        XCTAssertTrue(host.deviceMutationEvents.isEmpty)

        allowFirstFinish.signal()

        let deadline = Date().addingTimeInterval(2.0)
        while host.deviceMutationEvents.count < 4 && Date() < deadline {
            try? await Task.sleep(nanoseconds: 10_000_000)
        }
        XCTAssertEqual(
            host.deviceMutationEvents,
            [
                "send:peer-1:false",
                "send:peer-1:true",
                "recv:peer-1:false",
                "recv:peer-1:true",
            ]
        )
        store.detach()
    }
}
