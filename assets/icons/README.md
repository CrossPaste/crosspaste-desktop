# Shared CrossPaste Icon System

`assets/icons/` is the single source of truth for all desktop icons across **macOS (SwiftUI/AppKit)**, **Windows (WinUI 3)**, and **Linux (GTK4)** — and can be directly reused by iOS and Android clients.

## Structure

- `manifest.toml` — Declarative catalog of all icons (`material` Rounded / RoundedFilled + `custom` SVGs) and their rendering mode (`monochrome` vs `multicolor`).
- `material/` — Upstream Google Material Symbols Rounded SVGs (`weight=400, optical_size=24`, outlined and filled), matching `com.composables:icons-material-symbols-rounded(-filled)-cmp` from the Kotlin desktop app. Committed to git so normal builds stay offline. Licensed under the Apache License 2.0 — see [`material/LICENSE`](material/LICENSE).
- `custom/` — CrossPaste custom device, UI, and brand SVGs migrated from Kotlin `composeResources/drawable/`.

## Licensing & Attribution

- Source SVGs in `assets/icons/material/` originate from [google/material-design-icons](https://github.com/google/material-design-icons) and are licensed under the **Apache License 2.0** (full copy in [`assets/icons/material/LICENSE`](material/LICENSE)).
- The generated platform artifacts (`apps/macos/Sources/CrossPasteCore/Theme/Icons/CrossPasteIcons.swift`, `apps/windows/src/CrossPaste.Windows/Icons/CrossPasteIcons.g.cs`, `apps/linux/src/icons.rs`, and the corresponding `cp-*-symbolic.svg` files under `apps/linux/data/icons/hicolor/scalable/actions/`) contain modified/normalized path data derived from those Material Symbols SVGs (coordinate normalization from `0 -960 960 960` to `0 0 24 24` and explicit fill-rule annotations). Those Material Symbols entries remain subject to Apache License 2.0; binary distributions bundling the icons must include a copy of `assets/icons/material/LICENSE`.

## Generated Platform Outputs

Running `python3 tools/icon-gen/generate.py` normalizes all monochrome SVGs into a clean `0 0 24 24` coordinate space and generates native, theme-aware artifacts for each shell:

| Platform | Generated Output | Rendering Mechanism |
| :--- | :--- | :--- |
| **macOS** | `apps/macos/Sources/CrossPasteCore/Theme/Icons/CrossPasteIcons.swift` | `CrossPasteIconView` (`SwiftUI.Shape` / `CGPath` for monochrome tinting; `NSImage` for multicolor & AppKit) |
| **Windows** | `apps/windows/src/CrossPaste.Windows/Icons/CrossPasteIcons.g.cs` | `CrossPasteIconView` (`Viewbox` + `Path` bound to `Foreground` for monochrome, AOT-safe; `SvgImageSource` linked to `assets/icons/custom/` for multicolor) |
| **Linux** | `apps/linux/src/icons.rs` + `apps/linux/data/icons/hicolor/scalable/actions/cp-*.svg` | Freedesktop `cp-*-symbolic.svg` for automatic GTK4 CSS `color` tinting + bundled `include_bytes!` registration |

## Adding or Updating Icons

1. Edit `assets/icons/manifest.toml` (add a Material Symbols entry or place a new SVG in `assets/icons/custom/`).
2. If you added a Material Symbols icon, download it:
   ```bash
   python3 tools/icon-gen/sync_material.py
   ```
3. Regenerate all platform files:
   ```bash
   python3 tools/icon-gen/generate.py
   ```
4. Verify everything is in sync (also enforced by CI):
   ```bash
   python3 tools/icon-gen/sync_material.py --verify
   python3 tools/icon-gen/generate.py --check
   python3 -m unittest discover -s tools/icon-gen
   ```
