import AppKit
import ApplicationServices
import Cocoa
import CoreGraphics
import ImageIO
import Network
import QuickLookThumbnailing
import Security
import UserNotifications

@_cdecl("getPasteboardChangeCount")
public func getPasteboardChangeCount() -> Int {
    return NSPasteboard.general.changeCount
}

// Returns all distinct pasteboard type identifiers for the current pasteboard
// joined by '\n', or nil when the pasteboard has already moved past
// expectedChangeCount. Keeping classification in Kotlin lets all desktop
// platforms share one extensible rule set without changing the Swift ABI.
@_cdecl("getPasteboardTypes")
public func getPasteboardTypes(expectedChangeCount: Int) -> UnsafePointer<CChar>? {
    let pasteboard = NSPasteboard.general
    guard pasteboard.changeCount == expectedChangeCount else { return nil }
    var seen = Set<String>()
    var types = [String]()
    if let items = pasteboard.pasteboardItems {
        for item in items {
            for type in item.types {
                let raw = type.rawValue
                if seen.insert(raw).inserted {
                    types.append(raw)
                }
            }
        }
    }
    return UnsafePointer<CChar>(strdup(types.joined(separator: "\n")))
}

// Reads raw bytes for the requested NSPasteboard type while verifying that
// the pasteboard changeCount matches expectedChangeCount both before and
// after reading. Returns a malloc'd buffer (caller frees via free) and writes
// its byte length to outLength, or returns nil when unavailable.
@_cdecl("getPasteboardData")
public func getPasteboardData(
    expectedChangeCount: Int32,
    typeName: UnsafePointer<CChar>,
    outLength: UnsafeMutablePointer<Int32>
) -> UnsafeMutableRawPointer? {
    outLength.pointee = 0
    let pasteboard = NSPasteboard.general
    let expected = Int(expectedChangeCount)
    guard pasteboard.changeCount == expected else { return nil }
    let pbType = NSPasteboard.PasteboardType(String(cString: typeName))
    guard let data = pasteboard.data(forType: pbType) else { return nil }
    guard pasteboard.changeCount == expected else { return nil }
    guard !data.isEmpty, data.count <= Int(Int32.max) else { return nil }
    guard let buffer = malloc(data.count) else { return nil }
    data.copyBytes(to: buffer.assumingMemoryBound(to: UInt8.self), count: data.count)
    outLength.pointee = Int32(data.count)
    return buffer
}

// MARK: - Lazy file pasteboard support (NSPasteboardItemDataProvider)

private var provideDataCallCount: Int32 = 0
private var activeProviders: [LazyFilePasteboardProvider] = []
private let pasteboardWriteLock = NSLock()

class LazyFilePasteboardProvider: NSObject, NSPasteboardItemDataProvider {
    private let pathProvider: () -> String?

    init(pathProvider: @escaping () -> String?) {
        self.pathProvider = pathProvider
        super.init()
    }

    func pasteboard(_ pasteboard: NSPasteboard?, item: NSPasteboardItem, provideDataForType type: NSPasteboard.PasteboardType) {
        if type == .fileURL, let path = pathProvider() {
            provideDataCallCount += 1
            let url = URL(fileURLWithPath: path)
            item.setString(url.absoluteString, forType: .fileURL)
        }
    }

    func pasteboardFinishedWithDataProvider(_ pasteboard: NSPasteboard) {
    }
}

@_cdecl("writeFilesToPasteboard")
public func writeFilesToPasteboard(
    count: Int32,
    resolver: @convention(c) (Int32, UnsafeMutablePointer<CChar>, Int32) -> Int32
) -> Int {
    guard count > 0 else { return -1 }

    let pasteboard = NSPasteboard.general
    pasteboardWriteLock.lock()
    defer { pasteboardWriteLock.unlock() }

    pasteboard.clearContents()

    activeProviders.removeAll()

    var items: [NSPasteboardItem] = []
    for i: Int32 in 0..<count {
        let index = i
        let pathProvider = { () -> String? in
            let bufferSize: Int32 = 4096
            let buffer = UnsafeMutablePointer<CChar>.allocate(capacity: Int(bufferSize))
            defer { buffer.deallocate() }
            let length = resolver(index, buffer, bufferSize)
            guard length >= 0 else { return nil }
            return String(cString: buffer)
        }
        let provider = LazyFilePasteboardProvider(pathProvider: pathProvider)
        activeProviders.append(provider)

        let item = NSPasteboardItem()
        // Lazy: data is provided via callback only when the pasteboard consumer reads it
        item.setDataProvider(provider, forTypes: [.fileURL])
        // Eager: mark as CrossPaste to prevent self-consumption in the polling loop
        item.setData(Data(), forType: NSPasteboard.PasteboardType("com.crosspaste"))
        items.append(item)
    }

    let success = pasteboard.writeObjects(items)
    return success ? pasteboard.changeCount : -1
}

