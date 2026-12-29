# [3.0.1] - 2026-12-29

## 📋 Rich Office/WPS/iWork editing, recording filters & UI polish
Preserves editable native formats from Microsoft Office, WPS Office, and Apple iWork across history and sync so shapes, slides, and sheets paste back editable. Adds per-type local recording toggles with info tooltips, a Clear button in the shortcut editor, requesting device labels on pairing cards, silent cold starts without opening Search, and macOS 27 / 27.3 Auto-Paste permission guidance.

## 🔒 Security hardening, Protocol v4 recovery & sync
Auto-recovers Protocol v4 peers on TLS cert rotation when pairing keys remain intact (key-wiped reinstalls stay unverified until re-paired, without downgrade), and enforces pairing credentials and encrypted-sync settings on protected LAN clipboard transfers. Caps clipboard reads, guards ImageIO / WIC against pixel bombs, hardens backups against symlinks and ZIP bombs, lets manual sync override auto-sync filters, and adds `crosspaste://pair` and CLI `host[:port]` pairing.

## ⚡ Atomic config, platform fixes & expanded MCP
Migrates settings to crash-safe atomic `config.json` v2 and `state.json` v1, and splits SQLite into a writer plus concurrent read pool. Migrates Windows Store launch-at-login to native MSIX `StartupTask`, fixes Windows delayed-render image capture and Linux Wayland echo races, expands the MCP server to 11 tools, ships Windows NativeAOT builds with signed uninstallers, and adds 10-language Microsoft Store support.

# [3.0.0] - 2026-12-22

## ⚡ Native desktop architecture & performance
Rebuilt CrossPaste Desktop on a shared Rust core with native SwiftUI + AppKit (macOS), WinUI 3 (Windows x64 & ARM64), and GTK4 (Linux Wayland & X11) shells. Virtualized card lists, bounded media caches, and idle memory reclamation bring faster startup, lower memory usage, and native keyboard, IME, and drag-and-drop handling — with 100% compatibility for 2.x history, settings, and paired devices.

## 🔒 Sync Protocol v4 (TLS 1.3 / mTLS) & security
Added single-port TLS 1.3 mutual authentication with SPKI pinning and automatic migration for paired devices, while staying compatible with v3 peers (including HTTP fallback if TLS-First stalls and graceful degradation on TLS init failure). Reuses initiator WebSockets for reverse sync, adds hostname pairing, fixes Windows 6-digit PIN input, and hardens HTML/RTF/UTF-8 parsing, URL/path checks, and shutdown.

## 🔔 Notification center, UI polish & extensions
Refreshed card headers and detail titlebars across all three shells (with bleed-cropped macOS squircle icons), unified URL/file open rules, and added a search animation toggle plus the persistent Notification Center. Includes live storage stats, auto-cleanup, safe storage migration, 2.x import/export, HTTP/SOCKS proxy, OCR language priority, Streamable HTTP MCP, ThinLTO builds, and the native `crosspaste` CLI.

# [2.3.2] - 2026-12-04

## 🔒 Pairing security & VPN connectivity
Retired v2 pairing, rejected tokens without an open session, rate-limited QR pairing, and enforced encrypted pulls when encryption is on. VPN/cross-subnet sync now learns peer addresses, re-entering an IP reconnects immediately, and WebSocket reconnect/retry is steadier.

## 🖥️ macOS, Windows & Linux fixes
macOS screenshots preserve full HiDPI resolution (Display P3 and EXIF), and file pastes write natively. Windows fixes multi-monitor/HiDPI detection, focus contention, and Win11 blur. Linux migrates the tray backend, fixing KDE Plasma left-click issues.

## 📋 Clipboard conflict protection
Recognizes RustDesk and macOS Xcode sync to stop loops and match RustDesk in Source Exclusions. Adds a one-time Universal Clipboard overlap hint, hides the floating button in full-screen apps, and improves Windows activation.

## 🔔 Notifications & background alerts
Added a persistent **Notifications** panel, plus macOS Notification Center and Windows tray alerts for errors and warnings while hidden.

## 🤖 MCP improvements
MCP agents can read the latest item directly, get images and file paths, and use Streamable HTTP.

## 🧩 Chrome extension local-only mode
Retired LAN sync and pairing during Cloud Clipboard work; it stays a standalone local clipboard manager.

## ✨ Device icons & runtime updates
Distinct iPhone, iPad, and iPhone Duo icons, plus UI framework and runtime updates for Windows, macOS, and Wayland.

