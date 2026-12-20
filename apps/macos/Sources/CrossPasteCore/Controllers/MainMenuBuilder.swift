import AppKit
import Foundation

/// Action handlers wired into the macOS system menu bar (`NSApp.mainMenu`), mirroring Kotlin
/// `DesktopMenuBar.kt` and `MacApplicationMenu`.
@MainActor
public struct MainMenuActions {
    public weak var target: AnyObject?
    public let about: Selector
    public let devices: Selector
    public let pairingCode: Selector
    public let settings: Selector
    public let extensions: Selector
    public let importData: Selector
    public let exportData: Selector
    public let shortcutKeys: Selector
    public let checkForUpdates: Selector
    public let faq: Selector
    public let quit: Selector

    public init(
        target: AnyObject?,
        about: Selector,
        devices: Selector,
        pairingCode: Selector,
        settings: Selector,
        extensions: Selector,
        importData: Selector,
        exportData: Selector,
        shortcutKeys: Selector,
        checkForUpdates: Selector,
        faq: Selector,
        quit: Selector
    ) {
        self.target = target
        self.about = about
        self.devices = devices
        self.pairingCode = pairingCode
        self.settings = settings
        self.extensions = extensions
        self.importData = importData
        self.exportData = exportData
        self.shortcutKeys = shortcutKeys
        self.checkForUpdates = checkForUpdates
        self.faq = faq
        self.quit = quit
    }
}

/// Builds and dynamically re-localizes the macOS application menu bar (`NSApp.mainMenu`):
/// - Application menu (`CrossPaste`): localized About, Settings (`⌘,`), Hide/Show, Quit (`⌘Q`).
/// - Standard `Edit` menu (Undo/Redo/Cut/Copy/Paste/Select All) so AppKit text fields and
///   `NSTextView` editors honor standard macOS editing shortcuts in every window.
/// - Kotlin `DesktopMenuBar` menus: `Sync`, `Action`, and `Help`.
@MainActor
public final class MainMenuController {
    public let mainMenu: NSMenu

    private var localizedItems: [(key: String, item: NSMenuItem)] = []
    private var localizedSubmenus: [(key: String, item: NSMenuItem, submenu: NSMenu)] = []

