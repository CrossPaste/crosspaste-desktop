# Licensing and third-party provenance

CrossPaste Native Desktop is AGPL-3.0. That licence is incompatible with code derived from
GPLv2-only sources, so new code must not translate such sources into Rust.

## Rules for matching another implementation

- Do not translate GPL-incompatible source. The JDK and Swing are GPLv2-only with the Classpath
  Exception, and the exception covers linking, not translation. AGPL-3.0 cannot absorb the result.
- Implement from the specifications (RFCs, format specifications) or from permissively licensed
  data, and pin the behaviour with the golden fixtures.
- Where the specification leaves room, derive the behaviour by asking the reference implementation
  as a black box, and record it in the fixture or in a test that says where the value came from.
- Unmatched behaviour goes in the [divergences](rewrite/divergences/README.md) file for its area,
  with the concrete input.
- Record the provenance of ported or generated data (the source and its licence) next to the file.

## Current state

- URL validity (`crosspaste-core::net::url_validity`) comes from the MIT/Apache-2.0 `url` crate
  plus character rules written from RFC 2396, with the JDK used only as a black box for the
  fixture; no JDK code is involved.
- `crosspaste-core::rtf` (`crates/crosspaste-core/src/rtf/mod.rs` and `charsets.rs`) is a
  clean-room implementation from the Microsoft RTF 1.9.1 specification using `encoding_rs`
  (MIT/Apache-2.0) for `\ansi`, `\mac`, `\ansicpgN`, and `\fcharsetN` code pages and single-byte
  tables (`CP437`, `CP850`) generated from the official Unicode Consortium mapping files
  (`CP437.TXT`, `CP850.TXT`) with the full Unicode License V3 copyright and permission notice
  preserved in `charsets.rs`; no JDK/Swing code or data is used.
- Shared Material Symbols Rounded SVGs in `assets/icons/material/` — along with the normalized
  `0 0 24 24` path data and platform catalogs generated from them into
  `apps/macos/Sources/CrossPasteCore/Theme/Icons/CrossPasteIcons.swift`,
  `apps/windows/src/CrossPaste.Windows/Icons/CrossPasteIcons.g.cs`, `apps/linux/src/icons.rs`, and
  `apps/linux/data/icons/hicolor/scalable/actions/cp-*.svg` — are derived from
  [google/material-design-icons](https://github.com/google/material-design-icons) under the
  **Apache License 2.0** (compatible with AGPL-3.0). A full copy of the upstream license is kept at
  `assets/icons/material/LICENSE` and must be shipped with application distributions that bundle
  these icons.
- Vendored `gtk4-layer-shell` v1.3.0 sources in `apps/linux/vendor/gtk4-layer-shell/` are from
  [wmww/gtk4-layer-shell](https://github.com/wmww/gtk4-layer-shell) under the **MIT License**
  (compatible with AGPL-3.0). Its pre-generated Wayland client protocol stubs under
  `apps/linux/vendor/gtk4-layer-shell/generated/` (`wlr-layer-shell-unstable-v1`, `xdg-shell`, and
  `ext-session-lock-v1`) are permissively licensed under **MIT/X11**, **MIT**, and **ISC**
  respectively (all compatible with AGPL-3.0). The verbatim upstream `gtk4-layer-shell` license is
  kept at `apps/linux/vendor/gtk4-layer-shell/LICENSE`, and the complete combined notices for
  `gtk4-layer-shell` and all three bundled Wayland protocols are kept at
  `apps/linux/vendor/gtk4-layer-shell/THIRD_PARTY_NOTICES.txt` and shipped alongside Linux packages
  (`.tar.gz`, `.deb`, `.rpm`, and AppImage) as `LICENSE-gtk4-layer-shell.txt`.
- Bundled Inno Setup language files (`ChineseSimplified.isl`, `ChineseTraditional.isl`, and `Farsi.isl`)
  under `apps/windows/packaging/Languages/` come from
  [jrsoftware/issrc](https://github.com/jrsoftware/issrc) (`is-6_7_1`, `Files/Languages/Unofficial/`)
  under the permissive **Inno Setup License** (compatible with AGPL-3.0). A verbatim copy of the
  upstream license is kept at `apps/windows/packaging/Languages/LICENSE.txt`.

## App-bundled separate plugins (AGPL-3.0 Section 5 Mere Aggregation)

- The public `crosspaste-desktop` source repository is strictly **AGPL-3.0-only** and never commits
  closed-source or proprietary plugin binaries. Building from source always produces a 100% pure
  AGPL-3.0 standalone desktop application; when no app-bundled plugin directory is present, the
  Extensions UI gracefully falls back to the public official catalog / website instructions.
- Official prebuilt distributions (macOS DMG/Sparkle, Windows Inno Setup / Portable ZIP / Microsoft
  Store MSIX, and Linux `.deb`/`.rpm`/`.tar.gz`/AppImage) may optionally place separate,
  independently licensed plugins (such as CrossMouse) inside the read-only app-bundled plugins
  directory alongside CrossPaste as **Mere Aggregation** under **GNU AGPL-3.0 Section 5**:
  - Bundled plugins execute strictly as separate OS processes communicating only through the public,
    general-purpose `/plugin/v1` and stdin/stdout NDJSON plugin protocol (`doc/plugins/README.md`);
    they are never linked into the AGPL-3.0 host binary and do not share internal data structures.
  - The AGPL-3.0 host contains zero trial countdowns, zero Ed25519 license verification, zero
    checkout flows, and zero commercial feature gating.
  - App-bundled plugins ship disabled by default (zero process execution, permission prompts, or
    network access prior to explicit user enablement), disclose their independent commercial license
    in the enable confirmation dialog, and include their own standalone license text (such as
    `LICENSE-CrossMouse.txt`) in aggregated distribution packages.
