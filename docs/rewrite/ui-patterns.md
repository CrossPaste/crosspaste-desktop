# Three-Platform Native UI Design Patterns & Convergence Contract

CrossPaste's three desktop shells—**macOS** (SwiftUI + AppKit), **Windows** (C# + WinUI 3), and **Linux** (Rust + GTK4)—share `crosspaste-ui-core` (directly on Linux; via `crosspaste-ffi` UniFFI bindings on macOS and Windows) and render the exact same windows, layout proportions, and user interactions (see [ui-spec/README.md](ui-spec/README.md)).

Even though each shell uses a different language and UI toolkit, **their architectural patterns, layer boundaries, domain store names, data flow, and platform-adapter seams must stay isomorphic**. When a feature is added or a bug is fixed on one platform, a maintainer should be able to map it 1:1 to the exact counterpart module, store method, and data-flow stage on the other two platforms.

---

## Core Principle: Isomorphic Architecture, Idiomatic Rendering, Shared Pure Logic

1. **Sink pure UI logic into `crosspaste-ui-core` first.** Never maintain three copies of geometry math, color formatting, keyboard navigation state machines, or display formatting across Swift, C#, and Rust.
2. **Keep architecture, state boundaries, and naming identical across all three shells.** Every shell follows the same 4-layer model, the same Unidirectional Data Flow (UDF) + Snapshot Mailbox / Ordered Event Queue pattern, and the same canonical Domain Store and Controller catalog.
3. **Keep rendering and reactivity idiomatic to each toolkit.** Do not fight the native UI framework:
   - **macOS (SwiftUI + AppKit)**: `@MainActor` reactive stores (`ObservableObject` / `@Observable`) driving declarative SwiftUI views, backed by AppKit window controllers (`NSPanel` / `NSWindow`).
   - **Windows (C# + WinUI 3)**: GUI-free C# stores in `CrossPaste.Core` marshaled via `IUiDispatcher` (`DispatcherQueue`) driving WinUI 3 views in `CrossPaste.Windows`.
   - **Linux (Rust + GTK4)**: GTK-free Rust stores (`stores/`) driven via `LatestValueMailbox<T>` + GLib `MainContext` applying incremental updates to GTK4 widget trees.

---

## Cross-Pollination: What Each Shell Contributes to the Standard

Rather than forcing one platform's quirks onto the others, the unified standard adopts the strongest pattern already proven in each shell:

| Borrowed From | Proven Pattern | Adopted Across All Three Shells |
|---|---|---|
| **Windows** (`CrossPaste.Core`) | Strict separation of GUI-free presentation core (`CrossPaste.Core`) from GUI toolkit code (`CrossPaste.Windows`), with `ICrossPasteHost` + `IUiDispatcher` seams | Every shell isolates GUI-free stores/models from toolkit code so stores can be unit-tested without launching a real GUI or Tokio host |
| **Linux** (`mailbox.rs`, `history_store.rs`) | One generic `LatestValueMailbox<T>` coalescing primitive and narrow host/subscription traits | Replace per-store copy-pasted `*ListenerBridge` lock boilerplate with generic snapshot-coalescing and ordered-event bridges per shell |
| **macOS** (`Sources/CrossPasteCore`) | Focused, surface-scoped view and controller files with declarative view-consumes-store discipline | Keep views thin and split by UI surface (avoid 5k+ line monolithic UI files mixing subscriptions, business state, and widget construction) |
| **Shared Rust** (`crosspaste-ui-core`) | Pure presentation modules (`theme.rs`, `relative_time.rs`, `rich_text.rs`, `changelog.rs`, `updates.rs`) exposed once via `crosspaste-ffi` | Expand `crosspaste-ui-core` to own pure layout metrics, card display rules, color/icon analysis, navigation reducers, and pairing UI helpers |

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
|     AppLifecycleController, FloatingPanelController, MainWindowController,  |
|     BubbleWindowController, PastePanelWindowController,                     |
|     PasteActionController, TrayController, HotKeyManager, NetworkMonitor,   |
|     OcrService, SystemThemeMonitor                                          |
|     - Owns window geometry, focus/non-activating behavior, IME, D&D, tray   |
|     - Isolates OS APIs behind testable protocols / interfaces / traits      |
+------------------------------------+----------------------------------------+
                                     | Coordinates lifecycle & OS actions
+------------------------------------v----------------------------------------+
| L2. Domain Stores & Pure View Models (GUI-Free, Unit-Testable)              |
|     HistoryStore, PastePanelStore, DevicesStore, SettingsStore,             |
|     ShortcutsStore, StorageStore, PluginsStore, NotificationStore,          |
|     LocaleStore, UpdateCheckStore, BubbleEditorStore, NetworkProfileStore   |
|     - Owns transient view state, subscription handles, generation guards    |
|     - Bridges background Rust callbacks via generic snapshot/event mailboxes  |
|     - No AppKit/SwiftUI view, WinUI, or GTK4 widget dependencies            |
+------------------------------------+----------------------------------------+
                                     | Queries, commands, subscriptions
+------------------------------------v----------------------------------------+
| L1. Shared Presentation Core (crosspaste-ui-core + crosspaste-ffi)          |
|     AppHost, typed snapshots, Fluent i18n, ThemePalette, RichTextDocument,  |
|     RelativeTime, plus shared pure UI logic (metrics, navigation, display)  |
+-----------------------------------------------------------------------------+
```

### Hard Boundary Rules

1. **L4 (Views) must never import or invoke `AppHost` / `crosspaste-ffi` directly for mutations or subscriptions.** All data flows in from L2 Stores; all user actions dispatch to L2 Stores or L3 Controllers.
2. **L2 (Stores) must never import GUI widget toolkits** (no `Microsoft.UI.Xaml` in `CrossPaste.Core`, no `gtk4` widgets in Linux `stores/`, no `NSWindow`/`SwiftUI.View` layout code in macOS `Stores/`).
3. **L3 (Platform Adapters) must sit behind a narrow interface** whenever their behavior affects testable logic (e.g., `AccessibilityPermissionChecking` / `PasteKeystrokeDispatching` on macOS, `IUiDispatcher` / `ICrossPasteHost` on Windows, `HistoryHost` / `HistorySubscription` traits on Linux).
4. **Pure Logic Ownership Rule (L1 vs. L2):**
   - Put it in **L1 (`crosspaste-ui-core`)** if it is deterministic pure logic with identical semantics across all three platforms (layout geometry formulas, display truncation/formatting, color conversion/contrast, icon dominant color & cropping math, keyboard navigation state transitions, pairing token countdown/visibility rules, changelog inline parsing).
   - Keep it in **L2 (Shell Store)** if it owns per-window transient state, subscription handles, UI-thread marshaling, or platform-specific view-model adaptation (e.g., binding native image handles or toolkit focus state).
   - Keep it in **L3 (Controller / Platform)** if it interacts with OS windowing, hotkeys, tray, permissions, IME, drag-and-drop, or OS-native OCR/updater APIs.

---

## Standard Pattern 1: Unidirectional Data Flow + Generic Snapshot/Event Mailboxes

Subscriptions from `crosspaste-ui-core` deliver callbacks on background Rust threads in **two distinct delivery semantics**, and all three shells MUST handle both consistently:

1. **Replaceable state snapshots** (`HistorySnapshot`, `DevicesSnapshot`, `SettingsSnapshot`, `ShortcutsSnapshot`, `PluginListSnapshot`, `LocaleSnapshot`, `SyncProgressSnapshot`, `NotificationCenterSnapshot`, `NetworkInterfacesSnapshot`, `NetworkProfileSnapshot`, transfer progress): use a **Latest-Value Coalescing Mailbox** (`CoalescingMailbox<T>`), which overwrites any undrained older snapshot and schedules at most one UI wakeup.
2. **Discrete event streams** (e.g., `NotificationListener` emitting individual `UiNotification` events): **must NOT overwrite earlier undrained events**. Use an **Ordered Event Queue** (`EventQueue<T>`) that buffers events in FIFO order, coalesces UI-thread wakeups to drain the batch in order, and drops buffered events immediately once closed/invalidated—preserving every distinct toast, error/warning, sound, and system notification.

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

### Required Invariants (All Three Shells)

- **Generic bridges per shell** instead of per-store lock boilerplate:
  - **Linux**: Reuse `LatestValueMailbox<T>` ([apps/linux/src/mailbox.rs](../../apps/linux/src/mailbox.rs)) for all replaceable snapshot stores, and pair it with an ordered wakeup-coalescing queue for discrete `UiNotification` events.
  - **macOS**: Consolidate the 11 hand-rolled listener bridges (`*ListenerBridge` + `PluginsListenerAdapter`, most of which currently spawn uncoalesced `Task { @MainActor }` per callback, such as `DevicesListenerBridge` and `SettingsListenerBridge`) onto one generic `MainActorCoalescingMailbox<T>` (for replaceable snapshots) and one generic `MainActorEventQueue<T>` (for discrete `NotificationListener` events).
  - **Windows**: Consolidate the 12 per-store `*ListenerBridge` classes in `CrossPaste.Core` onto one generic `UiCoalescingMailbox<T>` (for replaceable snapshots) and `UiEventQueue<T>` (for discrete `NotificationListener` events), both backed by `IUiDispatcher`.
- **Owner-scoped immediate cancellation**: Cancel a Rust subscription handle and close/invalidate its mailbox/queue synchronously when its **owning scope** ends so already-queued callbacks are discarded before touching UI state:
  - **Window-scoped stores** (e.g., Search Window's `HistoryStore`, Quick Paste Panel's `PastePanelStore`) cancel when that window closes.
  - **App-scoped stores** (e.g., `DevicesStore`, `NotificationStore`, `SettingsStore`, `LocaleStore`, `ShortcutsStore`, `PluginsStore`, `StorageStore`) attach when `AppHost` starts and stay subscribed across window close/reopen until the store detaches or the host shuts down—so background events such as incoming remote Pairing v3 requests (`DevicesStore` → `MainWindowController.show(trigger: .system)`) still wake a closed Main Window.
- **`generation` + `request_id` guarding on async queries**: Increment the monotonic `generation` counter **only when starting/re-activating or replacing the live subscription query** (opening/reopening a window subscription so cached items from a prior session cannot be acted on before the first fresh snapshot arrives, changing search text or kind/tag filters, or expanding the live subscription window via `set_query`). Cursor-based **tail page loads** under the same live query (once the live window reaches `MAX_HISTORY_LIMIT`) MUST **keep the current `generation`** and guard stale page responses with a separate monotonic `request_id`—otherwise incrementing `generation` on a tail page load would cause `apply_snapshot` to reject subsequent live snapshots carrying the original `query_generation`.
- **No store locks across callbacks or FFI calls**: Never hold a mutex while invoking a UI listener or calling back into Rust.

---

## Standard Pattern 2: Canonical Domain Store Catalog

Every desktop domain maps to one canonical Store across all three shells. Names follow each language's casing convention (`PascalCase` in Swift/C#, `snake_case` files + `PascalCase` structs in Rust):

| Canonical Store | Responsibility | macOS (`apps/macos`) | Windows (`apps/windows`) | Linux (`apps/linux`) |
|---|---|---|---|---|
| `HistoryStore` | Search window query, kind/tag filters, pagination cursor, selection, multi-select, sync progress overlay | `Stores/HistoryStore.swift` | `CrossPaste.Core/Stores/HistoryStore.cs` | `stores/history_store.rs` |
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

- `attach(host)` / `start()` — loads initial snapshot (when applicable) and registers snapshot/event subscriptions for the store's owning scope (app-scoped at `AppHost` startup, or window-scoped when its panel/window opens).
- `detach()` / `stop()` — cancels subscription handles and closes/invalidates all mailboxes/queues when the owning scope ends (host shutdown for app-scoped stores; window close for window-scoped stores).
- **Read-only state properties** — consumed by Views and Controllers.
- **Semantic intent methods** — e.g., `setSearchText(...)`, `selectPaste(id:)`, `updateSettings(patch:)`, `pairNearbyDevice(id:)`, encapsulating validation, optimistic/generation guards, and error surfacing.

---

## Standard Pattern 3: Canonical Controller & Platform Adapter Catalog

Window orchestration and OS integrations live in L3, separated cleanly from both L2 Stores and L4 Views:

| Canonical Role | Responsibility | macOS (`apps/macos`) | Windows (`apps/windows`) | Linux (`apps/linux`) |
|---|---|---|---|---|
| `AppLifecycleController` | Single-instance boot, `AppHost` start/partial-startup/shutdown, launch options | `Controllers/AppLifecycleController.swift`, `LaunchOptions.swift` | `CrossPaste.Core/Controllers/AppLifecycleController.cs`, `LaunchOptions.cs` | `controllers/lifecycle.rs`, `controllers/launch.rs` |
| `SearchWindowController` | Bottom full-width non-activating search panel, active-screen placement, focus restore | `Controllers/FloatingPanelController.swift` | `Views/Search/MainWindow.xaml.cs` | `ui/search/mod.rs`, `ui/search/actions.rs`, `platform/wayland_layer_shell.rs`, `platform/x11_window.rs` |
| `MainWindowController` | Centered `600×700` Main Window, sidebar routing, Pairing v3 user-vs-system trigger | `Controllers/MainWindowController.swift` | `Views/MainWindow/CrossPasteMainWindow*.cs` | `ui/main_window/{mod,bootstrap,lifecycle,events,render,commands,router}.rs` |
| `BubbleWindowController` | Card-anchored `480×360` modal editor window & attention flash | `Controllers/BubbleWindowController.swift` | `Views/BubbleEditor/BubbleEditorWindow.cs` | `ui/bubble_editor.rs` |
| `PastePanelWindowController` | Edge-docked floating button + `300×420` quick paste panel, fullscreen suppression | `Controllers/PastePanelWindowController.swift` | `Views/PastePanel/PastePanelWindowController.cs`, `FloatingPasteButtonWindow.cs`, `FloatingPastePanelWindow.cs` | `ui/paste_panel.rs` |
| `PasteActionController` | Copy/paste/cut execution, permission fallback HUD, auto-paste keystroke injection | `Controllers/PasteActionController.swift` | `CrossPaste.Core/Controllers/PasteActionController.cs` | `controllers/paste_action.rs` |
| `TrayController` | System tray icon, localized context menu, first-launch guide bubble | `Controllers/AppDelegate.swift` + `MainMenuBuilder.swift` | `App.xaml.cs` + `Views/Overlays/TrayGuideBubbleWindow.cs` | `ui/tray.rs` |
| `GlobalHotKeyManager` | Global shortcut registration & dispatch | `Platform/GlobalHotKeyManager.swift` | `Platform/WindowsGlobalHotKeyManager.cs` | `platform/x11_hotkeys.rs`, `platform/wayland_shortcuts.rs`, `platform/kde_shortcuts.rs` |
| `NetworkStateMonitor` | OS network-change & wake notifications into `AppHost` | `Platform/MacOSNetworkStateMonitor.swift` | `Platform/WindowsNetworkStateMonitor.cs` + `CrossPaste.Core/Controllers/NetworkStateMonitorCoordinator.cs` | `platform/network_monitor.rs` |
| `OcrService` | Platform-native image text extraction | `Platform/CardMediaHelpers.swift` *(Vision)* | `Platform/WindowsOcrService.cs` + `CrossPaste.Core/Helpers/WindowsOcrCore.cs` | `platform/ocr.rs` |

---

## Standard Directory Layout Across All Three Shells

Each shell maps the four layers onto an idiomatic, predictable directory structure:

```text
apps/macos/Sources/CrossPasteCore/          # Target grouping (SwiftPM auto-discovers subdirs)
  Core/                                     # Generic MainActorCoalescingMailbox, MainActorEventQueue, CancellationToken, protocols
  Stores/                                   # Canonical *Store.swift files (no AppKit/SwiftUI view code)
  Controllers/                              # AppLifecycle, FloatingPanel, MainWindow, Bubble, PastePanel, PasteAction
  Platform/                                 # GlobalHotKey, NetworkMonitor, SparkleBridge, RichTextAttributedAdapter, OCR
  Theme/                                    # CrossPasteTheme, CrossPasteFont, Icons/
  Views/
    Search/                                 # HistoryPanelView, PasteCard/, IMESearchField, HorizontalStripScrollbar, ...
    MainWindow/                             # MainWindowView, Devices/, Settings/, StorageViews, ExtensionViews, ...
    BubbleEditor/                           # BubbleEditorView, ColorPickerSheetView
    PastePanel/                             # PastePanelView
    Components/                             # AnimatedCrossPasteLogoView, AnimatedSegmentedControl, DialogComponents, ...

apps/windows/src/
  CrossPaste.Core/                          # L2 GUI-free C# library (already well-separated)
    Bridges/                                # Generic UiCoalescingMailbox<T>, UiEventQueue<T>, IUiDispatcher, ICrossPasteHost
    Stores/                                 # Canonical *Store.cs files (including Windows-only NetworkProfileStore)
    Controllers/                            # AppLifecycleController, PasteActionController, NetworkStateMonitorCoordinator
    Helpers/                                # Minimal Windows-only pure helpers (RTF codec, QR renderer, etc.)
  CrossPaste.Windows/                       # L3/L4 WinUI 3 + Win32 shell (App.xaml, App.xaml.cs, app.manifest at root)
    Icons/                                  # CrossPasteIcons.g.cs, CrossPasteIconView.cs
    Platform/                               # Win32Interop.*, DispatcherQueueUiDispatcher, HotKey, NetworkMonitor, SystemThemeMonitor, Ocr, RichEditAdapter, ThemeBrushHelper, CardImageCache, CardMediaServices
    Views/                                  # Search, MainWindow, BubbleEditor, PastePanel, Overlays, Components

apps/linux/src/
  mailbox.rs                                # Generic LatestValueMailbox<T> + ordered event queue (shared by all stores)
  stores/                                   # L2 GTK-free Rust stores (aligned with macOS/Windows catalog)
    history_store.rs, paste_panel_store.rs, bubble_editor_store.rs,
    devices_store.rs, settings_store.rs,
    shortcuts_store.rs, storage_store.rs, plugins_store.rs,
    notification_store.rs, locale_store.rs, update_check_store.rs
  controllers/                              # L3 lifecycle.rs, paste_action.rs, session.rs, launch.rs
  platform/                                 # L3 x11_*, wayland_*, kde_shortcuts.rs, portal_settings.rs, network_monitor.rs, ocr.rs, sound.rs
  ui/                                       # L4 GTK4 views only (no raw AppHost::subscribe_* calls)
    search/                                 # mod/bootstrap/lifecycle/events/render/actions, top_bar.rs, card_strip/, paste_card/, horizontal_scrollbar.rs
    main_window/                            # mod/bootstrap/lifecycle/events/render/commands/router, devices_pages/, settings_pages/, transfer_pages.rs, secondary_pages/, widgets/
    bubble_editor.rs, paste_panel.rs, detail_dialog.rs, color_picker.rs, tray.rs, theme_css/, media_cache.rs
```

---

## Pure-Logic Sinking Backlog (`crosspaste-ui-core`)

The audit of `main` identified **~18,600 lines** of duplicated pure or semi-pure presentation logic across the three shells. These are ranked by **value-to-risk ratio** for sinking into `crosspaste-ui-core` (and exposing via `crosspaste-ffi`):

### Tier 1 — Pure Stateless Logic (High Value, Zero Behavioral Risk)

| Target Module in `crosspaste-ui-core` | Duplicated Shell Files (LOC on `main`) | Total LOC | What Moves to Rust |
|---|---|---|---|
| `layout_metrics.rs` | macOS `SearchWindowMetrics.swift` (413), `PastePanelMetrics.swift` (320), `BubbleWindowMetrics.swift` (265)<br>Windows `SearchWindowMetrics.cs` (640), `PastePanelMetrics.cs` (346), `BubbleWindowMetrics.cs` (570), `MainWindowMetrics.cs` (250), `TrayGuideBubbleMetrics.cs` (530)<br>Linux `layout_metrics.rs` (649), `paste_panel_model.rs` (486), `bubble_editor_model.rs` (463), `main_window_model.rs` metrics | **~4,930** | Exact 1:1 Kotlin window placement, clamping, card sizing, bubble anchor/tail geometry, paste-panel button/panel docking formulas |
| `card_display.rs` | macOS `CardDisplayParity.swift` (987)<br>Windows `CardDisplayParity.cs` (1,437)<br>Linux `card_helpers.rs` (1,311) | **~3,735** | Card title fallback, subtitle/metadata formatting, preview truncation, URL/file/color/HTML display normalization, Top-9 badge rules |
| `color.rs` | macOS `ColorFormatting.swift` (132), `IconColorExtractor.swift` (387), `SourceIconCropper.swift` (283)<br>Windows `ColorFormatting.cs` (91), `IconColorExtractor.cs` (418), `SourceIconCropper.cs` (238)<br>Linux `color.rs` (879), `source_icon_cropper.rs` (507) | **~2,935** | Hex/RGB/HSL/HSV formatting & parsing, WCAG contrast / `getBestTextColor()`, RGBA dominant-color extraction (`DesktopIconColorExtractor`), source-icon bounding-box crop math |
| `search_navigation.rs` | macOS `SearchWindowNavigation.swift` (423)<br>Windows `SearchWindowNavigation.cs` (531)<br>Linux `search_keys.rs` (413) | **~1,367** | Pure keyboard navigation reducer (arrows, Home/End, Tab, Top-9 shortcuts, tag reorder, multi-select range transitions) |
| `devices.rs` *(extend)* | macOS `PairingTokenCardLogic` in `DevicesStore.swift`<br>Windows `DevicesStore.cs`<br>Linux `PairingTokenCardLogic` in `main_window_model.rs` | **~300** | Pairing v3 acceptor token-card filtering (`visible_token_card_sessions`, `self_dismissing_session_ids`), PIN countdown & progress ratio |
| `changelog.rs` *(extend)* | Windows `ChangelogInlineParser.cs` (178) + macOS/Linux inline markdown parsing | **~450** | Structured inline markdown runs (bold/code/links) for What's New / Changelog views |

### Tier 2 — Stateful Store Core (Medium Complexity, Highest Long-Term Maintenance Win)

| Target Module | Duplicated Shell Files (LOC on `main`) | Total LOC | Strategy |
|---|---|---|---|
| `history_window.rs` (`HistoryWindowReducer`) | macOS `Stores/HistoryStore.swift`<br>Windows `CrossPaste.Core/Stores/HistoryStore.cs`<br>Linux `stores/history_store.rs` | **~6,438** | Consolidated keyset ordering, contiguous live-snapshot merging, deduplication, in-place removal detection, ordered multi-selection transitions/reconciliation, and stateful `HistoryWindowReducer` pagination/tail-refresh/retry state machine in `crosspaste-ui-core` (+ `crosspaste-ffi`) |

---

## Phased Rollout Plan

Execute incrementally in small, independently verifiable PRs—**no big-bang rewrite**:

- **Phase 0 (This PR — Contract & Guardrails)**: Land `docs/rewrite/ui-patterns.md` and wire it into `docs/rewrite/ui-architecture.md`, `docs/REWRITE.md`, and `CLAUDE.md`. All new UI features and bug fixes immediately follow the 4-layer model and boundary rules.
- **Phase 1 (Generic Coalescing Bridges + Tier-1 Sinking into `crosspaste-ui-core`)**:
  1. Introduce generic snapshot-mailbox and ordered-event-queue bridges on macOS (`MainActorCoalescingMailbox<T>` / `MainActorEventQueue<T>`) and Windows (`UiCoalescingMailbox<T>` / `UiEventQueue<T>`), replacing hand-rolled per-store `*ListenerBridge` classes.
  2. Sink Tier-1 pure modules (`layout_metrics`, `color`, `card_display`, `search_navigation`, pairing UI helpers) into `crosspaste-ui-core` + `crosspaste-ffi` with full Rust unit tests, then adopt them shell by shell.
- **Phase 2 (macOS Structural Grouping)**: Organize `apps/macos/Sources/CrossPasteCore/` into `Core/`, `Stores/`, `Controllers/`, `Platform/`, `Theme/`, `Views/` and extract `BubbleEditorStore` to match the canonical catalog. Zero behavior change; verified locally with `swift test`.
- **Phase 3 (Linux Store Extraction & View Decomposition)**: *(Sequence after in-flight search-window scroll-jank PRs merge to avoid unnecessary conflicts.)* Extract the inline subscriptions and state out of `apps/linux/src/ui/mod.rs` and `apps/linux/src/ui/main_window/mod.rs` into `apps/linux/src/stores/*` backed by `LatestValueMailbox<T>`, aligning Linux's module map 1:1 with macOS and Windows.
- **Phase 4 (Windows Sub-Folder Tidying & `HistoryStore` Reducer Consolidation)**: Group `CrossPaste.Core` and `CrossPaste.Windows` into matching subfolders, and consolidate the shared `HistoryStore` pagination/merge reducer into `crosspaste-ui-core`.

---

## Checklist for New UI Features & Reviews

Before writing or reviewing any UI change on macOS, Windows, or Linux:

1. **Parity check**: Did you check [ui-spec/README.md](ui-spec/README.md) and the Kotlin source for 1:1 placement, sizing, and content?
2. **Core-first check**: Is any part of the logic pure calculation, formatting, geometry, or state reduction? If yes, add it to `crosspaste-ui-core` (+ `crosspaste-ffi`) instead of duplicating it in Swift/C#/GTK.
3. **Layer check**: Are subscriptions and domain state in an L2 Store (not inside a View), using the right bridge (latest-value mailbox for replaceable snapshots; ordered event queue for discrete events) with owner-scoped cancellation?
4. **Cross-platform symmetry check**: Does the new Store/Controller/View name match the canonical catalog above so the other two shells can mirror it 1:1?
5. **Testability check**: Can the new Store/pure logic be unit-tested without launching a GUI window?