// Writes file paths directly via NSPasteboard.clearContents() + writeObjects(_:)
// so each file is a clean NSPasteboardItem with public.file-url on item[0..n-1].
// Avoids OpenJDK/JBR CClipboard's declareTypes + writeObjects mix, which leaves
// an empty legacy item[0] (without public.file-url) and a declared-but-empty
// text/uri-list type ahead of the actual file URL item.
@_cdecl("writeFilePathsToPasteboard")
public func writeFilePathsToPasteboard(
    paths: UnsafePointer<UnsafePointer<CChar>?>?,
    count: Int32,
    plainText: UnsafePointer<CChar>?
) -> Int {
    guard let paths = paths, count > 0 else { return -1 }

    let crosspasteType = NSPasteboard.PasteboardType("com.crosspaste")
    let text = plainText.map { String(cString: $0) }

    var items: [NSPasteboardItem] = []
    items.reserveCapacity(Int(count))

    for i in 0..<Int(count) {
        guard let cPath = paths[i] else { continue }
        let path = String(cString: cPath)
        guard !path.isEmpty else { continue }

        let url = URL(fileURLWithPath: path)
        let item = NSPasteboardItem()
        item.setString(url.absoluteString, forType: .fileURL)
        if items.isEmpty, let text = text {
            item.setString(text, forType: .string)
        }
        item.setData(Data(), forType: crosspasteType)
        items.append(item)
    }

    guard !items.isEmpty else { return -1 }

    let pasteboard = NSPasteboard.general
    pasteboardWriteLock.lock()
    defer { pasteboardWriteLock.unlock() }

    pasteboard.clearContents()
    activeProviders.removeAll()

    let success = pasteboard.writeObjects(items)
    return success ? pasteboard.changeCount : -1
}

@_cdecl("getProvideDataCallCount")
public func getProvideDataCallCount() -> Int32 {
    return provideDataCallCount
}

@_cdecl("resetProvideDataCallCount")
public func resetProvideDataCallCount() {
    provideDataCallCount = 0
}

@_cdecl("getPassword")
public func getPassword(service: UnsafePointer<CChar>, account: UnsafePointer<CChar>) -> UnsafePointer<CChar>? {
    let serviceString = String(cString: service)
    let accountString = String(cString: account)

    let query: [String: Any] = [
        kSecClass as String: kSecClassGenericPassword,
        kSecAttrService as String: serviceString,
        kSecAttrAccount as String: accountString,
        kSecReturnData as String: kCFBooleanTrue!,
        kSecMatchLimit as String: kSecMatchLimitOne
    ]

    var item: CFTypeRef?
    let status = SecItemCopyMatching(query as CFDictionary, &item)

    guard status == errSecSuccess else { return nil }

    if let data = item as? Data, let password = String(data: data, encoding: .utf8) {
        return UnsafePointer<CChar>(strdup(password))
    }

    return nil
}

@_cdecl("setPassword")
public func setPassword(service: UnsafePointer<CChar>, account: UnsafePointer<CChar>, password: UnsafePointer<CChar>) -> Bool {
    let serviceString = String(cString: service)
    let accountString = String(cString: account)
    let passwordString = String(cString: password)

    let passwordData = passwordString.data(using: .utf8)!

    let query: [String: Any] = [
        kSecClass as String: kSecClassGenericPassword,
        kSecAttrService as String: serviceString,
        kSecAttrAccount as String: accountString,
        kSecValueData as String: passwordData,
        kSecAttrAccessible as String: kSecAttrAccessibleWhenUnlocked
    ]

    // Try to add the item to the keychain
    let status = SecItemAdd(query as CFDictionary, nil)

    if status == errSecDuplicateItem {
        // Entry already exists, update it instead
        let searchQuery: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: serviceString,
            kSecAttrAccount as String: accountString
        ]
        let updateFields: [String: Any] = [
            kSecValueData as String: passwordData
        ]
        let updateStatus = SecItemUpdate(searchQuery as CFDictionary, updateFields as CFDictionary)
        return updateStatus == errSecSuccess
    }

    return status == errSecSuccess
}

@_cdecl("updatePassword")
public func updatePassword(service: UnsafePointer<CChar>, account: UnsafePointer<CChar>, newPassword: UnsafePointer<CChar>) -> Bool {
    let serviceString = String(cString: service)
    let accountString = String(cString: account)
    let newPasswordString = String(cString: newPassword)

    let query: [String: Any] = [
        kSecClass as String: kSecClassGenericPassword,
        kSecAttrService as String: serviceString,
        kSecAttrAccount as String: accountString
    ]

    let updateFields: [String: Any] = [
        kSecValueData as String: newPasswordString.data(using: .utf8)!
    ]

    let status = SecItemUpdate(query as CFDictionary, updateFields as CFDictionary)

    return status == errSecSuccess
}

@_cdecl("deletePassword")
public func deletePassword(service: UnsafePointer<CChar>, account: UnsafePointer<CChar>) -> Bool {
    let serviceString = String(cString: service)
    let accountString = String(cString: account)

    let query: [String: Any] = [
        kSecClass as String: kSecClassGenericPassword,
        kSecAttrService as String: serviceString,
        kSecAttrAccount as String: accountString
    ]

    let status = SecItemDelete(query as CFDictionary)

    return status == errSecSuccess
}

