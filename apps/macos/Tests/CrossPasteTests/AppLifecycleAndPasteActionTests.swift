import AppKit
import Carbon
import CrossPasteCore
import CrossPasteFFI
import Foundation
import XCTest

final class AppLifecycleAndPasteActionTests: XCTestCase {
    func testLaunchOptionsParsesMinimizeFlag() {
        XCTAssertFalse(LaunchOptions.parse(arguments: ["CrossPaste"]).startMinimized)
        XCTAssertTrue(LaunchOptions.parse(arguments: ["CrossPaste", "--minimize"]).startMinimized)
        XCTAssertTrue(LaunchOptions.parse(arguments: ["CrossPaste", "--other", "--minimize"]).startMinimized)
    }

    func testDirectCliRunnerParsesHeadlessAndSendFileArguments() {
        XCTAssertNil(DirectCliRunner.parse(arguments: ["CrossPaste"]))
        XCTAssertNil(DirectCliRunner.parse(arguments: ["CrossPaste", "--minimize"]))
        XCTAssertEqual(DirectCliRunner.parse(arguments: ["CrossPaste", "--headless"]), .headless)
        XCTAssertEqual(
            DirectCliRunner.parse(arguments: ["CrossPaste", "send-file", "42", "phone"]),
            .sendFile(pasteId: 42, peerId: "phone")
        )
        XCTAssertEqual(
            DirectCliRunner.parse(arguments: ["CrossPaste", "send-file", "0", "phone"]),
            .invalidSendFileUsage
        )
        XCTAssertEqual(
            DirectCliRunner.parse(arguments: ["CrossPaste", "send-file", "42", "  "]),
            .invalidSendFileUsage
        )
        XCTAssertEqual(
            DirectCliRunner.parse(arguments: ["CrossPaste", "send-file", "42"]),
            .invalidSendFileUsage
        )
    }

    func testLaunchOptionsDetectsLoginItemAppleEvent() {
        XCTAssertFalse(LaunchOptions.isLaunchedAsLoginItem(appleEvent: nil))

        let openEvent = NSAppleEventDescriptor(
            eventClass: AEEventClass(kCoreEventClass),
            eventID: AEEventID(kAEOpenApplication),
            targetDescriptor: nil,
            returnID: AEReturnID(kAutoGenerateReturnID),
            transactionID: AETransactionID(kAnyTransactionID)
        )
        XCTAssertFalse(LaunchOptions.isLaunchedAsLoginItem(appleEvent: openEvent))

        openEvent.setParam(
            NSAppleEventDescriptor(enumCode: OSType(keyAELaunchedAsLogInItem)),
            forKeyword: AEKeyword(keyAEPropData)
        )
        XCTAssertTrue(LaunchOptions.isLaunchedAsLoginItem(appleEvent: openEvent))

        let otherPropEvent = NSAppleEventDescriptor(
            eventClass: AEEventClass(kCoreEventClass),
            eventID: AEEventID(kAEOpenApplication),
            targetDescriptor: nil,
            returnID: AEReturnID(kAutoGenerateReturnID),
            transactionID: AETransactionID(kAnyTransactionID)
        )
        otherPropEvent.setParam(
            NSAppleEventDescriptor(enumCode: OSType(keyAELaunchedAsServiceItem)),
            forKeyword: AEKeyword(keyAEPropData)
        )
        XCTAssertFalse(LaunchOptions.isLaunchedAsLoginItem(appleEvent: otherPropEvent))
    }

    @MainActor
    func testPasteActionControllerAutoPastesWhenTrustedAndTargetFrontmost() {
        let host = FakeAppHost()
        let dispatcher = RecordingKeystrokeDispatcher()
        let controller = PasteActionController(
            permissionChecker: FakePermissionChecker(trusted: true),
            keystrokeDispatcher: dispatcher,
            focusRestoreDelay: .milliseconds(5),
            focusPollInterval: .milliseconds(5),
            focusRestoreTimeout: .milliseconds(50)
        )

        var order: [String] = []
        let exp = expectation(description: "auto paste completes")

        let accepted = controller.performPaste(
            pasteId: 42,
            mode: .default,
            host: host,
            onBeforeFocusRestore: { order.append("hide") },
            restoreFocus: {
                order.append("focus")
                return true
            },
            isTargetFrontmost: { true },
            onComplete: { result in
                XCTAssertEqual(result, .pastedAutomatically(pasteId: 42))
                order.append("done")
                exp.fulfill()
            }
        )
        XCTAssertTrue(accepted)

        wait(for: [exp], timeout: 2.0)
        XCTAssertEqual(order, ["hide", "focus", "done"])
        XCTAssertEqual(dispatcher.sendCount, 1)
        XCTAssertFalse(controller.isPasteInFlight)
    }