    public init(localeStore: LocaleStore, actions: MainMenuActions) {
        let root = NSMenu()

        // 1. Application menu ("CrossPaste")
        let appMenuItem = NSMenuItem()
        let appMenu = NSMenu(title: "CrossPaste")
        let appAboutItem = Self.makeItem(
            title: localeStore.t("about"),
            action: actions.about,
            target: actions.target
        )
        localizedItems.append(("about", appAboutItem))
        appMenu.addItem(appAboutItem)
        appMenu.addItem(.separator())

        let appSettingsItem = Self.makeItem(
            title: localeStore.t("settings"),
            action: actions.settings,
            target: actions.target,
            keyEquivalent: ","
        )
        localizedItems.append(("settings", appSettingsItem))
        appMenu.addItem(appSettingsItem)
        appMenu.addItem(.separator())

        let hideItem = NSMenuItem(
            title: "Hide CrossPaste",
            action: #selector(NSApplication.hide(_:)),
            keyEquivalent: "h"
        )
        appMenu.addItem(hideItem)

        let hideOthersItem = NSMenuItem(
            title: "Hide Others",
            action: #selector(NSApplication.hideOtherApplications(_:)),
            keyEquivalent: "h"
        )
        hideOthersItem.keyEquivalentModifierMask = [.command, .option]
        appMenu.addItem(hideOthersItem)

        appMenu.addItem(
            NSMenuItem(
                title: "Show All",
                action: #selector(NSApplication.unhideAllApplications(_:)),
                keyEquivalent: ""
            )
        )
        appMenu.addItem(.separator())

        let quitItem = Self.makeItem(
            title: localeStore.t("quit"),
            action: actions.quit,
            target: actions.target,
            keyEquivalent: "q"
        )
        localizedItems.append(("quit", quitItem))
        appMenu.addItem(quitItem)

        appMenuItem.submenu = appMenu
        root.addItem(appMenuItem)

        // 2. Standard Edit menu (first-responder chain for NSTextField / NSTextView)
        let editMenuItem = NSMenuItem(title: "Edit", action: nil, keyEquivalent: "")
        let editMenu = NSMenu(title: "Edit")
        editMenu.addItem(NSMenuItem(title: "Undo", action: Selector(("undo:")), keyEquivalent: "z"))
        let redoItem = NSMenuItem(title: "Redo", action: Selector(("redo:")), keyEquivalent: "z")
        redoItem.keyEquivalentModifierMask = [.command, .shift]
        editMenu.addItem(redoItem)
        editMenu.addItem(.separator())
        editMenu.addItem(NSMenuItem(title: "Cut", action: #selector(NSText.cut(_:)), keyEquivalent: "x"))
        editMenu.addItem(NSMenuItem(title: "Copy", action: #selector(NSText.copy(_:)), keyEquivalent: "c"))
        editMenu.addItem(NSMenuItem(title: "Paste", action: #selector(NSText.paste(_:)), keyEquivalent: "v"))
        editMenu.addItem(NSMenuItem(title: "Select All", action: #selector(NSText.selectAll(_:)), keyEquivalent: "a"))
        editMenuItem.submenu = editMenu
        root.addItem(editMenuItem)

        // 3. Sync menu (Kotlin `DesktopMenuBar.kt`: Devices, Pairing Code)
        let (syncItem, syncMenu) = Self.makeSubmenu(title: localeStore.t("sync"))
        localizedSubmenus.append(("sync", syncItem, syncMenu))
        let devicesItem = Self.makeItem(
            title: localeStore.t("devices"),
            action: actions.devices,
            target: actions.target
        )
        let pairingCodeItem = Self.makeItem(
            title: localeStore.t("pairing_code"),
            action: actions.pairingCode,
            target: actions.target
        )
        localizedItems.append(("devices", devicesItem))
        localizedItems.append(("pairing_code", pairingCodeItem))
        syncMenu.addItem(devicesItem)
        syncMenu.addItem(pairingCodeItem)
        root.addItem(syncItem)

        // 4. Action menu (Kotlin `DesktopMenuBar.kt`: Settings, Extension, Import, Export)
        let (actionItem, actionMenu) = Self.makeSubmenu(title: localeStore.t("action"))
        localizedSubmenus.append(("action", actionItem, actionMenu))
        let actionSettingsItem = Self.makeItem(
            title: localeStore.t("settings"),
            action: actions.settings,
            target: actions.target
        )
        let extensionItem = Self.makeItem(
            title: localeStore.t("extension"),
            action: actions.extensions,
            target: actions.target
        )
        let importItem = Self.makeItem(
            title: localeStore.t("import"),
            action: actions.importData,
            target: actions.target
        )
        let exportItem = Self.makeItem(
            title: localeStore.t("export"),
            action: actions.exportData,
            target: actions.target
        )
        localizedItems.append(("settings", actionSettingsItem))
        localizedItems.append(("extension", extensionItem))
        localizedItems.append(("import", importItem))
        localizedItems.append(("export", exportItem))
        actionMenu.addItem(actionSettingsItem)
        actionMenu.addItem(extensionItem)
        actionMenu.addItem(importItem)
        actionMenu.addItem(exportItem)
        root.addItem(actionItem)

        // 5. Help menu (Kotlin `DesktopMenuBar.kt`: Shortcut Keys, About, Check for Updates, FAQ)
        let (helpItem, helpMenu) = Self.makeSubmenu(title: localeStore.t("help"))
        localizedSubmenus.append(("help", helpItem, helpMenu))
        let shortcutsItem = Self.makeItem(
            title: localeStore.t("shortcut_keys"),
            action: actions.shortcutKeys,
            target: actions.target
        )
        let helpAboutItem = Self.makeItem(
            title: localeStore.t("about"),
            action: actions.about,
            target: actions.target
        )
        let updatesItem = Self.makeItem(
            title: localeStore.t("check_for_updates"),
            action: actions.checkForUpdates,
            target: actions.target
        )
        let faqItem = Self.makeItem(
            title: localeStore.t("faq"),
            action: actions.faq,
            target: actions.target
        )
        localizedItems.append(("shortcut_keys", shortcutsItem))
        localizedItems.append(("about", helpAboutItem))
        localizedItems.append(("check_for_updates", updatesItem))
        localizedItems.append(("faq", faqItem))
        helpMenu.addItem(shortcutsItem)
        helpMenu.addItem(helpAboutItem)
        helpMenu.addItem(updatesItem)
        helpMenu.addItem(faqItem)
        root.addItem(helpItem)

        self.mainMenu = root
        refreshLocalization(localeStore: localeStore)
    }

    public func refreshLocalization(localeStore: LocaleStore) {
        let direction = localeStore.appKitLayoutDirection
        mainMenu.userInterfaceLayoutDirection = direction
        for (key, item) in localizedItems {
            item.title = localeStore.t(key)
        }
        for (key, item, submenu) in localizedSubmenus {
            let title = localeStore.t(key)
            item.title = title
            submenu.title = title
            submenu.userInterfaceLayoutDirection = direction
        }
    }

    private static func makeSubmenu(title: String) -> (NSMenuItem, NSMenu) {
        let item = NSMenuItem(title: title, action: nil, keyEquivalent: "")
        let submenu = NSMenu(title: title)
        item.submenu = submenu
        return (item, submenu)
    }

    private static func makeItem(
        title: String,
        action: Selector,
        target: AnyObject?,
        keyEquivalent: String = ""
    ) -> NSMenuItem {
        let item = NSMenuItem(title: title, action: action, keyEquivalent: keyEquivalent)
        item.target = target
        return item
    }
}