# [2.3.1] - 2026-10-28

## 📋 Floating paste button fixes
Fixed issues when using the floating paste button.

## 🔍 Search window
Double-click paste now follows your system's double-click speed and no longer stops working after reopening the window. The top bar can be driven entirely from the keyboard: press Right at the end of the query to move on to the type filter, the tags and settings, toggle a tag with Enter or Space, and use Tab to cycle through them. Tag chips are now tinted with their color.

## 🪟 No more repeated firewall prompts on Windows
The Microsoft Store and installer packages now declare their firewall rules, so Windows no longer asks for network access again after every update and old rules no longer pile up. On networks Windows marks as Public it still asks, by design.

# [2.3.0] - 2026-10-23

## 🧩 Plugins for the right-click menu
The right-click menu of your clipboard history can now be extended with plugins: a plugin hands the item to your script and puts the result back on the clipboard or in the history. A built-in **Translate** plugin translates into the language you pick from its submenu. Enable plugins under Extensions → Plugins; to write your own, see https://github.com/CrossPaste/crosspaste-desktop/blob/main/doc/plugins/README.md

## 🔄 Catch up after reconnecting
Items copied on a peer while your device was offline are fetched automatically when it reconnects. You can turn this off under Settings → Sync.

## 📋 More reliable pasting, snappier search window
CrossPaste now waits until the previous app is really back in front and the shortcut keys are released before sending the paste keystroke, so content no longer lands in the wrong place; if the app does not come back in time, you are asked to paste manually. Clicking outside the search window closes it right away, the tray icon toggles it, and the bubble editor always stays on top of it.

## 🐧 Linux
Links and files open through xdg-open; windows are no longer too small with fractional scaling on KDE Plasma; Super-key shortcuts work again under XWayland; and RPM packages with a signed dnf repository are now available.

## 🪟 Windows installer works again
The Windows installer (MSIX) packages of 2.2.0 and 2.2.1 failed to install or update with error 0x80080204; this is fixed. The terminal command is now **crosspaste**, and the CLI works again on installer and Microsoft Store installs.

# [2.2.1] - 2026-10-09

## 📋 Floating paste panel
A new floating button lists your clipboard history; click a row and it is pasted straight into the app you are working in, without the panel ever taking focus or interrupting your typing. Right-click the button for its menu. Enable it under Settings → Appearance, or open it with a shortcut: Shift+Cmd+C by default on macOS; on Windows and Linux set one on the Shortcuts page. On Linux both X11 and Wayland sessions are supported.

## ⬇️ Updates download in the background (Windows portable)
The Windows portable build now downloads, verifies and extracts a new version in the background as soon as the update check finds one, throttled to 1 MB/s so it does not get in the way of your browsing; you are only prompted once it is ready, and a single click on "Restart and update" finishes the job. Downloads resume where they left off after the app is closed or the connection drops. If you would rather not download automatically, turn it off under Settings → General and you will be prompted to download manually as before. macOS and the Windows installer builds are already updated in the background by the system and are unaffected. An incomplete update package is refused instead of being applied, so it can never break the installed version.

## 🔒 Keep passwords out of history: manager hints and source exclusion
Password managers such as Bitwarden, 1Password and KeePassXC mark a copied password as "do not record". CrossPaste now honors that hint on Windows, macOS and Linux: marked content is neither written to history nor synced to other devices. For apps that do not set the hint, the Clipboard sources page under Settings → Clipboard → Recording lets you pick apps to exclude straight from the running apps, or add match rules so that any source whose name contains the given text (for example bitw) is skipped.

## 📁 Choose where large files go
Files above the backup size limit used to land in the system Downloads folder only. You can now pick any folder under Settings → Clipboard → Storage; leaving it empty keeps the Downloads folder. The old "sync to Downloads" switch has been replaced by this path setting, so files above the limit now always go to the destination folder. Two receive-side issues with same-name files were fixed along the way: the renamed record pointed at the wrong file, and a retry could truncate a file you already had.

## 🔄 More reliable sync
The receiving side now acknowledges a paste only after it is durably stored, so a drop mid-transfer no longer loses items; the initiating device advertises its own address during pairing, so devices on networks with one-way mDNS (virtual machines, some routers) sync in both directions after pairing; multi-homed hosts (for example Windows with Internet Connection Sharing or a hotspot) can now be reached by their peers; and stale entries of the same device no longer cause duplicate pushes. With clipboard relay on, text, links, HTML, RTF and colors are now relayed too, not just files, and devices relaying to each other never bounce a paste around in a loop. Items left half-received when the app last quit are cleaned up at startup instead of staying stuck as "loading"; a removed device no longer reappears because of a sync update arriving at the same moment; and devices that fail to connect back off sooner instead of being retried constantly.

