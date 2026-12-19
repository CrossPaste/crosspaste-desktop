# Three-Platform Native UI Design Patterns & Convergence Contract

CrossPaste's three desktop shells—**macOS** (SwiftUI + AppKit), **Windows** (C# + WinUI 3), and **Linux** (Rust + GTK4)—share `crosspaste-ui-core` (directly on Linux; via `crosspaste-ffi` UniFFI bindings on macOS and Windows) and render the exact same windows, layout proportions, and user interactions (see [ui-spec/README.md](ui-spec/README.md)).

Even though each shell uses a different language and UI toolkit, **their architectural patterns, layer boundaries, domain store names, data flow, and platform-adapter seams must stay isomorphic**. When a feature is added or a bug is fixed on one platform, a maintainer should be able to map it 1:1 to the exact counterpart module, store method, and data-flow stage on the other two platforms.

---

## Core Principle: Isomorphic Architecture, Idiomatic Rendering, Shared Pure Logic

1. **Sink pure UI logic into `crosspaste-ui-core` first.** Never maintain three copies of geometry math, color formatting, keyboard navigation state machines, or display formatting across Swift, C#, and Rust.
2. **Keep architecture, state boundaries, and naming identical across all three shells.** Every shell follows the same 4-layer model, the same Unidirectional Data Flow (UDF) + Snapshot Mailbox / Ordered Event Queue + Managed Subscription pattern, and the same canonical Domain Store and Controller catalog.
3. **Keep rendering and reactivity idiomatic to each toolkit.** Do not fight the native UI framework:
   - **macOS (SwiftUI + AppKit)**: `@MainActor` reactive stores (`ObservableObject` / `@Observable`) driving declarative SwiftUI views, backed by AppKit window controllers (`NSPanel` / `NSWindow`).
   - **Windows (C# + WinUI 3)**: GUI-free C# stores in `CrossPaste.Core` marshaled via `IUiDispatcher` (`DispatcherQueue`) driving WinUI 3 views in `CrossPaste.Windows`.
   - **Linux (Rust + GTK4)**: GTK-free Rust stores (`stores/`) driven via `CoalescedSubscription` / `QueuedSubscription` + GLib `MainContext` applying incremental updates to GTK4 widget trees.

---

## Cross-Pollination: What Each Shell Contributes to the Standard

Rather than forcing one platform's quirks onto the others, the unified standard adopts the strongest pattern proven in each shell:

| Borrowed From | Proven Pattern | Adopted Across All Three Shells |
|---|---|---|
| **Windows** (`CrossPaste.Core`) | Strict separation of GUI-free presentation core (`CrossPaste.Core`) from GUI toolkit code (`CrossPaste.Windows`), with `ICrossPasteHost` + `IUiDispatcher` seams and automated boundary tests | Every shell isolates GUI-free stores/models from toolkit code and guards layer boundaries with automated unit tests |
| **Linux** (`mailbox.rs`, `stores/`) | Generic `LatestValueMailbox<T>` / `OrderedEventQueue<T>` coalescing primitives, narrow host/subscription traits, and `CoalescedSubscription` teardown guards | All three shells use generic snapshot/event mailboxes, generic listener bridges, and `ManagedSubscription` / `CoalescedSubscription` lifecycle wrappers enforcing `close/invalidate -> cancel` order |
| **macOS** (`Sources/CrossPasteCore`) | Focused, surface-scoped view, platform-service, and controller files with declarative view-consumes-store discipline | Views, `HistoryStore`, and platform media helpers are split into cohesive domain submodules across all three shells |
| **Shared Rust** (`crosspaste-ui-core` + `crosspaste-ffi`) | Pure presentation modules (`layout_metrics`, `card_display`, `color`, `search_navigation`, `history_window`, `devices`, `theme`, `relative_time`, `rich_text`, `changelog`, `updates`, `virtual_strip`, `glyph`, `extensions`, `share`, `cli_tool`) decoupled from `crosspaste-storage` | All deterministic presentation math, formatting, navigation reducers, and history window/selection logic live once in `crosspaste-ui-core` and are exposed cleanly via `crosspaste-ffi` |

---

## The Four-Layer Isomorphic Architecture

```text
+-----------------------------------------------------------------------------+
| L4. Views (Toolkit-Specific, Pure Rendering & Event Forwarding)             |
|     SwiftUI views | WinUI 3 controls/pages | GTK4 widget builders           |
|     - Reads immutable/observable Store state only                           |
|     - Forwards user gestures as semantic Store / Controller actions         |
|     - Never calls AppHost / FFI or manages subscription lifecycles directly |
+------------------------------------+----------------------------------------+
                                     | Reads state / dispatches intents
+------------------------------------v----------------------------------------+
| L3. Window & Action Controllers + Platform Adapters (OS-Specific Seams)     |
|     AppShellCoordinator, AppLifecycleController, FloatingPanelController,   |
|     MainWindowController, BubbleWindowController, PastePanelWindowController|
|     PasteActionController, TrayController, HotKeyManager, NetworkMonitor,   |
|     OcrService, Media Caches & Drag Providers, SystemThemeMonitor           |
|     - Owns window geometry, focus/non-activating behavior, IME, D&D, tray   |
|     - Isolates OS APIs behind testable protocols / interfaces / traits      |
+------------------------------------+----------------------------------------+
                                     | Coordinates lifecycle & OS actions
+------------------------------------v----------------------------------------+
| L2. Domain Stores & Pure View Models (GUI-Free, Unit-Testable)              |
|     HistoryStore, PastePanelStore, DevicesStore, SettingsStore,             |
|     ShortcutsStore, StorageStore, PluginsStore, NotificationStore,          |
|     LocaleStore, UpdateCheckStore, BubbleEditorStore, NetworkProfileStore   |
|     - Owns transient view state, managed subscriptions, generation guards   |
|     - Bridges background Rust callbacks via generic snapshot/event mailboxes|
|     - Formats FFI/core errors locally (CrossPasteErrorFormatter /           |
|       FfiErrorFormatter) without referencing L3 controllers                 |
|     - No AppKit/SwiftUI view, WinUI, or GTK4 widget dependencies            |
+------------------------------------+----------------------------------------+
                                     | Queries, commands, subscriptions
+------------------------------------v----------------------------------------+
| L1. Shared Presentation Core (crosspaste-ui-core + crosspaste-ffi)          |
|     AppHost, typed snapshots, Fluent i18n, ThemePalette, RichTextDocument,  |
|     RelativeTime, HistoryWindowReducer, LayoutMetrics, CardDisplay, Color,  |
|     SearchNavigation, VirtualStrip, Devices/Pairing, Changelog, Updates     |
+-----------------------------------------------------------------------------+
```

### Hard Boundary Rules

1. **L4 (Views) must never import or invoke `AppHost` / `AppLifecycleController` / `crosspaste-ffi` subscription primitives directly.** All data flows in from L2 Stores; all user actions dispatch to L2 Stores or L3 Controllers.
2. **L2 (Stores & Core bridges) must never import GUI widget toolkits or reference L3 Controllers/Windows** (no `Microsoft.UI.Xaml` in `CrossPaste.Core`, no `gtk4`/`gdk4`/`gio`/`glib` in Linux `stores/` or `mailbox.rs`, no `SwiftUI.View` declarations or `AppLifecycleController` / `NSWindow` references in macOS `Core/` or `Stores/`).
3. **L3 (Platform Adapters & Controllers) must stay free of L4 View definitions** (e.g., macOS `Platform/` has zero `import SwiftUI` / `View` structs; Windows `Controllers/` separates shell orchestration from `Views/`) and sit behind narrow interfaces whenever their behavior affects testable logic (`AccessibilityPermissionChecking` / `PasteKeystrokeDispatching` on macOS, `IUiDispatcher` / `ICrossPasteHost` on Windows, `HistoryHost` / `HistorySubscription` traits on Linux).
4. **Pure Logic Ownership Rule (L1 vs. L2):**
   - Put it in **L1 (`crosspaste-ui-core`)** if it is deterministic pure logic with identical semantics across all three platforms (layout geometry formulas, display truncation/formatting, color conversion/contrast, icon dominant color & cropping math, keyboard navigation state transitions, history window merging & multi-selection reducers, pairing token countdown/visibility rules, changelog inline parsing).
   - Keep it in **L2 (Shell Store)** if it owns per-window transient state, subscription handles, UI-thread marshaling, or platform-specific view-model adaptation (e.g., binding native image handles or toolkit focus state).
   - Keep it in **L3 (Controller / Platform)** if it interacts with OS windowing, hotkeys, tray, permissions, IME, drag-and-drop, native caches, or OS-native OCR/updater APIs.

---

## Standard Pattern 1: Unidirectional Data Flow + Generic Mailboxes & Managed Subscriptions

Subscriptions from `crosspaste-ui-core` deliver callbacks on background Rust threads in **two distinct delivery semantics**, and all three shells handle both identically:

1. **Replaceable state snapshots** (`HistorySnapshot`, `DevicesSnapshot`, `SettingsSnapshot`, `ShortcutsSnapshot`, `PluginListSnapshot`, `LocaleSnapshot`, `SyncProgressSnapshot`, `NotificationCenterSnapshot`, `NetworkInterfacesSnapshot`, `NetworkProfileSnapshot`, transfer progress): use a **Latest-Value Coalescing Mailbox**, which overwrites any undrained older snapshot and schedules at most one UI wakeup.
2. **Discrete event streams** (e.g., `NotificationListener` emitting individual `UiNotification` events): **must NOT overwrite earlier undrained events**. Use an **Ordered Event Queue** that buffers events in FIFO order, coalesces UI-thread wakeups to drain the batch in order, and drops buffered events immediately once closed/invalidated—preserving every distinct toast, error/warning, sound, and system notification.

```text
Replaceable Snapshot Stream (Rust watch / snapshot callback):
  -> CoalescingMailbox<T>.push(snapshot)
       - If closed/invalidated: drop immediately (never touch UI)
       - Overwrite any undrained older snapshot with the latest snapshot
       - Schedule at most ONE UI-thread wakeup when idle -> scheduled
  -> UI Thread Drain (MainActor / DispatcherQueue / GLib MainContext)
       - Take latest snapshot (if still active)
       - Apply to Store state (reconciling by stable ID & checking generation)
       - Notify View (SwiftUI publish / WinUI event / GTK diff patch)

Discrete Event Stream (e.g., NotificationListener -> UiNotification):
  -> EventQueue<T>.push(event)
       - If closed/invalidated: drop immediately
       - Append event to FIFO queue (never overwrite earlier undrained events)
       - Schedule at most ONE UI-thread wakeup when idle -> scheduled
  -> UI Thread Drain
       - Drain queued events in FIFO order (if still active)
       - Deliver each event to Store (e.g., NotificationStore.enqueue)
```

### Converged Primitives Across All Three Shells

Every shell provides isomorphic generic bridge + subscription-lifecycle primitives instead of per-store lock boilerplate:

- **macOS** ([apps/macos/Sources/CrossPasteCore/Core/MainActorMailboxes.swift](../../apps/macos/Sources/CrossPasteCore/Core/MainActorMailboxes.swift)):
  - `MainActorCoalescingMailbox<Value>` and `MainActorEventQueue<Event>` for coalesced snapshot and FIFO event delivery onto `@MainActor`.
  - `CoalescingListenerBridge<Value>` base class (and `InvalidatableBridge` protocol) consolidating all snapshot `*ListenerBridge` adapters.
  - `@MainActor ManagedSubscription<Handle>` owning a paired `(bridge, handle)` slot with sync `attach(...)`, async `beginAsync(...)` / `commitAsync(...)`, and `detach(cancelOn:)` guaranteeing `invalidate()` always runs before `cancel()`.
  - `CrossPasteErrorFormatter` ([Core/CrossPasteErrorFormatter.swift](../../apps/macos/Sources/CrossPasteCore/Core/CrossPasteErrorFormatter.swift)) keeping L2 error formatting independent of L3 `AppLifecycleController`.
- **Windows** ([apps/windows/src/CrossPaste.Core/Bridges/UiMailboxes.cs](../../apps/windows/src/CrossPaste.Core/Bridges/UiMailboxes.cs)):
  - `UiDrainScheduler<T>` shared base powering `UiCoalescingMailbox<T>` and `UiEventQueue<T>` over `IUiDispatcher`.
  - `CoalescingListenerBridge<T>` base class (and `IInvalidatableBridge` interface) consolidating all snapshot `*ListenerBridge` adapters.
  - `ManagedSubscription<THandle>` owning a paired `(bridge, handle)` slot with sync `Attach(...)`, async `BeginAsync(...)` / `TryCommitAsync(...)`, and `Detach(...)` guaranteeing `Invalidate() -> Cancel() -> Dispose()`.
- **Linux** ([apps/linux/src/mailbox.rs](../../apps/linux/src/mailbox.rs)):
  - `LatestValueMailbox<T>` and `OrderedEventQueue<T>` for coalesced snapshot and FIFO event delivery onto GLib `MainContext`.
  - `CoalescingListener<T, W>` (implementing all snapshot `*Listener` traits via `impl_coalescing_listener!`) and `EventQueueListener<T, W>` (implementing `NotificationListener`).
  - `CoalescedSubscription<T, S>` and `QueuedSubscription<T, S>` owning a paired `(mailbox/queue, handle)` slot with `attach(...)`, `install(...)`, `detach()`, and `Drop` guaranteeing `close()` always runs before `cancel()`.

### Required Invariants (All Three Shells)

- **Owner-scoped immediate cancellation**: Cancel a Rust subscription handle and close/invalidate its mailbox/queue synchronously when its **owning scope** ends so already-queued callbacks are discarded before touching UI state:
  - **Window-scoped stores** (e.g., Search Window's `HistoryStore`, Quick Paste Panel's `PastePanelStore`) cancel when that window closes.
  - **App-scoped stores** (e.g., `DevicesStore`, `NotificationStore`, `SettingsStore`, `LocaleStore`, `ShortcutsStore`, `PluginsStore`, `StorageStore`, Windows `NetworkProfileStore`) attach when `AppHost` starts and stay subscribed across window close/reopen until the store detaches or the host shuts down—so background events such as incoming remote Pairing v3 requests (`DevicesStore` → `MainWindowController.show(trigger: .system)`) still wake a closed Main Window.
- **`generation` + `request_id` guarding on async queries**: Increment the monotonic `generation` counter **only when starting/re-activating or replacing the live subscription query** (opening/reopening a window subscription so cached items from a prior session cannot be acted on before the first fresh snapshot arrives, changing search text or kind/tag filters, or expanding the live subscription window via `set_query`). Cursor-based **tail page loads** under the same live query MUST **keep the current `generation`** and guard stale page responses with a separate monotonic `request_id`—otherwise incrementing `generation` on a tail page load would cause `apply_snapshot` to reject subsequent live snapshots carrying the original `query_generation`.
- **No store locks across callbacks or FFI calls**: Never hold a mutex while invoking a UI listener or calling back into Rust.

---

## Standard Pattern 2: Canonical Domain Store Catalog

Every desktop domain maps to one canonical Store across all three shells. Names follow each language's casing convention (`PascalCase` in Swift/C#, `snake_case` files + `PascalCase` structs in Rust):

| Canonical Store | Responsibility | macOS (`apps/macos`) | Windows (`apps/windows`) | Linux (`apps/linux`) |
|---|---|---|---|---|
| `HistoryStore` | Search window query, kind/tag filters, pagination cursor & tail refresh, selection, multi-select, inline tag editing, sync progress overlay | `Stores/History/{HistoryStore,HistoryStore+Pagination,HistoryStore+Tags,HistoryStore+Actions}.swift` | `CrossPaste.Core/Stores/History/{HistoryStore,HistoryStore.Pagination,HistoryStore.Tags,HistoryStore.Actions}.cs` | `stores/history_store.rs` *(with `TailPaginationState` + `CoalescedSubscription`)* |
| `PastePanelStore` | Quick paste panel live list, repeat-press guard, lingering selection, tail pagination | `Stores/PastePanelStore.swift` | `CrossPaste.Core/Stores/PastePanelStore.cs` | `stores/paste_panel_store.rs` |
| `BubbleEditorStore` | Edit session lifecycle, dirty detection, optimistic-concurrency save, conflict recovery | `Stores/BubbleEditorStore.swift` | `CrossPaste.Core/Stores/BubbleEditorStore.cs` | `stores/bubble_editor_store.rs` |
| `DevicesStore` | Local/paired/nearby devices, Pairing v3 sessions & token-card countdown, blacklist/note actions | `Stores/DevicesStore.swift` | `CrossPaste.Core/Stores/DevicesStore.cs` | `stores/devices_store.rs` |
| `SettingsStore` | Persisted settings snapshot, patch commands, network interfaces list, source filter list | `Stores/SettingsStore.swift` | `CrossPaste.Core/Stores/SettingsStore.cs` | `stores/settings_store.rs` |
| `NetworkProfileStore` *(Windows-specific)* | Windows Public/Private network-profile diagnosis banner/modal state & profile refresh | *(N/A — Windows firewall profile warning)* | `CrossPaste.Core/Stores/NetworkProfileStore.cs` | *(N/A — Windows firewall profile warning)* |
| `ShortcutsStore` | Shortcut bindings snapshot, key capture, conflict/update commands | `Stores/ShortcutsStore.swift` | `CrossPaste.Core/Stores/ShortcutsStore.cs` | `stores/shortcuts_store.rs` |
| `StorageStore` | Storage statistics, clean policy, import/export with transfer progress | `Stores/StorageStore.swift` | `CrossPaste.Core/Stores/StorageStore.cs` | `stores/storage_store.rs` |
| `PluginsStore` | Plugin catalog snapshot, enable/disable approval flow, plugin action execution | `Stores/PluginsStore.swift` | `CrossPaste.Core/Stores/PluginsStore.cs` | `stores/plugins_store.rs` |
| `NotificationStore` | Live toast notifications + persisted notification center history & read state | `Stores/NotificationStore.swift` | `CrossPaste.Core/Stores/NotificationStore.cs` | `stores/notification_store.rs` |
| `LocaleStore` | Active locale, RTL layout direction, `translate(key, args)` helper, menu/UI refresh signal | `Stores/LocaleStore.swift` | `CrossPaste.Core/Stores/LocaleStore.cs` | `stores/locale_store.rs` |
| `UpdateCheckStore` | Release metadata check, proxy validation, changelog badge state | `Stores/UpdateCheckStore.swift` | `CrossPaste.Core/Stores/UpdateCheckStore.cs` | `stores/update_check_store.rs` |

### Standard Store Lifecycle Contract

Every Store exposes the same conceptual lifecycle methods (idiomatically named per language):

- `attach(host)` / `start()` — loads initial snapshot (when applicable) and registers managed snapshot/event subscriptions for the store's owning scope (app-scoped at `AppHost` startup, or window-scoped when its panel/window opens).
- `detach()` / `stop()` — cancels subscription handles and closes/invalidates all mailboxes/queues synchronously when the owning scope ends (host shutdown for app-scoped stores; window close for window-scoped stores).
- **Read-only state properties** — consumed by Views and Controllers.
- **Semantic intent methods** — e.g., `setSearchText(...)`, `selectPaste(id:)`, `updateSettings(patch:)`, `pairNearbyDevice(id:)`, encapsulating validation, optimistic/generation guards, and error surfacing.

---

## Standard Pattern 3: Canonical Controller & Platform Adapter Catalog

Window orchestration and OS integrations live in L3, separated cleanly from both L2 Stores and L4 Views:

| Canonical Role | Responsibility | macOS (`apps/macos`) | Windows (`apps/windows`) | Linux (`apps/linux`) |
|---|---|---|---|---|
| `AppLifecycleController` | Single-instance boot, `AppHost` start/partial-startup/shutdown, launch options | `Controllers/AppLifecycleController.swift`, `LaunchOptions.swift` | `CrossPaste.Core/Controllers/AppLifecycleController.cs`, `LaunchOptions.cs` | `controllers/lifecycle.rs`, `controllers/launch.rs` |
| `AppShellCoordinator` | Bridges L2 Stores to `AppLifecycleController`, coordinates app-wide attach/detach & host-scoped actions so L4 Views never touch `AppHost` | `Controllers/AppDelegate.swift` + `AppLifecycleController.swift` | `CrossPaste.Windows/Controllers/AppShellCoordinator.cs` | `controllers/app_shell.rs` |
| `SearchWindowController` | Bottom full-width non-activating search panel, active-screen placement, focus restore | `Controllers/FloatingPanelController.swift` | `Views/Search/MainWindow*.cs` | `ui/search/{mod,bootstrap,lifecycle,events,render,actions}.rs`, `platform/wayland_layer_shell.rs`, `platform/x11_window.rs` |
| `MainWindowController` | Centered `600×700` Main Window, sidebar routing, Pairing v3 user-vs-system trigger | `Controllers/MainWindowController.swift` | `Views/MainWindow/CrossPasteMainWindow*.cs` | `ui/main_window/{mod,bootstrap,lifecycle,events,render,commands,router}.rs` |
| `BubbleWindowController` | Card-anchored `480×360` modal editor window & attention flash | `Controllers/BubbleWindowController.swift` | `Views/BubbleEditor/BubbleEditorWindow.cs` | `ui/bubble_editor.rs` |
| `PastePanelWindowController` | Edge-docked floating button + `300×420` quick paste panel, fullscreen suppression | `Controllers/PastePanelWindowController.swift` | `Controllers/PastePanelWindowController.cs`, `Views/PastePanel/{FloatingPasteButtonWindow,FloatingPastePanelWindow}.cs` | `ui/paste_panel.rs` |
| `PasteActionController` | Copy/paste/cut execution, permission fallback HUD, auto-paste keystroke injection | `Controllers/PasteActionController.swift` | `CrossPaste.Core/Controllers/PasteActionController.cs` | `controllers/paste_action.rs` |
| `TrayController` | System tray icon, localized context menu, first-launch guide bubble | `Controllers/AppDelegate.swift` + `MainMenuBuilder.swift` | `Controllers/TrayController.cs` + `Views/Overlays/TrayGuideBubbleWindow.cs` | `ui/tray.rs` |
| `GlobalHotKeyManager` | Global shortcut registration & dispatch | `Platform/GlobalHotKeyManager.swift` | `Platform/WindowsGlobalHotKeyManager.cs` | `platform/x11_hotkeys.rs`, `platform/wayland_shortcuts.rs`, `platform/kde_shortcuts.rs` |
| `NetworkStateMonitor` | OS network-change & wake notifications into `AppHost` | `Platform/MacOSNetworkStateMonitor.swift` | `Platform/WindowsNetworkStateMonitor.cs` + `CrossPaste.Core/Controllers/NetworkStateMonitorCoordinator.cs` | `platform/network_monitor.rs` |
| `OcrService` | Platform-native image text extraction | `Platform/ImageOCRService.swift` *(Vision)* | `Platform/WindowsOcrService.cs` + `CrossPaste.Core/Helpers/WindowsOcrCore.cs` | `platform/ocr.rs` |

---

## Standard Directory Layout Across All Three Shells

Each shell maps the four layers onto an idiomatic, predictable directory structure:

```text
apps/macos/Sources/CrossPasteCore/          # Target grouping (SwiftPM auto-discovers subdirs)
  Core/                                     # MainActorMailboxes (CoalescingMailbox, EventQueue, CoalescingListenerBridge, ManagedSubscription),
                                            # CrossPasteErrorFormatter, CancellationToken
  Stores/                                   # Canonical L2 *Store.swift files (no SwiftUI.View or L3 controller references)
    History/                                # HistoryStore.swift, HistoryStore+Pagination.swift, HistoryStore+Tags.swift, HistoryStore+Actions.swift
  Controllers/                              # AppDelegate, AppLifecycleController, FloatingPanel, MainWindow, Bubble, PastePanel, PasteAction, MainMenuBuilder, FallbackHUD, LaunchOptions
  Platform/                                 # Strictly SwiftUI-free OS adapters & caches:
                                            # GlobalHotKeyManager, MacOSNetworkStateMonitor, SparkleUpdaterBridge, RichTextAttributedAdapter,
                                            # ImageOCRService, ImageCache, VideoThumbnailCache, FileIconCache, RichTextPreviewCache, CardDragProvider,
                                            # IconColorExtractor, SourceIconCropper
  Theme/                                    # CrossPasteTheme, CrossPasteFont, ColorFormatting, CrossPasteIconView, Icons/
  Views/                                    # L4 SwiftUI views (no AppHost / lifecycle / mailbox subscription calls)
    Search/                                 # HistoryPanelView, CardDisplayParity, PasteCard/{CardMediaViews,CardPreviewOverlayViews,PasteCard*}, IMESearchField,
                                            # ImageCardPreview, HorizontalStripScrollbar, VirtualizedHorizontalCardStripView, PasteDetailSheetView, ...
    MainWindow/                             # MainWindowView, Devices/, Settings/, StorageViews, ExtensionViews, ChangeLogView, NotificationCenterView, ...
    BubbleEditor/                           # BubbleEditorView, BubbleWindowMetrics, ColorPickerSheetView
    PastePanel/                             # PastePanelView, PastePanelMetrics
    Components/                             # AsyncCachedImage, AnimatedCrossPasteLogoView, AnimatedSegmentedControl, DialogComponents, NotificationToastOverlay, ...

apps/windows/src/
  CrossPaste.Core/                          # L2 GUI-free C# library (no Microsoft.UI.Xaml)
    Bridges/                                # UiMailboxes (UiDrainScheduler, UiCoalescingMailbox, UiEventQueue, CoalescingListenerBridge, ManagedSubscription),
                                            # IUiDispatcher, ICrossPasteHost
    Stores/                                 # Canonical *Store.cs files (including Windows-only NetworkProfileStore)
      History/                              # HistoryStore.cs, HistoryStore.Pagination.cs, HistoryStore.Tags.cs, HistoryStore.Actions.cs
    Controllers/                            # AppLifecycleController, PasteActionController, NetworkStateMonitorCoordinator, LaunchOptions, PreviousAppFocusTracker
    Helpers/                                # Thin FFI adapters & Windows-only pure helpers (RTF codec, QR renderer, OCR core, etc.)
  CrossPaste.Windows/                       # L3/L4 WinUI 3 + Win32 shell (App.xaml, App.xaml.cs, app.manifest at root)
    Controllers/                            # L3 AppShellCoordinator, TrayController, PastePanelWindowController
    Icons/                                  # CrossPasteIcons.g.cs, CrossPasteIconView.cs
    Platform/                               # Win32Interop.*, DispatcherQueueUiDispatcher, HotKey, NetworkMonitor, SystemThemeMonitor, Ocr, RichEditAdapter,
                                            # ThemeBrushHelper, CardImageCache, CardMediaServices, AlwaysActiveDesktopAcrylicBackdrop, MemoryPressureReleaser
    Views/                                  # L4 WinUI 3 views: Search/ (MainWindow*.cs, PasteCardControl*.cs, ...), MainWindow/, BubbleEditor/, PastePanel/, Overlays/, Components/

apps/linux/src/
  mailbox.rs                                # L2 LatestValueMailbox<T>, OrderedEventQueue<T>, CoalescingListener, EventQueueListener,
                                            #    CoalescedSubscription, QueuedSubscription (strictly GTK/GLib-free)
  stores/                                   # L2 GTK-free Rust stores (aligned 1:1 with macOS/Windows catalog)
    history_store.rs, paste_panel_store.rs, bubble_editor_store.rs,
    devices_store.rs, settings_store.rs,
    shortcuts_store.rs, storage_store.rs, plugins_store.rs,
    notification_store.rs, locale_store.rs, update_check_store.rs
  controllers/                              # L3 app_shell.rs, lifecycle.rs, paste_action.rs, session.rs, launch.rs
  platform/                                 # L3 x11_*, wayland_*, kde_shortcuts.rs, portal_settings.rs, network_monitor.rs, ocr.rs, sound.rs
  ui/                                       # L4 GTK4 views only (no AppHost or AppLifecycleController imports)
    search/                                 # mod/bootstrap/lifecycle/events/render/actions, top_bar.rs, card_strip/, paste_card/, horizontal_scrollbar.rs
    main_window/                            # mod/bootstrap/lifecycle/events/render/commands/router, devices_pages/, settings_pages/, transfer_pages.rs, secondary_pages/, widgets/
    bubble_editor.rs, paste_panel.rs, detail_dialog.rs, color_picker.rs, tray.rs, theme_css/, media_cache.rs
```

---

## Automated Architecture Boundary Guardrails

All three platforms enforce the 4-layer contract with automated unit tests so future feature work cannot accidentally reintroduce cross-layer leaks:

| Platform | Test File | Enforced Invariants |
|---|---|---|
| **macOS** | [apps/macos/Tests/CrossPasteTests/ArchitectureBoundaryTests.swift](../../apps/macos/Tests/CrossPasteTests/ArchitectureBoundaryTests.swift) | L4 `Views/` never references `AppHost`, `AppLifecycleController`, or mailbox/subscription primitives; L2 `Stores/` never declares SwiftUI `View`s or references L3 controllers/windows; L2 `Core/` has zero `SwiftUI`/`AppKit` imports or upper-layer references; L3 `Platform/` stays SwiftUI-free and preserves stratified media/cache modules (`CardMediaHelpers.swift` stays removed, `CardDisplayParity.swift` declares no `View`s); `Stores/History/` submodules stay intact |
| **Windows** | [apps/windows/tests/CrossPaste.Core.Tests/ArchitectureBoundaryTests.cs](../../apps/windows/tests/CrossPaste.Core.Tests/ArchitectureBoundaryTests.cs) | L2 `CrossPaste.Core` stays WinUI-free (`Microsoft.UI.Xaml` / `CrossPaste.Windows`); L4 `CrossPaste.Windows/Views/` never references `ICrossPasteHost`, `AppHost`, `AppLifecycleController`, `MemoryPressureReleaser`, or mailbox/subscription primitives; L3 `CrossPaste.Windows/Controllers/` owns `AppShellCoordinator`, `TrayController`, and `PastePanelWindowController`; `Stores/History/` submodules stay intact |
| **Linux** | [apps/linux/src/controllers/app_shell.rs](../../apps/linux/src/controllers/app_shell.rs) (`ui_layer_never_imports_app_host_or_lifecycle_controller`, `stores_and_mailbox_never_import_gtk_or_glib`) | L4 `ui/` never imports `AppHost` or `AppLifecycleController` (routes through `AppShellCoordinator` & L2 stores); L2 `stores/` and `mailbox.rs` never import `gtk4`, `gdk4`, `gio`, or `glib` |

---

## Shared Presentation Core (`crosspaste-ui-core` + `crosspaste-ffi`)

All deterministic cross-platform UI logic now lives in `crates/crosspaste-ui-core` (decoupled from `crosspaste-storage` and built on Sans-I/O backend domain crates) and is projected to Swift and C# through modular files in `crates/crosspaste-ffi/src/`:

| Module in `crosspaste-ui-core` | FFI Facade (`crosspaste-ffi`) | Shared Responsibilities |
|---|---|---|
| `layout_metrics.rs` | `layout.rs` | 1:1 Kotlin window placement, clamping, card sizing, bubble anchor/tail geometry, paste-panel docking, scrollbar & segmented-control metrics |
| `card_display.rs` | `card_display.rs` | Card title fallback, subtitle/metadata formatting, preview truncation, URL/file/color/HTML display normalization, Top-9 badge rules, open-target resolution |
| `color.rs` | `theme.rs` | Hex/RGB/HSL/HSV formatting & parsing, WCAG contrast (`getBestTextColor`), RGBA dominant-color extraction, source-icon bounding-box crop math |
| `search_navigation.rs` | `search_navigation.rs` | Pure keyboard navigation reducer (arrows, Home/End, Tab, Top-9 shortcuts, tag reorder, multi-select range transitions) |
| `history_window.rs`, `history.rs`, `virtual_strip.rs` | `history_window.rs`, `history.rs` | Keyset ordering, contiguous live-snapshot merging, deduplication, in-place removal detection, ordered multi-selection reconciliation, `HistoryWindowReducer` pagination/tail-refresh state machine, virtualized horizontal card strip geometry |
| `devices.rs`, `network_interfaces.rs`, `network_profile.rs` | `devices.rs` | Device view models, Pairing v3 acceptor token-card filtering & PIN countdown progress, network interface & profile helpers |
| `theme.rs`, `glyph.rs`, `rich_text.rs`, `relative_time.rs`, `i18n.rs`, `image_size.rs` | `theme.rs`, `glyph.rs`, `i18n.rs` | Theme palette tokens, vector glyph specs, rich-text document model, relative timestamps, Fluent localization & RTL layout direction |
| `editor.rs`, `extensions.rs`, `plugins.rs`, `share.rs`, `shortcuts.rs`, `settings.rs`, `storage.rs`, `notifications.rs`, `notification_center.rs`, `sync_progress.rs`, `changelog.rs`, `updates.rs`, `cli_tool.rs`, `guide.rs` | Matching domain modules in `crates/crosspaste-ffi/src/` | Typed snapshots, command/validation DTOs, changelog inline markdown parsing, update-check metadata, CLI installer & share helpers |
| `host/` | `host.rs` | `AppHost` query/command/subscription facade consumed by Linux L3 `AppShellCoordinator` directly and by macOS/Windows via UniFFI |

### Architecture Refactoring Series — Completed

The incremental convergence series is now complete across the Rust workspace and all three desktop shells:

- **Workspace & Backend Decoupling (PRs #299–#303, #306–#308, #311)**: Modularized `crosspaste-ffi` and `AppHost`, eliminated internal module cycles and late bindings in `crosspaste-app`, split `SqlPasteDao` and sync/pairing/routing services into cohesive submodules, extracted standalone `crosspaste-cli`, `crosspaste-mcp`, and `crosspaste-plugin` crates, sealed `crosspaste-platform` behind explicit OS boundaries, and extracted Sans-I/O protocol/pairing/routing state machines.
- **L1/L3/L4 Stratification & View Decomposition (PRs #304–#305, #309–#310, #312)**: Decoupled `crosspaste-ui-core` from `crosspaste-storage`, isolated Linux (`controllers/app_shell.rs`) and Windows (`Controllers/AppShellCoordinator.cs`, `TrayController.cs`, `PastePanelWindowController.cs`) L3/L4 boundaries, split monolithic Search/MainWindow/PasteCard views across all three shells, sank remaining shared pure UI helpers into `crosspaste-ui-core`/`crosspaste-ffi`, and stratified macOS `Platform/` media/cache services from `Views/`.
- **Three-Platform L2 Store/Mailbox Convergence & Guardrails (Closing PR)**: Unified generic listener bridges and `ManagedSubscription` / `CoalescedSubscription` / `QueuedSubscription` lifecycle primitives across macOS, Windows, and Linux; modularized `HistoryStore` across all three shells; introduced `CrossPasteErrorFormatter` on macOS; added `ArchitectureBoundaryTests.swift` on macOS plus strengthened Windows and Linux boundary suites to lock in all four layers against regression.

---

## Checklist for New UI Features & Reviews

Before writing or reviewing any UI change on macOS, Windows, or Linux:

1. **Parity check**: Did you check [ui-spec/README.md](ui-spec/README.md) and the Kotlin source for 1:1 placement, sizing, and content?
2. **Core-first check**: Is any part of the logic pure calculation, formatting, geometry, or state reduction? If yes, add it to `crosspaste-ui-core` (+ `crosspaste-ffi`) instead of duplicating it in Swift/C#/GTK.
3. **Layer check**: Are subscriptions and domain state in an L2 Store (not inside a View), using `ManagedSubscription` / `CoalescedSubscription` / `QueuedSubscription` with the right delivery primitive (latest-value mailbox for replaceable snapshots; ordered event queue for discrete events) and owner-scoped cancellation?
4. **Cross-platform symmetry check**: Does the new Store/Controller/View name match the canonical catalog above so the other two shells can mirror it 1:1?
5. **Testability check**: Can the new Store/pure logic be unit-tested without launching a GUI window?
6. **Boundary guardrail check**: Do the platform's automated architecture boundary tests (`ArchitectureBoundaryTests.swift`, `ArchitectureBoundaryTests.cs`, `controllers/app_shell.rs` tests) pass without weakening any rule?