    @MainActor
    func testPasteActionControllerDegradesGracefullyWithoutAccessibilityPermission() {
        let host = FakeAppHost()
        let dispatcher = RecordingKeystrokeDispatcher()
        let controller = PasteActionController(
            permissionChecker: FakePermissionChecker(trusted: false),
            keystrokeDispatcher: dispatcher,
            focusRestoreDelay: .milliseconds(5)
        )

        let exp = expectation(description: "fallback completes")

        controller.performPaste(
            pasteId: 77,
            mode: .primaryOnly,
            host: host,
            onBeforeFocusRestore: {},
            restoreFocus: { true },
            isTargetFrontmost: { true },
            onComplete: { result in
                XCTAssertEqual(result, .copiedManualPasteRequired(pasteId: 77))
                exp.fulfill()
            }
        )

        wait(for: [exp], timeout: 2.0)
        XCTAssertEqual(dispatcher.sendCount, 0)
        XCTAssertEqual(host.lastPasteMode, .primaryOnly)
    }

    @MainActor
    func testPasteActionControllerFallsBackWhenTargetFocusCannotBeConfirmed() {
        let host = FakeAppHost()
        let dispatcher = RecordingKeystrokeDispatcher()
        let controller = PasteActionController(
            permissionChecker: FakePermissionChecker(trusted: true),
            keystrokeDispatcher: dispatcher,
            focusRestoreDelay: .milliseconds(5),
            focusPollInterval: .milliseconds(5),
            focusRestoreTimeout: .milliseconds(25)
        )

        // Case 1: activation request itself fails (missing/terminated target).
        let exp1 = expectation(description: "activation failed fallback")
        controller.performPaste(
            pasteId: 88,
            mode: .default,
            host: host,
            onBeforeFocusRestore: {},
            restoreFocus: { false },
            isTargetFrontmost: { false },
            onComplete: { result in
                XCTAssertEqual(result, .copiedManualPasteRequired(pasteId: 88))
                exp1.fulfill()
            }
        )
        wait(for: [exp1], timeout: 2.0)
        XCTAssertEqual(dispatcher.sendCount, 0)

        // Case 2: activation requested, but user switches away before Cmd+V dispatch.
        let exp2 = expectation(description: "frontmost lost fallback")
        var checkCount = 0
        controller.performPaste(
            pasteId: 89,
            mode: .default,
            host: host,
            onBeforeFocusRestore: {},
            restoreFocus: { true },
            isTargetFrontmost: {
                checkCount += 1
                // Frontmost during initial check, then lost before final dispatch.
                return checkCount == 1
            },
            onComplete: { result in
                XCTAssertEqual(result, .copiedManualPasteRequired(pasteId: 89))
                exp2.fulfill()
            }
        )
        wait(for: [exp2], timeout: 2.0)
        XCTAssertEqual(dispatcher.sendCount, 0)
    }

    @MainActor
    func testPasteActionControllerRejectsOverlappingPasteWhileInFlight() {
        let host = FakeAppHost()
        let dispatcher = RecordingKeystrokeDispatcher()
        let controller = PasteActionController(
            permissionChecker: FakePermissionChecker(trusted: true),
            keystrokeDispatcher: dispatcher,
            focusRestoreDelay: .milliseconds(30),
            focusPollInterval: .milliseconds(5),
            focusRestoreTimeout: .milliseconds(50)
        )

        let exp = expectation(description: "first paste completes")
        let firstAccepted = controller.performPaste(
            pasteId: 21,
            mode: .default,
            host: host,
            onBeforeFocusRestore: {},
            restoreFocus: { true },
            isTargetFrontmost: { true },
            onComplete: { result in
                XCTAssertEqual(result, .pastedAutomatically(pasteId: 21))
                exp.fulfill()
            }
        )
        let secondAccepted = controller.performPaste(
            pasteId: 22,
            mode: .default,
            host: host,
            onBeforeFocusRestore: {},
            restoreFocus: { true },
            isTargetFrontmost: { true },
            onComplete: { _ in
                XCTFail("Overlapping second paste must be rejected while first is in flight")
            }
        )

        XCTAssertTrue(firstAccepted)
        XCTAssertFalse(secondAccepted)

        wait(for: [exp], timeout: 2.0)
        XCTAssertEqual(host.writtenPasteIds, [21])
        XCTAssertEqual(dispatcher.sendCount, 1)
        XCTAssertFalse(controller.isPasteInFlight)
    }