@_cdecl("getComputerName")
public func getComputerName() -> UnsafePointer<CChar>? {
    if let computerName = Host.current().localizedName {
        return UnsafePointer<CChar>(strdup(computerName))
    }
    return nil
}

@_cdecl("getHardwareUUID")
public func getHardwareUUID() -> UnsafePointer<CChar>? {
    if let uuid = IOPlatformUUID() {
        return UnsafePointer<CChar>(strdup(uuid))
    }
    return nil
}

private func IOPlatformUUID() -> String? {
    let platformExpert = IOServiceGetMatchingService(kIOMasterPortDefault,
                                                     IOServiceMatching("IOPlatformExpertDevice"))
    defer { IOObjectRelease(platformExpert) }

    guard platformExpert != 0 else { return nil }
    guard let serialNumberAsCFString = IORegistryEntryCreateCFProperty(platformExpert,
                                                                       "IOPlatformUUID" as CFString,
                                                                       kCFAllocatorDefault,
                                                                       0).takeRetainedValue() as? String else { return nil }
    return serialNumberAsCFString
}

private func bundleDisplayName(bundle: Bundle, url: URL) -> String {
    return (bundle.localizedInfoDictionary?["CFBundleDisplayName"] as? String)
        ?? (bundle.infoDictionary?["CFBundleDisplayName"] as? String)
        ?? (bundle.localizedInfoDictionary?["CFBundleName"] as? String)
        ?? (bundle.infoDictionary?["CFBundleName"] as? String)
        ?? url.deletingPathExtension().lastPathComponent
}

private func resolveAppName(forBundleIdentifier bundleId: String) -> String? {
    if let running = NSRunningApplication.runningApplications(withBundleIdentifier: bundleId).first,
       let name = running.localizedName {
        return name
    }
    if let url = NSWorkspace.shared.urlForApplication(withBundleIdentifier: bundleId),
       let bundle = Bundle(url: url) {
        return bundleDisplayName(bundle: bundle, url: url)
    }
    return nil
}

// Resolves the app that wrote the current pasteboard when it declared one via
// org.nspasteboard.source (a bundle identifier per nspasteboard.org). Guards
// against races by checking expectedChangeCount first. Returns
// "bundleIdentifier\nlocalizedName" like getCurrentActiveAppInfo, or nil when
// absent, stale, or the bundle cannot be resolved.
@_cdecl("getPasteboardSourceAppInfo")
public func getPasteboardSourceAppInfo(expectedChangeCount: Int) -> UnsafePointer<CChar>? {
    let pasteboard = NSPasteboard.general
    guard pasteboard.changeCount == expectedChangeCount,
          let items = pasteboard.pasteboardItems else { return nil }
    let sourceType = NSPasteboard.PasteboardType("org.nspasteboard.source")
    for item in items {
        guard let raw = item.string(forType: sourceType) else { continue }
        let bundleId = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !bundleId.isEmpty else { continue }
        if let name = resolveAppName(forBundleIdentifier: bundleId) {
            return UnsafePointer<CChar>(strdup("\(bundleId)\n\(name)"))
        }
    }
    return nil
}

// Names an app bundle on disk the way NSRunningApplication.localizedName names it
// once running, so a picked app matches later clipboard attributions.
// Returns "bundleIdentifier\nlocalizedName" or nil when the path is not a bundle.
@_cdecl("getAppInfoAtPath")
public func getAppInfoAtPath(path: UnsafePointer<CChar>) -> UnsafePointer<CChar>? {
    let url = URL(fileURLWithPath: String(cString: path))
    guard let bundle = Bundle(url: url), let bundleId = bundle.bundleIdentifier else { return nil }
    let name = bundleDisplayName(bundle: bundle, url: url)
    return UnsafePointer<CChar>(strdup("\(bundleId)\n\(name)"))
}

// Renders the Finder icon of the app at appPath to a 256 px PNG. Works for apps
// that are not running, unlike saveAppIcon below.
@_cdecl("saveAppIconAtPath")
public func saveAppIconAtPath(appPath: UnsafePointer<CChar>, iconPath: UnsafePointer<CChar>) -> Bool {
    let icon = NSWorkspace.shared.icon(forFile: String(cString: appPath))
    let side = 256
    guard let rep = NSBitmapImageRep(
        bitmapDataPlanes: nil,
        pixelsWide: side,
        pixelsHigh: side,
        bitsPerSample: 8,
        samplesPerPixel: 4,
        hasAlpha: true,
        isPlanar: false,
        colorSpaceName: .deviceRGB,
        bytesPerRow: 0,
        bitsPerPixel: 0
    ) else { return false }
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
    icon.draw(in: NSRect(x: 0, y: 0, width: side, height: side),
              from: .zero,
              operation: .copy,
              fraction: 1.0)
    NSGraphicsContext.restoreGraphicsState()
    guard let data = rep.representation(using: .png, properties: [:]) else { return false }
    do {
        try data.write(to: URL(fileURLWithPath: String(cString: iconPath)))
        return true
    } catch {
        return false
    }
}