## 🛡️ Safer data, no more creeping disk usage
Changing the storage location now confirms the new location is fully written before deleting the old data, so a failure midway never loses your history; an app config that cannot be read is no longer overwritten with defaults; deleting an item also removes its file folder instead of leaving leftovers on disk; a failed import or export no longer leaves broken records pointing at missing files, and paths in an import package that point outside the storage folder are rejected; copying the same content twice in quick succession no longer makes the two records delete each other; copying a file out of CrossPaste storage keeps the original record; and a failure early in startup now leaves a log behind for troubleshooting.

## 🔍 A more responsive search window
Punctuation such as brackets, quotes and hyphens in a search no longer makes it come up empty; the selected row stays put when new items arrive; the query resets immediately every time the window opens; and a tag filter is cleared when that tag is deleted. Closing the search window without pasting returns focus to the app you were using; switching to another app while the edit bubble is open now closes the search window together with the bubble; and the floating paste button comes back onto a visible screen after a monitor is unplugged.

## 🧠 Lighter and smoother
Fixed the image cache limit being inflated to 435 MB (it is 256 MB now); the desktop server engine moved from Netty to CIO, which keeps fewer idle threads; and periodic garbage collection now runs concurrently instead of pausing the app for 60–200 ms. The history list loads faster when it holds many items; dropping in, dragging out, HTML/RTF previews and saving in the editor all moved off the UI thread so the window no longer stalls; the device refresh animation and the tutorial button stop drawing when they are not needed, saving CPU while idle; and exporting writes files straight into the package instead of making temporary copies first.

## 🎨 Settings, Devices and UI polish
Settings are regrouped: Advanced became Clipboard, organized as Recording → Sync → Storage, with the size limits gathered on the Storage page and every row reworded to read without its subtitle. The Devices page acts on what it shows: this device heads the list with a marker, refreshing keeps the list, removal asks for confirmation, and nearby devices can be blocked in place. The UI moved to a grey ground with white section cards, the theme switch is now a day/auto/night slider, the Import page accepts dropped files, the Export page type picker is more compact, the About page scrolls, and UI copy was revised across all ten languages.

## 🛠️ Other fixes
On macOS 26, "Open System Settings" now lands directly on the Accessibility pane; a copied link pastes as plain text into non-Java apps; HTML content is extracted from the body only with whitespace trimmed; packaged builds start correctly on the JBR 25 runtime; an MCP server that fails to start now shows the reason in settings; SOCKS proxies apply to resource downloads. After editing text or HTML in the app, pasting into apps that only take plain text gives the edited content, and editing HTML saves its background color too; on Windows, copied HTML with line breaks is no longer cut off or misaligned when pasted elsewhere; on macOS, a clipboard that changes again mid-copy no longer produces an item mixing old and new content; photos with EXIF rotation show their correct size in the side preview; files added through MCP can now be pasted, previewed and synced; in Linux Wayland sessions, images copied in native Wayland apps (such as KDE Spectacle screenshots) are now recorded; and deleting a tag or an item also removes the links between them.

## ⌨️ CLI
New crosspaste devices remove / block / unblock subcommands let you remove a paired device and block or unblock a nearby device from the terminal. Headless mode no longer writes the pairing token to the log.

# [2.2.0] - 2026-08-31

## ⌨️ Brand-new command-line tool
CrossPaste now ships with a command-line tool, crosspaste, bundled in every desktop package (on macOS, the app offers a one-click install on first launch; on Windows, one click adds it to PATH). Copy, paste, search, pick interactively, edit, and watch your clipboard history live — plus pair devices and run headless — all from the terminal and your scripts. In sixel-capable terminals, images even preview inline as real pixels. See the CLI guide for every command and example:
https://github.com/CrossPaste/crosspaste-desktop/blob/main/doc/en/CLI.md

## 🔐 Next-generation device pairing
Pairing two devices now uses a stronger protocol. The accepting device shows a one-time 6-digit PIN that rotates every 30 seconds, and the PIN is verified with a password-authenticated key exchange — so nobody on the network can intercept the pairing or learn anything from a wrong guess, and repeated wrong guesses lock pairing until you reopen the pairing screen. Pairing with devices running an older version automatically uses the previous flow, so nothing breaks while your other devices catch up.

