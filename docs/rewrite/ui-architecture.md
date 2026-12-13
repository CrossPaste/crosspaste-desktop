# Native UI Architecture

CrossPaste uses SwiftUI and AppKit on macOS, C# and WinUI 3 on Windows, and GTK4 on Linux. Each shell owns rendering, window and focus behavior, keyboard input, accessibility, tray integration, and drag and drop. Shared Rust code owns application behavior, queries, commands, and localization. The headless and CLI entry points stay independent of GUI libraries.

## UI Parity with Kotlin Desktop

Every native shell (`apps/macos`, `apps/windows`, `apps/linux`) must follow a strict **1:1 parity rule** against the Kotlin desktop app (`~/crosspaste-desktop`):

- **Strictly 1:1 with Kotlin (`~/crosspaste-desktop`)**:
  - **Window placement and positioning** (screen edge/docking, active-screen calculation, margins/insets, multi-window geometry, and show/hide behavior).
  - **Window sizing and layout proportions** (default/min/max dimensions, horizontal vs. vertical orientation, card sizes, split/drawer/modal layout, and section hierarchy).
  - **Displayed content and interaction structure** (every visible region, header/toolbar/filter bar, card metadata, preview/detail content, context actions, keyboard navigation model, and empty/error states).
- **Platform-native allowed at the leaf-widget level**:
  - Small native controls (buttons, text fields, checkboxes/switches, dropdowns/menus, scrollbars, popovers, focus rings, and system backdrop materials) may retain each operating system's native style (SwiftUI/AppKit, WinUI 3, GTK4).