    func testLifecycleControllerHandlesAlreadyRunningAndIdempotentShutdown() {
        let alreadyRunning = AppLifecycleController {
            throw CrossPasteError.AlreadyRunning(runningPid: "4321")
        }
        let exp1 = expectation(description: "already running reported")
        alreadyRunning.start { state in
            if case let .alreadyRunning(pid) = state {
                XCTAssertEqual(pid, "4321")
            } else {
                XCTFail("Expected alreadyRunning state, got \(state)")
            }
            exp1.fulfill()
        }
        wait(for: [exp1], timeout: 2.0)

        let host = FakeAppHost()
        let running = AppLifecycleController { host }
        let exp2 = expectation(description: "running reported")
        running.start { state in
            if case .running = state {
                exp2.fulfill()
            } else {
                XCTFail("Expected running state")
            }
        }
        wait(for: [exp2], timeout: 2.0)

        running.shutdownSynchronously()
        running.shutdownSynchronously()
        XCTAssertEqual(host.shutdownCount, 1)
    }

    func testTrayIconLoaderLoadsTemplateMenuBarIcon() throws {
        let icon = try XCTUnwrap(TrayIconLoader.loadMenuBarIcon())
        XCTAssertTrue(icon.isTemplate, "macOS menu bar tray icon must be a template image")
        XCTAssertEqual(icon.size, TrayIconLoader.iconPointSize)
        XCTAssertEqual(icon.accessibilityDescription, "CrossPaste")
    }

    func testStatusBarClickRouterPrimaryTogglesPanelAndSecondaryOpensMenu() {
        XCTAssertEqual(
            StatusBarClickRouter.action(for: .leftMouseUp, modifierFlags: []),
            .togglePanel
        )
        XCTAssertEqual(
            StatusBarClickRouter.action(for: .leftMouseDown, modifierFlags: []),
            .togglePanel
        )
        XCTAssertEqual(
            StatusBarClickRouter.action(for: nil, modifierFlags: []),
            .togglePanel
        )
        XCTAssertEqual(
            StatusBarClickRouter.action(for: .rightMouseUp, modifierFlags: []),
            .showMenu
        )
        XCTAssertEqual(
            StatusBarClickRouter.action(for: .rightMouseDown, modifierFlags: []),
            .showMenu
        )
        XCTAssertEqual(
            StatusBarClickRouter.action(for: .leftMouseUp, modifierFlags: [.control]),
            .showMenu
        )
    }

    func testAppIconLoaderLoadsFullColorMacAppIcon() throws {
        let icon = try XCTUnwrap(AppIconLoader.loadAppIcon())
        XCTAssertTrue(icon.isValid)
        XCTAssertFalse(icon.isTemplate)
        XCTAssertGreaterThan(icon.size.width, 0)
        XCTAssertGreaterThan(icon.size.height, 0)
    }

    func testBrandGithubIconRendersAndFakeHostVersionIs3_0_0() {
        XCTAssertEqual(FakeAppHost().appVersion(), "3.0.0")
        XCTAssertNotNil(CrossPasteIcon.brandGithub.nsImage(size: 18))
    }

    func testAnimatedCrossPasteGlyphGeometryMatchesSixStrokesAndPositiveLengths() {
        let geometry = CrossPasteGlyphMetrics.geometry
        XCTAssertEqual(geometry.strokes.count, 6)
        XCTAssertTrue(geometry.strokes.allSatisfy { $0.length > 0 })
        XCTAssertGreaterThan(geometry.totalLength, 2500)
        XCTAssertGreaterThan(geometry.shoulderAt, 0)
        XCTAssertLessThan(geometry.shoulderAt, geometry.totalLength)
    }
}