@_cdecl("saveAppIcon")
public func saveAppIcon(bundleIdentifier: UnsafePointer<CChar>, path: UnsafePointer<CChar>) {
    let bundleIdentifierString = String(cString: bundleIdentifier)
    let filePath = String(cString: path)

    if let app = NSRunningApplication.runningApplications(withBundleIdentifier: bundleIdentifierString).first {
        if let icon = app.icon, let tiffData = icon.tiffRepresentation {
            let bitmapImage = NSBitmapImageRep(data: tiffData)
            if let data = bitmapImage?.representation(using: .png, properties: [:]) {
                do {
                    try data.write(to: URL(fileURLWithPath: filePath))
                } catch {
                    print("Failed to write icon data to file: \(error)")
                }
            }
        }
    }
}

@_cdecl("mainToBack")
public func mainToBack(
    appName: UnsafePointer<CChar>
) {
    let appNameString = String(cString: appName)
    DispatchQueue.main.async {
        hideWindowAndActivateApp(hideTitle: "CrossPaste", appName: appNameString)
    }
}

@_cdecl("searchToBack")
public func searchToBack(
    appName: UnsafePointer<CChar>
) {
    let appNameString = String(cString: appName)
    DispatchQueue.main.async {
        hideWindowAndActivateApp(hideTitle: "CrossPaste Search", appName: appNameString)
    }
}

private func hideWindowAndActivateApp(hideTitle: String, appName: String) {
    let windows = NSApplication.shared.windows
    for window in windows {
        if window.title == hideTitle {
            if NSApp.isActive {
                window.orderBack(nil)
                NSApp.hide(nil)
            }
            break
        }
    }

    let apps = NSRunningApplication.runningApplications(withBundleIdentifier: appName)
    if let app = apps.first {
        app.activate(options: [.activateIgnoringOtherApps])
    }
}

// A positive levelOffset keeps the window above the other pop-up-menu-level windows,
// whatever order they are brought to the front in.
@_cdecl("setWindowLevelPopUpMenu")
public func setWindowLevelPopUpMenu(_ rawPtr: UnsafeRawPointer?, levelOffset: Int32) {
    guard let rawPtr = rawPtr else { return }

    let window = Unmanaged<NSWindow>.fromOpaque(rawPtr).takeUnretainedValue()

    DispatchQueue.main.async {
        if window.windowNumber <= 0 {
            return
        }

        let popUpMenuLevel = CGWindowLevelForKey(.popUpMenuWindow)
        window.level = NSWindow.Level(rawValue: Int(popUpMenuLevel) + Int(levelOffset))
        window.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
    }
}

@_cdecl("makeWindowNonActivating")
public func makeWindowNonActivating(_ rawPtr: UnsafeRawPointer?) {
    guard let rawPtr = rawPtr else { return }

    let window = Unmanaged<NSWindow>.fromOpaque(rawPtr).takeUnretainedValue()

    DispatchQueue.main.async {
        // Only NSPanel accepts the flag. AWT allocates a panel for windows whose root pane
        // carries Window.hidesOnDeactivate, so reset that side effect: a non-activating
        // panel is clicked while the app is inactive and must stay on screen then.
        guard window is NSPanel else { return }
        window.styleMask.insert(.nonactivatingPanel)
        // AppKit derives its private preventsActivation flag from the style mask only at
        // init. Setting the bit afterwards (all AWT allows) leaves the flag off on macOS 27,
        // so a click still activates CrossPaste and the simulated Cmd+V lands in CrossPaste
        // instead of the target app. The private setter is used deliberately (#5283).
        let preventsActivation = NSSelectorFromString("_setPreventsActivation:")
        if window.responds(to: preventsActivation), let imp = window.method(for: preventsActivation) {
            typealias SetPreventsActivation = @convention(c) (AnyObject, Selector, Bool) -> Void
            unsafeBitCast(imp, to: SetPreventsActivation.self)(window, preventsActivation, true)
        } else {
            NSLog("CrossPaste: _setPreventsActivation: unavailable, clicks on the panel will activate the app")
        }
        window.hidesOnDeactivate = false
        // Must follow the line above, which flips canHide back to true on NSPanel. Without
        // it NSApp.hide in searchToBack/mainToBack hides the panel until the next activation.
        window.canHide = false
    }
}

#if arch(arm64)
@available(macOS 26.0, *)
private func setupLiquidGlass(containerView: NSView, contentView: NSView, identifier: NSUserInterfaceItemIdentifier) {
    let glassContainer = NSGlassEffectContainerView(frame: containerView.bounds)
    glassContainer.autoresizingMask = [.width, .height]
    glassContainer.identifier = identifier

    let glassView = NSGlassEffectView(frame: glassContainer.bounds)
    glassView.autoresizingMask = [.width, .height]

    glassContainer.addSubview(glassView)
    containerView.addSubview(glassContainer, positioned: .below, relativeTo: contentView)
}
#endif