## 🪟 More reliable clipboard capture on Windows
Rapid consecutive clipboard changes are now coalesced into a single capture, fixing an issue on Windows 11 where Snipping Tool screenshots taken with PrtScr failed to auto-save while CrossPaste was running. A single copy no longer produces duplicate image records, and sporadic write failures while the database was busy are fixed too.

## 🖥️ The main window now stays on screen
Fixed an issue where the main window could be taller than the screen, cutting off the bottom of the UI and putting it out of reach. The window height is now clamped to the usable screen area.

## ✨ Pairing polish
The pairing dialog now focuses the first input box when it opens; the countdown bar on older-style pairing cards matches the newer look; and cards close automatically when pairing is cancelled.

## 🎨 UI polish
Fixed the font dropdown in settings needing two clicks: clicking outside the dropdown now closes it and reaches your target in a single click. Long paste titles clipped in the side panel now show the full text on hover, and title edits are saved when you click elsewhere. The underlying UI framework was upgraded to its latest version, and following the system light/dark mode is now consistent from the very first frame after launch.

## ⚙️ Sturdier background tasks
A single corrupted task record no longer stalls background task processing, and task failures are now recorded more accurately.

## 🔄 Sync and link fixes
Fixed an issue where a paste could be pushed to the same device more than once when stale entries of that device lingered in the device list; links copied with surrounding whitespace are now trimmed before being recognized.

# [2.1.7] - 2026-08-09

## 🛡️ Hardened device sync
Device-to-device sync got a round of security and robustness hardening: sync connections and control requests now strictly verify the peer's identity, file transfers validate path legitimacy and cap resource usage, and malformed or maliciously crafted data can no longer disrupt normal syncing.

## 🔗 More reliable connections
Fixed several issues affecting connection stability: a single corrupted device record no longer prevents the whole device list from loading; failing to read device metadata no longer resets this device's identity (which could make paired devices suddenly appear as strangers); and device state changes now propagate reliably across the UI. When another device connects to you, it now shows as connected right away instead of after the next periodic check. The device list also correctly recognizes HarmonyOS devices now.

## 🚀 The main window now opens on first launch
Fixed an issue on some platforms where the first launch only showed a tray icon and no window at all, making it look like the app "wouldn't open". The main window now opens automatically on first launch on every desktop platform.

## 🗄️ Customizable size limit for large clipboard entries
A new setting lets you customize the maximum size for text, HTML, rich text, and link content written into your history (8MB by default). Entries over the limit are no longer recorded, so meaninglessly huge text can't bloat the database or slow down the UI. Device sync skips these oversized entries too. Files and images are not affected.

## 🎨 New Appearance settings page
Settings now has an Appearance page where you can customize the height of the side search window, with a live preview as you drag the slider. Card title bars in the side window now also scale proportionally with card size for a more consistent look.

## 🍎 macOS: hide the Dock icon
A new setting lets you hide CrossPaste from the Dock and keep only the menu bar icon — for those who like a clean Dock.

## 🔒 URL preview fetching can now be turned off
A new setting lets you disable fetching a copied link's title and icon. Turn it off if you don't want CrossPaste to make any network request for copied URLs — for privacy, or to avoid accidentally triggering one-time links. It stays on by default, matching the previous behavior.

## 🧩 Chrome extension improvements
Fixed an issue where the extension could not receive content pushed from the desktop app when encrypted sync was enabled, and another where the extension could not stay connected to devices that require authenticated connections. The extension also supports a newer, more secure pairing flow with the desktop app: both screens show the same numbers, and you just confirm they match.

# [2.1.6] - 2026-07-14

## 🔁 Fixed a clipboard loop between the Chrome extension and desktop
Fixed an issue where running the Chrome extension and the desktop app together could bounce the same clipboard entry back and forth endlessly, flooding your history with duplicates. Both sides now recognize content written by the other and no longer re-trigger each other. Same-machine detection on Windows is fixed too — while the desktop app is running, the extension on the same computer now pauses its own clipboard capture instead of competing with it.

## 🪟 Upgraded clipboard monitoring on Windows
Clipboard monitoring on Windows now uses the system's recommended event notification mechanism, so copied content is picked up faster and more reliably. Source detection is fixed too — the "copied from" app shown in your history is now the program that actually wrote to the clipboard, not whichever window happened to be in the foreground.

