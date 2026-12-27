# CLAUDE.md

Guidance for AI agents working in this repository.

## What this is

CrossPaste Desktop — a native Rust core with SwiftUI + AppKit (macOS), WinUI 3 (Windows), and GTK4 (Linux) shells. The legacy Kotlin / Compose Desktop 2.x codebase (archived on the `archive/kotlin-v2` branch) remains the source of truth for legacy wire compatibility and 2.x data migration. Read `docs/REWRITE.md` for architecture, compatibility ground rules, and development database setup, `docs/release.md` for the release workflow, and `docs/rewrite/` for golden fixtures, intentional divergences, UI architecture, UI patterns, and 1:1 UI specs.

## Rules

- **Wire compatibility is mandatory.** Every serialized type must match the Kotlin output byte for byte, verified by golden fixtures (`crates/crosspaste-core/tests/fixtures/kotlin_golden.json`). Do not hand-write expected JSON; generate it from Kotlin (see `docs/rewrite/golden-fixtures.md`).
- **UI window placement, sizing, and content must match Kotlin 1:1.** Before implementing or updating any native UI window, panel, card, dialog, or settings view, read the Kotlin Compose UI source on the `archive/kotlin-v2` branch (using the per-window specs in `docs/rewrite/ui-spec/` as the index to locate the corresponding Kotlin files) and reproduce its window position, dimensions, layout structure, and displayed content 1:1. Only small leaf controls (buttons, inputs, switches, menus, scrollbars, system materials) may retain each OS's native style (see `docs/rewrite/ui-architecture.md#ui-parity-with-kotlin-desktop`).
- **Keep UI architecture isomorphic across macOS, Windows, and Linux.** Follow `docs/rewrite/ui-patterns.md`: sink pure stateless UI logic (layout math, display formatting, color/icon analysis, navigation reducers) into `crosspaste-ui-core` (+ `crosspaste-ffi`) instead of duplicating it across shells; keep domain state and coalesced subscriptions in GUI-free L2 Stores rather than Views; and keep Store/Controller/View naming aligned across all three shells while preserving each toolkit's idiomatic rendering.
- Record any deliberate behavior difference from the Kotlin desktop in the matching file under `docs/rewrite/divergences/`.
- **Keep version-controlled documentation durable and timeless.** Committed docs (`docs/`, `doc/`, `README*.md`, `CLAUDE.md`) exist to help contributors understand the architecture, wire/UI contracts, release process, and usage. Never commit ephemeral AI working notes, task/parity checklists, implementation plans, progress trackers, release-drill playbooks, or dated verification logs to Git; keep them under `/ai/` (gitignored) or outside the repository.
- Struct field order is wire order. Do not reorder fields of serialized types.
- Port the Kotlin tests that cover logic (not just serialization) as Rust unit tests.
- **Reuse existing Rust utility modules before writing new helpers.** Legacy Kotlin `com.crosspaste.utils` is archived on `archive/kotlin-v2`; check `crates/crosspaste-core/src/` (`time`, `text`, `file_utils`, `file_name_normalizer`, `codec`, `html`, `rtf`, `net`) and `crates/crosspaste-app/src/` (`striped_mutex`, `concurrency`, `persist`) first.
- **Enforce pairing credentials and `enableEncryptSync` across protected LAN data-plane routes.** All protected LAN pull, paste, push, icon, and WebSocket routes must verify both a live `SyncHandler` and real pairing credentials (authenticated mTLS peer identity or persisted ECDH public key in `SecureStore`) and enforce `enableEncryptSync` on non-mTLS v3 peers (never trusting a spoofed `secure: 1` header over unauthenticated TLS); legacy v3 control routes under `ProtectedPaired` (heartbeat, endpoint proof, control challenge) retain their documented plaintext compatibility exceptions in the route security matrix. Update the exhaustive route security matrix tests in `crates/crosspaste-app/src/net/tls/tests.rs` whenever adding or modifying a protected route.
- **Keep clipboard reads and image decoding strictly bounded.** Enforce byte caps before copying native clipboard payloads (`PasteboardReadOptions` and bounded platform readers across macOS, Windows, and Linux), and validate image header pixel counts (`MAX_PIXELS`) before decoding pixels to guard against OOM and decompression bombs.
- **Serialize non-blocking account FFI commands on the UI thread.** Invoke non-blocking account state/cancellation FFI calls (`account_cancel_pending_sign_in`, `account_reset_page_state`, `account_refresh_page`, `account_begin_sign_in_attempt`, etc.) synchronously on the UI thread across macOS, Windows, and Linux shells so background worker threads cannot reorder UI intent.
- **Keep Cloud API contracts aligned.** Treat `crosspaste-cloud/docs/openapi.yaml` and `crates/crosspaste-app/src/account/{client,types}.rs` (`https://api.crosspastecloud.com`) as authoritative whenever evolving account or sync endpoints.
- **macOS and Windows UI/runtime builds are verified locally, not automatically in CI.** GitHub's macOS and Windows runners are too expensive for automatic per-commit/per-PR runs; the maintainer runs macOS builds on a real Mac and Windows builds/tests on the LAN Windows machine (`win-test`). Never add automatic `push`/`pull_request` macOS or Windows runner jobs to CI (keep any Windows workflow `workflow_dispatch`-only), and never treat their absence as a review blocker. By the same token, verify platform-specific code locally (on this Mac, via `win-test`, or with `cargo check`/`cargo clippy --target <triple> --all-targets`), not by adding an automatic CI job.

## Commands

- Build: `cargo build`
- Test: `cargo test`
- Lint: `cargo clippy --all-targets` (keep it warning-free)
- Format: `cargo fmt`

## Conventions

- Talk to the developer in Chinese. Code, comments, commit messages, and GitHub issue/PR content are in English.
- Commit messages use emoji prefixes: `:sparkles:` feature, `:bug:` fix, `:hammer:` refactor, `:memo:` docs, `:white_check_mark:` test, `:construction_worker:` build/CI, `:heavy_plus_sign:` add dependency, `:arrow_up:` upgrade.
- Changes go through a branch and a PR, never directly to `main`.
- Never put AI or session attribution in commits, PRs, or issues.
- License is AGPL-3.0.
- Never translate GPL-incompatible third-party source into this repository (the JDK and Swing are
  GPLv2-only with the Classpath Exception, which covers linking rather than translation). Implement
  from public specifications or permissively licensed data, pin the behaviour with golden fixtures,
  and see `docs/LICENSING.md`.