private func setupFallbackBlur(containerView: NSView, contentView: NSView, identifier: NSUserInterfaceItemIdentifier) {
    let blurView = NSVisualEffectView(frame: containerView.bounds)
    blurView.autoresizingMask = [.width, .height]
    blurView.blendingMode = .behindWindow

    if let specificMaterial = NSVisualEffectView.Material(rawValue: 26) {
        blurView.material = specificMaterial
    } else {
        blurView.material = .hudWindow
    }
    blurView.identifier = identifier
    containerView.addSubview(blurView, positioned: .below, relativeTo: contentView)
}

@_cdecl("applyAcrylicBackground")
public func applyAcrylicBackground(_ rawPtr: UnsafeRawPointer?, _ isDark: Bool) {
    guard let rawPtr = rawPtr else { return }
    let window = Unmanaged<NSWindow>.fromOpaque(rawPtr).takeUnretainedValue()

    DispatchQueue.main.async {
        if window.windowNumber <= 0 {
            return
        }

        window.appearance = nil
        window.appearance = NSAppearance(named: isDark ? .vibrantDark : .vibrantLight)

        window.isOpaque = false
        window.backgroundColor = .clear
        window.titlebarAppearsTransparent = true
        window.styleMask.insert(.fullSizeContentView)

        guard let contentView = window.contentView,
              let containerView = contentView.superview
        else {
            return
        }

        contentView.wantsLayer = true
        contentView.layer?.backgroundColor = NSColor.clear.cgColor

        let kLayerId = NSUserInterfaceItemIdentifier("CrossPasteBackgroundLayer")
        containerView.subviews.filter { $0.identifier == kLayerId }.forEach { $0.removeFromSuperview() }

        #if arch(arm64)
        if #available(macOS 26.0, *) {
            setupLiquidGlass(containerView: containerView, contentView: contentView, identifier: kLayerId)
        } else {
            setupFallbackBlur(containerView: containerView, contentView: contentView, identifier: kLayerId)
        }
        #else
        setupFallbackBlur(containerView: containerView, contentView: contentView, identifier: kLayerId)
        #endif
    }
}

@_cdecl("getCurrentActiveAppInfo")
public func getCurrentActiveAppInfo() -> UnsafePointer<CChar>? {
    if let currentApp = NSWorkspace.shared.frontmostApplication {
        if let bundleIdentifier = currentApp.bundleIdentifier, let localizedName = currentApp.localizedName {
            return UnsafePointer<CChar>(strdup("\(bundleIdentifier)\n\(localizedName)"))
        }
    }
    return nil
}

// Callers on the AWT EDT must not block on the main thread: during activation
// changes AppKit can be waiting on the EDT itself, and the two threads then stall
// each other for a full second. The state is mirrored from the main thread instead.
private final class ApplicationActiveMonitor {
    private let lock = NSLock()
    private var active: Bool?

    init() {
        DispatchQueue.main.async { [self] in
            // The notification center retains block-based observer tokens until they
            // are removed; this monitor lives for the whole process, so the returned
            // tokens are intentionally discarded.
            for (name, value) in [
                (NSApplication.didBecomeActiveNotification, true),
                // willResignActive is posted before the key window resigns, hence before
                // AWT can queue the focus-loss event that reads this cache. Mirroring it
                // closes the window where a recheck could still observe the old `true`.
                (NSApplication.willResignActiveNotification, false),
                (NSApplication.didResignActiveNotification, false),
            ] {
                NotificationCenter.default.addObserver(forName: name, object: nil, queue: nil) { [self] _ in
                    set(value)
                }
            }
            set(NSApp?.isActive ?? false)
        }
    }

    private func set(_ value: Bool) {
        lock.lock()
        active = value
        lock.unlock()
    }

    /// Nil until the observers are registered on the main thread.
    var isActive: Bool? {
        lock.lock()
        defer { lock.unlock() }
        return active
    }
}

private let applicationActiveMonitor = ApplicationActiveMonitor()

@_cdecl("isApplicationActive")
public func isApplicationActive() -> Int32 {
    if Thread.isMainThread {
        return (NSApp?.isActive ?? false) ? 1 : 0
    }
    if let active = applicationActiveMonitor.isActive {
        return active ? 1 : 0
    }
    return DispatchQueue.main.sync { (NSApp?.isActive ?? false) ? 1 : 0 }
}