- **Mandatory workflow before building any UI**:
  - Always inspect the corresponding Compose Desktop source in `~/crosspaste-desktop` (`app/src/desktopMain/...` and `shared-ui/src/commonMain/...`) to extract exact window placement, dimensions, layout structure, and content before writing native UI code. Do not invent substitute layouts (such as replacing Kotlin's layout with a generic vertical list).
  - All three native shells (`apps/macos`, `apps/windows`, and `apps/linux`) must maintain 1:1 parity with Kotlin's window placement, size, and content as features evolve.

## Layers

| Shell | Access to `crosspaste-ui-core` | Rich-text editor |
|---|---|---|
| `apps/macos` (SwiftUI + AppKit) | `crosspaste-ffi` with UniFFI Swift bindings | `NSTextView` |
| `apps/windows` (C# + WinUI 3) | `crosspaste-ffi` with pinned `uniffi-bindgen-cs` C# bindings | `RichEditBox` |
| `apps/linux` (GTK4 via `gtk4-rs`) | Direct Rust dependency | `GtkTextView` |

```text
Swift / C# shells -> crosspaste-ffi --+
                                     +-> crosspaste-ui-core -> crosspaste-app library
GTK shell ---------------------------+                                 ^
                                                                        |
                                                            headless / CLI binary
```

`crosspaste-ui-core` exposes typed queries, commands, and observable snapshots. It calls application services and maps their results into presentation data. The shells access history, settings, pairing, and sync through this public API. Each shell keeps its own transient view state. `crosspaste-ffi` adapts the same API to foreign types, async calls, callbacks, and handles.

For the shared four-layer UI pattern contract (Core vs. Store vs. Controller/Platform vs. View boundaries, generic coalescing mailbox, canonical domain store catalog, cross-platform directory map, and pure-logic sinking roadmap), see [Three-Platform Native UI Design Patterns & Convergence Contract](ui-patterns.md).

## Application Lifecycle

- **One Rust service host per GUI process.** Extract the existing bootstrap, service wiring, and start/shutdown flow into a library target in `crosspaste-app`. The GUI holds one application handle through the presentation API. The Rust host owns Tokio, the database, the single-instance lock, and background services. Startup, commands, and shutdown run asynchronously from the native UI's perspective.
- **Reuse the existing single-instance policy.** GUI and headless contend for the same lock before identity and key-store initialization. A second GUI launch exits cleanly with an already-running diagnostic, and a second headless launch reports a failure. The existing short-lived `pair` and `send-file` commands keep their separate bootstrap path and can run alongside the service.
- **Distinguish partial startup from fatal errors.** When the sync listener cannot bind, the GUI reports sync as unavailable and keeps local history and clipboard operations usable. Headless retains its startup failure behavior. Fatal startup failures clean up any services already started before releasing the lock.
- **Handle login and quit at application scope.** The macOS LaunchAgent targets the bundled GUI executable and passes `--minimize`. The GUI applies the launch-at-login setting on startup. Minimized launch starts the same services with the panel closed. Closing a view cancels its subscriptions. Quitting cancels remaining subscriptions, shuts down services, closes the database, and then releases the instance lock.

## Presentation and Subscriptions

Keep clipboard history, device and pairing state, settings, and transfer progress as separate observable snapshots. Clipboard detail is queried by paste ID on demand. Use the existing services as the source of truth, including the pairing service's current-session snapshot.

### History and Search

- Each panel or search window owns its query text, filters, selection, and scroll anchor. It submits a query to Rust and tracks its generation so a slow response to an older query cannot replace the current results.
- Rust applies filtering and stable ordering, pages with a cursor based on `(created_at_ms, id)` (extending the current `LIMIT`-only DAO queries and adding an `id` tie-breaker to FTS paths), and publishes self-contained, revisioned snapshots of the current bounded result window. Rows carry stable IDs, short previews, and lightweight metadata such as thumbnail paths. Full text, HTML, and image bytes are fetched on demand.
- Coalesce rapid updates to the latest snapshot. A receiver can skip intermediate revisions because each snapshot is complete for its result window. The shell reconciles by stable ID and retains its selection and scroll anchor when those rows are present. Verify this under captures, deletes, filtering, and sync backfill before considering a delta protocol.

### Delivery and UI Actions

- A subscription delivers the current snapshot and subsequent updates. Rust may use Tokio `watch` for these coalescible values. A subscription handle cancels delivery when released. A closed view discards updates already queued for that view. Callbacks run outside store locks and return promptly.
- The Swift shell updates views on the main actor, and WinUI uses its dispatcher. In GTK, the GTK main thread starts a local consumer on the GLib main context. A Rust callback sends thread-safe snapshot data to it through a channel. Use a latest-value mailbox or equivalent coalescing before applying updates on a busy UI thread.
- Pairing sessions that still need attention remain visible in the current snapshot and can be shown when a view opens or reconnects. The shell handles its system hotkey directly. The paste command returns success or failure to the initiating view, which closes on success and can show an error on failure. These actions do not depend on a shared broadcast queue.

## Linux Build and Dependency Boundary

Add `apps/linux` to the root Cargo workspace and keep `crates/*` as the default members. Root core builds, tests, and cross-target lints can run without GTK system packages. The Linux UI job installs the required system packages and builds, lints, and tests the shell explicitly. Commands that select the entire workspace also select the GTK shell.

Check the Linux shell's declared dependencies with Cargo metadata in CI. Its only direct CrossPaste crate dependency is `crosspaste-ui-core`, whose public API exposes presentation types. GTK uses the same query, command, and subscription contract as the other shells.

## Localization

Use one Fluent catalog tree under `crates/crosspaste-ui-core/i18n/<locale>/`, split into `common.ftl` (shared concepts such as pairing, sync status, errors, and generic actions, kept reusable for mobile) and `desktop.ftl` (desktop-only shortcuts, tray, and window controls). Migrate the ten Kotlin desktop catalogs, mapping `zh_hant` to `zh-Hant` and converting positional format arguments to named arguments. Check keys, argument usage, and English fallback. Locale and layout direction are observable so visible strings and native menus refresh together and Persian uses right-to-left layout.

Rust owns the relative-time thresholds and formatting, using Kotlin's `DateUtils` as the behavior reference. The shell requests relative labels for visible rows as needed. A label refresh does not republish history data.

## Platform Integration

| Capability | Owner |
|---|---|
| Key store, clipboard capture and write, and OS login integration | Rust services with platform adapters |
| Instance lock, PID file, and service lifecycle | `crosspaste-app` |
| Persisted settings, including shortcut preferences | Rust services through `crosspaste-ui-core` |
| Shortcut registration for the panel, tray, windows, focus, input, drag and drop, and permission UI | Native shell |
| HTML conversion (`RichTextDocument`) and guarded content save | `crosspaste-ui-core` |
| Native rich-text editor (`NSTextView`, `RichEditBox`, `GtkTextView`) | Native shell, mapped to `RichTextDocument` |

- **macOS.** Create the panel in AppKit with the public non-activating style at initialization. Verify keyboard focus, IME composition, and focus restoration before automatic paste. With Accessibility permission unavailable, offer copy to clipboard and let the user paste manually. The app bundle declares `NSLocalNetworkUsageDescription` and its Bonjour services.
- **Windows.** Prototype a Release WinUI 3 build with a pinned Windows App SDK and matching Rust/C# binding tools. Verify loading the Rust DLL, async commands, callback delivery and cancellation, and panel focus on a clean target machine. Publish and test a NativeAOT build before committing to that deployment mode. If AOT blocks the chosen bindings, regular .NET can ship the same WinUI shell. Use a thin C ABI if the C# generator cannot support the required interop contract.
- **Linux.** Start by validating X11, GNOME on Wayland, and KDE Plasma on Wayland separately. Probe shortcut support, background clipboard capture, tray availability, window placement, and paste back to the previous application. Layer shell is available only on supporting compositors and is unavailable on GNOME Wayland and X11. Where the session lacks an integration, use a normal GTK window, an app launcher entry when needed, and copy with manual paste where automatic paste is unavailable. Surface any unavailable capture capability.
- **Rich-text HTML editing.** No WebView is required. `crosspaste-ui-core` parses clipboard HTML into a lightweight `RichTextDocument` modeled as ordered paragraphs/runs (`text` plus inline style flags and foreground/background colors) rather than byte or UTF-16 offset ranges—avoiding UTF-8/UTF-16/char-offset mismatches across Rust, AppKit (`NSRange`), WinUI, and GTK. Each shell appends and reads ordered runs against its native rich-text control (`NSTextView` via `NSMutableAttributedString` without calling WebKit-backed `NSAttributedString(html:)`, WinUI `RichEditBox`, or `GtkTextView` with `GtkTextBuffer`/`GtkTextTag`). The shared converter defines paragraph/line-break preservation, keeps text inside unsupported inline/block tags while dropping non-text/resource elements, and escapes literal text when emitting HTML. Saving goes through a shared command keyed by `(paste_id, original_content_hash)` backed by `SqlPasteDao::update_paste_content`, rebuilding the derived plain-text flavor and search text together, preserving optimistic-concurrency conflict checks, and leaving the stored row untouched when the editor closes without edits. Cover the converter and first native adapter with focused fixtures for line breaks, literal markup-like text, omitted resources, Unicode/emoji/CJK styled runs, and representative Kotlin round trips, recording deliberate behavior differences.

## Phase 7 Rollout and Acceptance

1. **Start with a macOS vertical slice.** Reuse the Rust lifecycle and expose only the queries and commands needed to open a history panel, search, select, and paste. On a real Mac, verify IME, focus restoration, permission fallback, and quit/relaunch. Exercise a late query result and a burst of captures while the window is open.
2. **Run the Windows and Linux prototypes during the first slice.** Use the Windows binding and packaging check and the Linux session checks above to settle build choices and supported behaviors before expanding the shared API.
3. **Complete the first-release desktop flows.** Port history/detail, pairing and sync visibility, settings and desktop localization, tray and login behavior, and the native rich-text editor following the per-window 1:1 specifications and Kotlin source maps in [ui-spec/README.md](ui-spec/README.md). Add the Kotlin mapping as each area is ported. On each supported platform verify the built app against a copy of Kotlin data, including search, paste, pairing, and native keyboard operation. Verify macOS locally per repository policy.
4. **Record comparable measurements.** Use Release builds and the same workload for the baseline and the native shell. Record installed size, cold startup, idle and panel-open memory, editor open/close memory, and list/search latency on a representative history database. Use the results to set per-platform targets and to decide whether list updates require further optimization.
