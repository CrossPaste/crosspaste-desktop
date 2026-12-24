<div align="center">
   <img src="doc/en/marketing.webp" width="986px" height="518px" alt="poster" />
   <h1>CrossPaste: Universal Pasteboard Across Devices</h1>
   <p>
      <b>Copy anything and paste it on any device, seamlessly</b>
      <br />
      <br />
      <b>English</b>
       ·
      <a href="README.zh-CN.md">简体中文</a>
       ·
      <a href="README.zh-Hant.md">繁體中文</a>
       ·
      <a href="README.ja.md">日本語</a>
       ·
      <a href="README.ko.md">한국어</a>
       ·
      <a href="README.de.md">Deutsch</a>
       ·
      <a href="README.es.md">Español</a>
       ·
      <a href="README.fr.md">Français</a>
       ·
      <a href="README.pt.md">Português</a>
       ·
      <a href="README.tr.md">Türkçe</a>
       ·
      <a href="README.fa.md">فارسی</a>
      <br />
      <a href="https://crosspaste.com/en/" target="_blank">Official Website</a>
       ·
      <a href="https://deepwiki.com/CrossPaste/crosspaste-desktop" target="_blank">Wiki</a>
       ·
      <a href="https://crosspaste.com/en/download" target="_blank">Download</a>
       ·
      <a href="https://crosspaste.com/en/video?from=github" target="_blank">Video</a>
      <br />
   </p>

   <a href="https://trendshift.io/repositories/15491?utm_source=repository-badge&amp;utm_medium=badge&amp;utm_campaign=badge-repository-15491" target="_blank" rel="noopener noreferrer"><img src="https://trendshift.io/api/badge/repositories/15491" alt="CrossPaste%2Fcrosspaste-desktop | Trendshift" width="250" height="55"/></a>

   [![CI](https://github.com/CrossPaste/crosspaste-desktop/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/CrossPaste/crosspaste-desktop/actions/workflows/ci.yml)
   ![Dependabot](https://img.shields.io/badge/Dependabot-enabled-2cbe4e.svg?logo=dependabot&logoColor=white)
   ![Rust](https://img.shields.io/badge/Core-Rust-dea584.svg?logo=rust&logoColor=white)
   ![Native UI](https://img.shields.io/badge/UI-SwiftUI%20%7C%20WinUI%203%20%7C%20GTK4-3a7af2)
   [![SQLite](https://img.shields.io/badge/Database-SQLite-39477F?logo=sqlite&logoColor=white)](https://www.sqlite.org/)
   ![OS](https://img.shields.io/badge/OS-Windows%20%7C%20macOS%20%7C%20Linux-2cbe4e)
   [![Download](https://img.shields.io/badge/Download-CrossPaste-2cbe4e?logo=download&link=https://crosspaste.com/en/download)](https://crosspaste.com/en/download)
   [![AGPL-3.0](https://img.shields.io/badge/License-AGPL%20v3-2cbe4e.svg)](LICENSE)
   [![Listed on mcpservers.org](https://mcpservers.org/badge.svg)](https://mcpservers.org/servers/crosspaste/crosspaste-desktop)
   [![Ask DeepWiki](https://img.shields.io/badge/Ask-DeepWiki-2cbe4e)](https://deepwiki.com/CrossPaste/crosspaste-desktop)

   <a href="https://github.com/sponsors/CrossPaste"><img src="https://img.shields.io/badge/sponsor-30363D?style=social&logo=GitHub-Sponsors&logoColor=#white" height="30px"></a>
   <img src="https://img.shields.io/github/stars/CrossPaste/crosspaste-desktop?style=social" height="30px">
</div>

> [!IMPORTANT]
> **CrossPaste Desktop [v3.0.0](https://github.com/CrossPaste/crosspaste-desktop/releases/tag/3.0.0.3190) is out now!** Rebuilt from the ground up with a shared **Rust** core and true native UI shells — **SwiftUI + AppKit** (macOS), **WinUI 3** (Windows x64 & ARM64), and **GTK4** (Linux Wayland & X11) — delivering up to **95% lower memory usage**, **sub-second startup**, and up to **84% smaller packages**, with **seamless in-place upgrades** on supported Kotlin 2.x channels (legacy Windows self-signed `.appinstaller` installs migrate manually while keeping all data).
>
> The previous Kotlin Compose Desktop codebase (**v2.x**, final release `2.3.2`) is archived on the [`archive/kotlin-v2`](https://github.com/CrossPaste/crosspaste-desktop/tree/archive/kotlin-v2) branch.

## 🚀 What's New in v3.0 — Rebuilt Native from the Ground Up

| | v2.x (Kotlin / JVM) | v3.0 (Native Rust) | Improvement |
| --- | --- | --- | --- |
| **Core & UI** | JVM + Compose Desktop | Rust core + **SwiftUI / WinUI 3 / GTK4** | Native IME, focus, HiDPI & Wayland |
| **Memory (macOS)** | ~473 MB idle / ~973 MB heavy | **~22–26 MB** idle / **135 → 88 MB** heavy | **Up to ~95% lower** (`footprint`) |
| **Memory (Windows 11)** | ~500 MB background | **~87 MB** idle (Private WS; lower after hide) | **~83% lower** (Task Manager) |
| **Memory (Linux)** | JVM runtime | **~64 MiB** idle (`VmRSS`, GNOME Wayland) | Zero JVM overhead |
| **Cold Startup** | ~2.8 s | **~0.12–0.5 s** (Linux / Windows) | **Sub-second launch** |
| **macOS Package** | ~152–154 MiB / arch | **59.8 MiB** Universal `.dmg` | **~61% smaller** (ARM64 + Intel in one) |
| **Windows Installer** | 158.6 MiB self-signed MSIX | **70–74 MiB** Certum-signed `.exe` | **~54% smaller** + native **ARM64** |
| **Linux Packages** | 137–159 MiB (`.deb` / `.rpm`) | **22–29 MiB** (`.deb` / `.rpm`) · 52–54 MiB AppImage | **Up to ~84% smaller** |

- **⚡ Memory-First Native Experience**: Virtualized horizontal card strips, byte-budgeted LRU media caches, 2048 px decode cap + long-screenshot top-slicing, and automatic idle memory reclamation on window hide — paired with crisp native IME, keyboard navigation, drag-and-drop, and Wayland/HiDPI support.
- **🔒 Protocol v4 (TLS 1.3 / mTLS) & Stronger Connectivity**: Single-port mutual TLS 1.3 (`https://` / `wss://`) with per-device P-256 certificates, SPKI SHA-256 pinning, automatic cert migration, and per-peer anti-downgrade ratchet (backward-compatible with v3 peers), plus reverse WebSocket channel reuse across asymmetric NATs/firewalls and manual pairing by IP or hostname.
- **📦 Native Distribution & Cross-Architecture Builds**: Notarized macOS Universal `.dmg` (Sparkle 2), Certum-signed Windows Inno Setup (`x64` & `ARM64`), multi-arch Microsoft Store `.msixbundle` (10 languages), signed Linux APT / DNF repositories alongside standalone `.AppImage` / `.tar.gz` downloads, and native Rust `crosspaste` CLI & `--headless` daemon with shell completions.
- **🔄 Seamless Upgrade from v2.x (Supported Channels)**: Direct in-place upgrade on macOS (Conveyor → Sparkle 2), Windows Portable ZIP, Microsoft Store, and Linux APT/DNF — preserving your existing SQLite history, `appConfig.json`, and paired devices with zero re-pairing. Legacy Windows Conveyor self-signed `.appinstaller` installs are not automatically bridged; migrate to Microsoft Store, Inno Setup, or Windows Portable ZIP (your data and paired devices are preserved automatically).

## ✨ Features

- **🔄 Real-time Sharing**: Instantly share clipboard content across devices, seamlessly.
- **🖥️ Unified Cross-platform**: Consistent interface on macOS, Windows, and Linux. No need to change habits.
- **📋 Rich Type Support**: Handle various clipboard types: Text, Color, URL, HTML, RTF, Image, and File.
- **🔒 End-to-End Encryption**: Uses TLS 1.3 / mTLS transport (Protocol v4) with SPKI pinning, asymmetric encryption, and PAKE pairing (v3) to protect your data security.
- **🌐 LAN-only Serverless**: Local storage, serverless architecture. Privacy protection, in your control.
- **🧹 Smart Space Management**: Usage statistics, auto-cleanup, safe storage migration, and import/export.
- **🔍 Built-in OCR**: Extract text from images locally — no network calls, your screenshots never leave the device.
- **🤖 MCP Server**: Expose your clipboard history to AI assistants (Claude, etc.) via the Model Context Protocol (Streamable HTTP & legacy SSE).
- **🧩 Plugin System**: Extend the clipboard right-click menu with custom scripts and process plugins. See the [Plugins guide](doc/plugins/README.md).
- **⌨️ Command-Line**: Copy, paste, search, watch, pair, and run a headless sync daemon from the terminal and scripts. See the [CLI guide](doc/en/CLI.md).

## 🏗 Getting Started with Development

Requires Rust `1.89+` (via [rustup](https://rustup.rs/)).

1. Clone the repository

   ```bash
   git clone https://github.com/CrossPaste/crosspaste-desktop.git
   cd crosspaste-desktop
   ```

2. Build, test, and lint the shared Rust core & CLI

   ```bash
   cargo build
   cargo test
   cargo clippy --all-targets
   ```

3. Build and run your platform's native desktop shell (or the headless daemon)

   - **macOS** (SwiftUI + AppKit): `./apps/macos/scripts/build.sh debug` — see [apps/macos/README.md](apps/macos/README.md)
   - **Windows** (C# + WinUI 3): `pwsh apps/windows/scripts/build.ps1` — see [apps/windows/README.md](apps/windows/README.md)
   - **Linux** (GTK4): `./apps/linux/scripts/build.sh debug` — see [apps/linux/README.md](apps/linux/README.md)
   - **Headless daemon & CLI** (debug builds use isolated `.dev-data/`):
     ```bash
     cargo run -p crosspaste-cli -- --headless
     cargo run -p crosspaste-cli -- status
     ```

For architecture details, release procedures, and release history, see [docs/REWRITE.md](docs/REWRITE.md), [docs/release.md](docs/release.md), [docs/LICENSING.md](docs/LICENSING.md), and [CHANGELOG.md](CHANGELOG.md). Technical articles about CrossPaste are also published on our [blog](https://crosspaste.com/en/blog/introduction).

## 🗺️ Roadmap

CrossPaste **v3.0** brings the native Rust desktop rewrite alongside OCR, MCP server, CLI, and the plugin system. Here is what we are working on next:

- [ ] **Cloud Clipboard & browser extension sync** — encrypted cross-network sync and renewed desktop/extension cooperation
- [ ] **Post-migration storage & config improvements** — atomic config storage format and broader web-image format retention

Check out our [full roadmap](doc/en/Roadmap.md) for more details.

## 🙋 FAQ

Here are some [FAQs](doc/en/FQA.md) that have been collected. If you have other questions, please create an [issue](https://github.com/CrossPaste/crosspaste-desktop/issues/new/choose) to let us know.

## 🤝 Support the project

- **🌟 Star this repository**: This is the easiest way to support CrossPaste and costs nothing.
- **🪲 Report bugs**: Report any bugs you find on the [issue tracker](https://github.com/CrossPaste/crosspaste-desktop/issues/new/choose).
- **📖 Translate**: Help translate and polish CrossPaste in your [language](crates/crosspaste-ui-core/i18n) (see the [i18n Style Guide](doc/en/I18nStyleGuide.md)).
- **📝 Contribute**: [Code](doc/en/Contributing.md), comment on issues, and any contributions that can help the project are welcome.
- **💖 Sponsor**: Support financially via [GitHub Sponsors](https://github.com/sponsors/CrossPaste) to help with ongoing development and maintenance.

## 📝 Contributors
<!-- contributors --><a href="https://github.com/guiyanakuang"><img src="https://wsrv.nl/?url=github.com/guiyanakuang.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="guiyanakuang" /></a>&nbsp;<a href="https://github.com/BiFangKNT"><img src="https://wsrv.nl/?url=github.com/BiFangKNT.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="BiFangKNT" /></a>&nbsp;<a href="https://github.com/haifengwang1987"><img src="https://wsrv.nl/?url=github.com/haifengwang1987.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="haifengwang1987" /></a>&nbsp;<a href="https://github.com/amir1376"><img src="https://wsrv.nl/?url=github.com/amir1376.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="amir1376" /></a>&nbsp;<a href="https://github.com/Blushyes"><img src="https://wsrv.nl/?url=github.com/Blushyes.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Blushyes" /></a>&nbsp;<a href="https://github.com/Burakceliks"><img src="https://wsrv.nl/?url=github.com/Burakceliks.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Burakceliks" /></a>&nbsp;<a href="https://github.com/emmanuel-ferdman"><img src="https://wsrv.nl/?url=github.com/emmanuel-ferdman.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="emmanuel-ferdman" /></a>&nbsp;<a href="https://github.com/Fldicoahkiin"><img src="https://wsrv.nl/?url=github.com/Fldicoahkiin.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Fldicoahkiin" /></a>&nbsp;<a href="https://github.com/mvanhorn"><img src="https://wsrv.nl/?url=github.com/mvanhorn.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="mvanhorn" /></a>&nbsp;<a href="https://github.com/swording-k"><img src="https://wsrv.nl/?url=github.com/swording-k.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="swording-k" /></a>&nbsp;<a href="https://github.com/YuShenLiu06"><img src="https://wsrv.nl/?url=github.com/YuShenLiu06.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="YuShenLiu06" /></a>&nbsp;<a href="https://github.com/sunxiang0918"><img src="https://wsrv.nl/?url=github.com/sunxiang0918.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="sunxiang0918" /></a>&nbsp;<a href="https://github.com/Pandas886"><img src="https://wsrv.nl/?url=github.com/Pandas886.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Pandas886" /></a>&nbsp;<!-- contributors -->

## 💖 Sponsors
<!-- sponsors --><a href="https://github.com/liaokaime"><img src="https://wsrv.nl/?url=github.com/liaokaime.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="liaokai" /></a>&nbsp;<a href="https://github.com/jaepil-choi"><img src="https://wsrv.nl/?url=github.com/jaepil-choi.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Jaepil.Choi" /></a>&nbsp;<!-- sponsors -->