// Whether another app's ordinary window fills the display holding the given rect exactly,
// as a full-screen app or video does. The rect is in global top-left coordinates in points,
// which is what AWT uses. Any matching window counts, not only the frontmost: a full-screen
// browser keeps small toolbar windows in front. Outside full screen the menu bar keeps
// ordinary windows from covering a whole display. Bounds need no screen recording access.
@_cdecl("isFullScreenAppOnDisplay")
public func isFullScreenAppOnDisplay(_ x: Double, _ y: Double, _ width: Double, _ height: Double) -> Int32 {
    var display: CGDirectDisplayID = 0
    var count: UInt32 = 0
    let center = CGPoint(x: x + width / 2, y: y + height / 2)
    guard CGGetDisplaysWithPoint(center, 1, &display, &count) == .success, count > 0 else { return 0 }
    let displayBounds = CGDisplayBounds(display)

    let options: CGWindowListOption = [.optionOnScreenOnly, .excludeDesktopElements]
    guard let windows = CGWindowListCopyWindowInfo(options, kCGNullWindowID) as? [[String: Any]] else {
        return 0
    }
    let ownPid = ProcessInfo.processInfo.processIdentifier
    let fullScreen = windows.contains { info in
        guard (info[kCGWindowLayer as String] as? Int) == 0,
              (info[kCGWindowOwnerPID as String] as? Int32) != ownPid,
              let boundsInfo = info[kCGWindowBounds as String] as? NSDictionary,
              let bounds = CGRect(dictionaryRepresentation: boundsInfo)
        else { return false }
        return bounds == displayBounds
    }
    return fullScreen ? 1 : 0
}

@_cdecl("isPointerOnStatusItem")
public func isPointerOnStatusItem() -> Int32 {
    // macOS 27 deactivates the app before it forwards the status item mouse-down,
    // so the click event arrives too late. Hardware state is already current:
    // the button is down over the icon. Requiring the press keeps Cmd+Tab while
    // hovering the icon a real dismissal.
    //
    // The press is sampled before hopping to the main thread, so keyboard-driven
    // focus changes never wait on AppKit. NSEvent's class-level hardware queries
    // read the window server's current device state and touch no AppKit objects;
    // AppKit does not document them as main-thread-only, so this read is
    // intentionally done off the main thread.
    guard NSEvent.pressedMouseButtons & 1 != 0 else { return 0 }
    if !Thread.isMainThread {
        return DispatchQueue.main.sync { isPointerOnStatusItem() }
    }
    let pointer = NSEvent.mouseLocation
    let onStatusItem = (NSApp?.windows ?? []).contains { window in
        NSStringFromClass(type(of: window)) == "NSStatusBarWindow" &&
            window.isVisible &&
            window.frame.contains(pointer)
    }
    return onStatusItem ? 1 : 0
}

@_cdecl("getRunningApplications")
public func getRunningApplications() -> UnsafePointer<CChar>? {
    let apps = NSWorkspace.shared.runningApplications
    var result = [String]()
    for app in apps {
        guard app.activationPolicy == .regular,
              let bundleId = app.bundleIdentifier,
              let name = app.localizedName else { continue }
        result.append("\(bundleId)\n\(name)")
    }
    if result.isEmpty { return nil }
    return UnsafePointer<CChar>(strdup(result.joined(separator: "\n\n")))
}

// Switches the activation policy only; returns whether it changed. Callers decide
// whether to re-activate (switching to .accessory deactivates an active app).
private func applyActivationPolicy(showDockIcon: Bool) -> Bool {
    let app = NSApplication.shared
    let targetPolicy: NSApplication.ActivationPolicy = showDockIcon ? .regular : .accessory
    if app.activationPolicy() != targetPolicy {
        app.setActivationPolicy(targetPolicy)
        return true
    }
    return false
}

@_cdecl("bringToFront")
public func bringToFront(windowTitle: UnsafePointer<CChar>, showDockIcon: Int32) {
    let title = String(cString: windowTitle)
    DispatchQueue.main.async {
        let app = NSApplication.shared
        // Switch the policy before activating: demoting to .accessory deactivates the
        // app, and doing it after the window became key would dismiss that window.
        _ = applyActivationPolicy(showDockIcon: showDockIcon != 0)
        app.activate(ignoringOtherApps: true)
        let windows = app.windows
        for window in windows {
            if window.title == title {
                window.makeKeyAndOrderFront(nil)
                window.orderFrontRegardless()
                window.makeKey()
                break
            }
        }
    }
}

@_cdecl("setDockIconVisibility")
public func setDockIconVisibility(showDockIcon: Int32, restoreActivation: Int32) {
    DispatchQueue.main.async {
        // Only restore the activation the policy switch itself took away (demoting to
        // .accessory deactivates an active app, dropping the settings window focus
        // mid-toggle). If the app is already inactive — e.g. the user closed the
        // window and switched away before this async block ran — never steal focus.
        // Callers demoting because the main window hid pass restoreActivation = 0:
        // focus belongs to the previous app then (it may be a paste target).
        let wasActive = NSApp.isActive
        if applyActivationPolicy(showDockIcon: showDockIcon != 0) && wasActive && restoreActivation != 0 {
            NSApplication.shared.activate(ignoringOtherApps: true)
        }
    }
}