## 🪟 Works on newer Windows builds without wmic
Newer Windows 11 builds have removed the wmic tool, which prevented CrossPaste from generating a device identifier. It now reads from the system registry instead, so CrossPaste works correctly on up-to-date Windows.

## 🔍 The search window no longer holds a grudge
Reopening the search window or changing your query now scrolls the list back to the top and selects the newest entry, instead of staying at your previous position or keeping a selection that no longer matches.

## 📶 Device discovery prefers your LAN
When your computer has multiple network connections (such as a cellular modem or a phone hotspot), CrossPaste now prefers the local network for discovering nearby devices, making discovery and connection more reliable.

## 🐧 New Linux ARM64 build
CrossPaste now ships a Linux ARM64 (aarch64) package, so ARM-based Linux devices are supported too.

# [2.1.5] - 2026-06-11

## 🛠️ Fixed the "Check for Updates" error
Fixed an error (Cannot call invokeAndWait from the event dispatcher thread) that appeared when clicking Check for Updates while a new version was available. This affected the Windows installer and macOS builds; manual update checks now work reliably again.

# [2.1.4] - 2026-06-10

## 🔄 Faster, more reliable reconnection
This release focuses on the connection between your devices. When you switch Wi-Fi networks, your network address changes, or your computer wakes from sleep, CrossPaste now rediscovers your other devices and reconnects much faster — no more being stuck "offline" for a long time. Even when a device's IP address changes, it reconnects reliably.

## 🆕 In-app changelog and upgrade reminder
You can now see what each update brings right inside the app. When a new version is available, a small dot appears in the left menu to remind you to upgrade.

## ⬆️ Windows (portable zip): update from within the app
The Windows portable (zip) build can now update itself. When a new version is available, CrossPaste downloads and verifies it, then swaps in the new build and restarts — no more manually downloading and extracting a fresh zip.

## 🖱️ Fixed a paste loop
Fixed an issue where pressing Cmd/Ctrl+V could trigger an endless paste loop in some situations. Pasting is now more reliable.

## ✨ Smoother device list
The device list no longer flickers while re-checking offline devices, so it stays steady.

## 🔤 No more garbled rich text
Fixed an issue where copying formatted text from apps such as JetBrains IDEs could produce garbled characters. Clipboard text encoding detection is now much more reliable.

## 🐧 Better clipboard on Linux
On Wayland desktops, copied content is now picked up faster. On Hyprland and Sway, CrossPaste also correctly identifies which app your copy came from.

# [2.1.3] - 2026-05-25

## 📤 Faster file sharing across devices
Sharing files between your devices is now snappier and more reliable. The device you copied from delivers files directly to your other devices, instead of making them ask for the data first.

## 🅾️ Redesigned OCR language settings
The text-from-image (OCR) language settings got a cleaner look, with each loaded language on its own card. You can now drag languages up and down to set their priority — handy when CrossPaste needs to pick which language to try first on multilingual images.

## 🛡️ Windows: heads-up when your network blocks CrossPaste
On Windows, if your network is set to "Public", the Windows Firewall silently blocks CrossPaste from finding nearby devices. CrossPaste now detects this and offers a one-click shortcut to the Windows setting where you can switch the network to Private.

## 🖱️ Smoother drag-and-drop
Dragging items from the CrossPaste side panel into other apps is much better now. On macOS, the drag preview no longer hides behind the paste window — you can finally see what you're dragging. Dragging stays smooth even with lots of items on screen, and you can now drag to reorder your search tags too.

## 🖼️ Animated GIFs and real video thumbnails in the side preview
GIFs in your clipboard history now actually animate (smoothly, even for large ones), and video files show a real thumbnail of the first frame instead of a generic icon.

# [2.0.0] - 2026-04-26

## 🌍 Chrome Extension — a first-class platform
CrossPaste now ships a Chrome extension that joins the sync network as a real platform. It supports image preview, large file download, right-click copy, and steps aside automatically when the desktop app is running on the same machine.

## 🔌 New WebSocket sync protocol
A bidirectional WebSocket sync protocol replaces the previous polling flow, with incremental pulling and an active liveness probe for snappier recovery after a disconnect.

## 🔐 Safer device pairing
A new Short-Authentication-String (SAS) pairing protocol prevents man-in-the-middle attacks while pairing devices, making it safer and easier to establish trust.

## 🇵🇹 Portuguese support
Added full Portuguese translations across the app.