@_cdecl("setAboutMenuItemTitle")
public func setAboutMenuItemTitle(title: UnsafePointer<CChar>) {
    let titleString = String(cString: title)
    DispatchQueue.main.async {
        // AWT builds the application menu once and moves the same NSMenu into every
        // window's menu bar, so retitling its first item ("About <app>") sticks
        // across window switches. The item keeps whatever action AWT installed
        // (the java.awt.Desktop about handler once one is set).
        // Match AWT's _aboutMenuHandler action (falling back to index 0 only if it
        // is not a separator) so we never retitle "Services" if the About item is
        // ever removed from the menu.
        guard let appMenu = NSApp.mainMenu?.items.first?.submenu else {
            return
        }
        let aboutSelector = Selector(("_aboutMenuHandler"))
        let aboutItem =
            appMenu.items.first(where: { $0.action == aboutSelector })
            ?? appMenu.items.first.flatMap { $0.isSeparatorItem ? nil : $0 }
        aboutItem?.title = titleString
    }
}

@_cdecl("simulatePasteCommand")
public func simulatePasteCommand(keyCodesPointer: UnsafePointer<Int32>, count: Int) {
    if (count <= 0) {
        return
    }

    let keyCodes = UnsafeBufferPointer(start: keyCodesPointer, count: count)

    // Modifiers travel only as flags on the key events, never as key events of their
    // own: posting Command down/up would rewrite the session's modifier state under a
    // user still holding Command. The device bits mark the left-hand key, as hardware does.
    var flags = CGEventFlags()
    var keys: [CGKeyCode] = []
    for keyCode in keyCodes {
        switch keyCode {
        case 55:  // Command key
            flags.insert([.maskCommand, CGEventFlags(rawValue: 0x08)])
        case 56:  // Shift key
            flags.insert([.maskShift, CGEventFlags(rawValue: 0x02)])
        case 58:  // Option key
            flags.insert([.maskAlternate, CGEventFlags(rawValue: 0x20)])
        case 59:  // Control key
            flags.insert([.maskControl, CGEventFlags(rawValue: 0x01)])
        default:
            keys.append(CGKeyCode(UInt16(keyCode)))
        }
    }

    let source = CGEventSource(stateID: .combinedSessionState)
    // Hold back the user's own key presses while the shortcut goes out, so they
    // cannot slip in between and change it
    source?.setLocalEventsFilterDuringSuppressionState(
        [.permitLocalMouseEvents, .permitSystemDefinedEvents],
        state: .eventSuppressionStateSuppressionInterval
    )

    for keyCode in keys {
        if let keyDown = CGEvent(keyboardEventSource: source, virtualKey: keyCode, keyDown: true) {
            keyDown.flags = flags
            keyDown.post(tap: .cghidEventTap)
        }
    }

    for keyCode in keys.reversed() {
        if let keyUp = CGEvent(keyboardEventSource: source, virtualKey: keyCode, keyDown: false) {
            keyUp.flags = flags
            keyUp.post(tap: .cghidEventTap)
        }
    }
}

@_cdecl("checkAccessibilityPermissions")
public func checkAccessibilityPermissions() -> Bool {
    let checkOptionPrompt = kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String
    let options = [checkOptionPrompt: false] as CFDictionary
    let accessEnabled = AXIsProcessTrustedWithOptions(options)

    return accessEnabled
}

@_cdecl("saveIconByExt")
public func saveIconByExt(ext: UnsafePointer<CChar>, path: UnsafePointer<CChar>) {
    let extString = String(cString: ext)
    let filePath = String(cString: path)

    let icon = NSWorkspace.shared.icon(forFileType: extString)
    if let tiffData = icon.tiffRepresentation {
        let bitmapImage = NSBitmapImageRep(data: tiffData)
        if let data = bitmapImage?.representation(using: .png, properties: [:]) {
            do {
                try data.write(to: URL(fileURLWithPath: filePath))
            } catch {
                print("Failed to write icon data to file: \(error)")
            }
        }
    }
}

@_cdecl("createVideoThumbnail")
public func createVideoThumbnail(
    videoPath: UnsafePointer<CChar>,
    thumbnailPath: UnsafePointer<CChar>
) -> Bool {
    let videoUrl = URL(fileURLWithPath: String(cString: videoPath))
    let thumbnailUrl = URL(fileURLWithPath: String(cString: thumbnailPath))
    // Write into a sibling temp file and atomically rename on success so concurrent
    // readers never observe a partial PNG, and a callback that completes after our
    // 10s timeout cannot leave an orphaned thumbnail at the final path.
    let tempUrl = thumbnailUrl.deletingLastPathComponent()
        .appendingPathComponent(".\(UUID().uuidString).tmp")

    let request = QLThumbnailGenerator.Request(
        fileAt: videoUrl,
        size: CGSize(width: 200, height: 200),
        scale: 1.0,
        representationTypes: .thumbnail
    )

    let semaphore = DispatchSemaphore(value: 0)
    var success = false

    QLThumbnailGenerator.shared.generateBestRepresentation(for: request) { thumbnail, _ in
        defer { semaphore.signal() }
        guard let thumbnail = thumbnail, thumbnail.type == .thumbnail else { return }
        guard let destination = CGImageDestinationCreateWithURL(
            tempUrl as CFURL,
            "public.png" as CFString,
            1,
            nil
        ) else { return }
        CGImageDestinationAddImage(destination, thumbnail.cgImage, nil)
        success = CGImageDestinationFinalize(destination)
    }

    if semaphore.wait(timeout: .now() + .seconds(10)) == .timedOut {
        // Callback may still be writing tempUrl; clean it up after a generous grace period.
        DispatchQueue.global().asyncAfter(deadline: .now() + .seconds(20)) {
            try? FileManager.default.removeItem(at: tempUrl)
        }
        return false
    }

    guard success else {
        try? FileManager.default.removeItem(at: tempUrl)
        return false
    }

    do {
        if FileManager.default.fileExists(atPath: thumbnailUrl.path) {
            _ = try FileManager.default.replaceItemAt(thumbnailUrl, withItemAt: tempUrl)
        } else {
            try FileManager.default.moveItem(at: tempUrl, to: thumbnailUrl)
        }
        return true
    } catch {
        try? FileManager.default.removeItem(at: tempUrl)
        return false
    }
}

// MARK: - Network state monitor

private var networkPathMonitor: NWPathMonitor?
private var networkStateCallback: (@convention(c) () -> Void)?
private let networkMonitorQueue = DispatchQueue(label: "com.crosspaste.networkStateMonitor")

@_cdecl("startNetworkStateMonitor")
public func startNetworkStateMonitor(callback: @escaping @convention(c) () -> Void) {
    // All access to the two globals is funnelled through networkMonitorQueue — the
    // same queue NWPathMonitor delivers updates on — so the callback read in the
    // update handler never races the writes from start/stop (called on JNA threads).
    networkMonitorQueue.async {
        // Replace any existing monitor so repeated start calls don't leak.
        networkPathMonitor?.cancel()
        networkStateCallback = callback

        let monitor = NWPathMonitor()
        monitor.pathUpdateHandler = { _ in
            // NWPathMonitor fires an initial update on start (free cold-start signal)
            // and again on every interface up/down, IP change, or reachability change.
            networkStateCallback?()
        }
        monitor.start(queue: networkMonitorQueue)
        networkPathMonitor = monitor
    }
}

@_cdecl("stopNetworkStateMonitor")
public func stopNetworkStateMonitor() {
    networkMonitorQueue.async {
        networkPathMonitor?.cancel()
        networkPathMonitor = nil
        networkStateCallback = nil
    }
}

// MARK: - User notifications

// Shows banners even while CrossPaste is the active app; macOS hides them otherwise
private class ForegroundNotificationDelegate: NSObject, UNUserNotificationCenterDelegate {
    func userNotificationCenter(_ center: UNUserNotificationCenter,
                                willPresent notification: UNNotification,
                                withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void) {
        if #available(macOS 11.0, *) {
            completionHandler([.banner, .list])
        } else {
            completionHandler([.alert])
        }
    }
}

private let foregroundNotificationDelegate = ForegroundNotificationDelegate()

private func authorizationStatus(_ center: UNUserNotificationCenter) -> UNAuthorizationStatus? {
    let semaphore = DispatchSemaphore(value: 0)
    var status: UNAuthorizationStatus?
    center.getNotificationSettings { settings in
        status = settings.authorizationStatus
        semaphore.signal()
    }
    return semaphore.wait(timeout: .now() + 1) == .success ? status : nil
}

private func addNotification(_ center: UNUserNotificationCenter, _ content: UNNotificationContent) {
    center.add(UNNotificationRequest(identifier: UUID().uuidString, content: content, trigger: nil)) { error in
        if let error = error {
            NSLog("CrossPaste: failed to post notification: %@", error.localizedDescription)
        }
    }
}

/// Posts a notification to Notification Center. Returns 0 when it will not be shown,
/// so the caller can show the message another way: the process is not an app bundle
/// (a development run from a bare java launcher, where UNUserNotificationCenter raises
/// an uncatchable exception), or the user has not allowed notifications. On first use
/// it asks for permission and returns 1; that one message is lost if the user declines.
@_cdecl("postUserNotification")
public func postUserNotification(title: UnsafePointer<CChar>, body: UnsafePointer<CChar>) -> Int32 {
    // The JDK's bin/ also carries a bundle identifier, but has no LaunchServices
    // bundle proxy; only a real .app can use UNUserNotificationCenter
    guard Bundle.main.bundleURL.pathExtension == "app",
          Bundle.main.bundleIdentifier != nil else { return 0 }

    let content = UNMutableNotificationContent()
    content.title = String(cString: title)
    content.body = String(cString: body)

    let center = UNUserNotificationCenter.current()
    if center.delegate == nil {
        center.delegate = foregroundNotificationDelegate
    }

    switch authorizationStatus(center) {
    case .authorized, .provisional:
        addNotification(center, content)
        return 1
    case .notDetermined:
        center.requestAuthorization(options: [.alert]) { granted, _ in
            if granted { addNotification(center, content) }
        }
        return 1
    default:
        return 0
    }
}
