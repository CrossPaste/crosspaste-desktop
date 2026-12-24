<div align="center">
   <img src="doc/en/marketing.webp" width="986px" height="518px" alt="Banner" />
   <h1>CrossPaste: Universelle Zwischenablage für alle Geräte</h1>
   <p>
      <b>Alles kopieren und nahtlos auf jedem Gerät einfügen</b>
      <br />
      <br />
      <a href="README.md">English</a>
       ·
      <a href="README.zh-CN.md">简体中文</a>
       ·
      <a href="README.zh-Hant.md">繁體中文</a>
       ·
      <a href="README.ja.md">日本語</a>
       ·
      <a href="README.ko.md">한국어</a>
       ·
      <b>Deutsch</b>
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
      <a href="https://crosspaste.com/en/" target="_blank">Offizielle Website</a>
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
> **CrossPaste Desktop [v3.0.0](https://github.com/CrossPaste/crosspaste-desktop/releases/tag/3.0.0.3190) ist jetzt verfügbar!** Von Grund auf mit einem gemeinsamen **Rust**-Kern und echten nativen UI-Shells neu entwickelt — **SwiftUI + AppKit** (macOS), **WinUI 3** (Windows x64 & ARM64) und **GTK4** (Linux Wayland & X11) — für bis zu **95% weniger Speicherverbrauch**, **Start unter einer Sekunde**, bis zu **84% kleinere Pakete** und **nahtlose In-Place-Upgrades** auf unterstützten Kotlin-2.x-Kanälen (ältere selbstsignierte Windows-`.appinstaller`-Installationen werden manuell unter Beibehaltung aller Daten migriert).
>
> Die bisherige Kotlin-Compose-Desktop-Codebasis (**v2.x**, letztes Release `2.3.2`) ist im Branch [`archive/kotlin-v2`](https://github.com/CrossPaste/crosspaste-desktop/tree/archive/kotlin-v2) archiviert.

## 🚀 Neu in v3.0 — Von Grund auf nativ neu aufgebaut

| | v2.x (Kotlin / JVM) | v3.0 (Natives Rust) | Verbesserung |
| --- | --- | --- | --- |
| **Kern & UI** | JVM + Compose Desktop | Rust-Kern + **SwiftUI / WinUI 3 / GTK4** | Natives IME, Fokus, HiDPI & Wayland |
| **Speicher (macOS)** | ~473 MB Leerlauf / ~973 MB Last | **~22–26 MB** Leerlauf / **135 → 88 MB** Last | **Bis zu ~95% weniger** (`footprint`) |
| **Speicher (Windows 11)** | ~500 MB Hintergrund | **~87 MB** Leerlauf (Private WS; nach Ausblenden niedriger) | **~83% weniger** (Task-Manager) |
| **Speicher (Linux)** | JVM-Laufzeit | **~64 MiB** Leerlauf (`VmRSS`, GNOME Wayland) | Kein JVM-Overhead |
| **Kaltstart** | ~2.8 s | **~0.12–0.5 s** (Linux / Windows) | **Start unter einer Sekunde** |
| **macOS-Paket** | ~152–154 MiB / Arch | **59.8 MiB** Universal-`.dmg` | **~61% kleiner** (ARM64 + Intel in einem) |
| **Windows-Installer** | 158.6 MiB selbstsignierte MSIX | **70–74 MiB** Certum-signierte `.exe` | **~54% kleiner** + natives **ARM64** |
| **Linux-Pakete** | 137–159 MiB (`.deb` / `.rpm`) | **22–29 MiB** (`.deb` / `.rpm`) · 52–54 MiB AppImage | **Bis zu ~84% kleiner** |

- **⚡ Speichereffiziente native Oberfläche**: Virtualisierte horizontale Kartenleisten, byte-begrenzte LRU-Mediencaches, 2048 px Decodierungslimit samt Top-Slicing langer Screenshots und automatische Speicherfreigabe beim Ausblenden von Fenstern — kombiniert mit nativem IME, Tastaturnavigation, Drag-and-Drop sowie Wayland/HiDPI.
- **🔒 Protocol v4 (TLS 1.3 / mTLS) & stabilere Verbindungen**: Mutual TLS 1.3 über einen einzigen Port (`https://` / `wss://`) mit gerätespezifischen P-256-Zertifikaten, SPKI-SHA-256-Pinning, automatischer Zertifikatsmigration und Anti-Downgrade-Ratchet (abwärtskompatibel zu v3), plus umgekehrte WebSocket-Kanalwiederverwendung bei asymmetrischen NATs/Firewalls und manuelle Kopplung per IP oder Hostname.
- **📦 Native Verteilung & Multi-Architektur**: Beglaubigtes macOS Universal-`.dmg` (Sparkle 2), Certum-signiertes Windows Inno Setup (`x64` & `ARM64`), Multi-Arch Microsoft Store `.msixbundle` (10 Sprachen), signierte Linux-Repositorys für APT / DNF sowie eigenständige `.AppImage`- / `.tar.gz`-Downloads und native Rust-CLI `crosspaste` samt `--headless`-Daemon mit Shell-Vervollständigungen.
- **🔄 Nahtloses Upgrade von v2.x (unterstützte Kanäle)**: Direktes In-Place-Upgrade unter macOS (Conveyor → Sparkle 2), Windows Portable ZIP, Microsoft Store und Linux APT/DNF — SQLite-Verlauf, `appConfig.json` und gekoppelte Geräte bleiben ohne erneutes Koppeln erhalten. Ältere selbstsignierte Windows-Conveyor-`.appinstaller`-Installationen werden nicht automatisch überbrückt; bitte wechsle zum Microsoft Store, Inno Setup oder Windows Portable ZIP (alle Daten und gekoppelten Geräte bleiben automatisch erhalten).

## ✨ Funktionen

- **🔄 Echtzeit-Freigabe**: Teile Inhalte der Zwischenablage sofort und nahtlos zwischen deinen Geräten.
- **🖥️ Einheitlich plattformübergreifend**: Konsistente Oberfläche auf macOS, Windows und Linux – ohne deine Gewohnheiten umzustellen.
- **📋 Vielfältige Datentypen**: Unterstützt zahlreiche Formate der Zwischenablage: Text, Farbe, URL, HTML, RTF, Bild und Datei.
- **🔒 Ende-zu-Ende-Verschlüsselung**: Verwendet TLS 1.3 / mTLS-Transport (Protocol v4) mit SPKI-Pinning, asymmetrischer Verschlüsselung und PAKE-Kopplung (v3) für umfassenden Schutz deiner Daten.
- **🌐 Nur im LAN & serverlos**: Lokale Speicherung, serverlose Architektur. Volle Kontrolle über deine Privatsphäre.
- **🧹 Intelligente Speicherverwaltung**: Nutzungsstatistiken, automatische Bereinigung, sichere Speichermigration sowie Import/Export.
- **🔍 Integrierte OCR**: Extrahiere Text lokal aus Bildern – ohne Netzwerkaufrufe, deine Screenshots verlassen niemals das Gerät.
- **🤖 MCP-Server**: Stelle deinen Zwischenablage-Verlauf über das Model Context Protocol (Streamable HTTP & Legacy-SSE) KI-Assistenten (wie Claude usw.) zur Verfügung.
- **🧩 Plugin-System**: Erweitere das Kontextmenü der Zwischenablage mit eigenen Skripten und Prozess-Plugins. Siehe den [Plugin-Leitfaden](doc/plugins/README.md).
- **⌨️ Kommandozeile**: Kopiere, füge ein, durchsuche, überwache, kopple Geräte und starte einen Headless-Daemon im Terminal. Siehe die [CLI-Anleitung](doc/en/CLI.md).

## 🏗 Einstieg in die Entwicklung

Erfordert Rust `1.89+` (über [rustup](https://rustup.rs/)).

1. Repository klonen

   ```bash
   git clone https://github.com/CrossPaste/crosspaste-desktop.git
   cd crosspaste-desktop
   ```

2. Gemeinsamen Rust-Kern und CLI bauen, testen und prüfen

   ```bash
   cargo build
   cargo test
   cargo clippy --all-targets
   ```

3. Native Desktop-Oberfläche deiner Plattform (oder den Headless-Daemon) starten

   - **macOS** (SwiftUI + AppKit): `./apps/macos/scripts/build.sh debug` — siehe [apps/macos/README.md](apps/macos/README.md)
   - **Windows** (C# + WinUI 3): `pwsh apps/windows/scripts/build.ps1` — siehe [apps/windows/README.md](apps/windows/README.md)
   - **Linux** (GTK4): `./apps/linux/scripts/build.sh debug` — siehe [apps/linux/README.md](apps/linux/README.md)
   - **Headless-Daemon & CLI** (Debug-Builds nutzen ein isoliertes `.dev-data/`-Verzeichnis):
     ```bash
     cargo run -p crosspaste-cli -- --headless
     cargo run -p crosspaste-cli -- status
     ```

Details zu Architektur, Release-Prozess und Änderungsverlauf findest du in [docs/REWRITE.md](docs/REWRITE.md), [docs/release.md](docs/release.md), [docs/LICENSING.md](docs/LICENSING.md) und [CHANGELOG.md](CHANGELOG.md). Weitere technische Artikel erscheinen in unserem [Blog](https://crosspaste.com/en/blog/introduction).

## 🗺️ Roadmap

CrossPaste **v3.0** liefert die native Rust-Desktop-Neuentwicklung zusammen mit OCR, MCP-Server, CLI und Plugin-System. Daran arbeiten wir als Nächstes:

- [ ] **Cloud Clipboard & Synchronisierung der Browser-Erweiterung** — verschlüsselte netzwerkübergreifende Synchronisierung und neue Zusammenarbeit zwischen Desktop und Erweiterung
- [ ] **Speicher- und Konfigurationsverbesserungen nach der Migration** — atomares Konfigurationsformat und erweiterte Unterstützung für Web-Bildformate (HEIC/SVG)

Schau dir unsere [vollständige Roadmap](doc/en/Roadmap.md) an.

## 🙋 FAQ

Hier findest du gesammelte [FAQs](doc/en/FQA.md). Bei weiteren Fragen erstelle bitte ein [Issue](https://github.com/CrossPaste/crosspaste-desktop/issues/new/choose), um es uns wissen zu lassen.

## 🤝 Projekt unterstützen

- **🌟 Gib diesem Repository einen Stern**: Der einfachste und kostenlose Weg, CrossPaste zu unterstützen.
- **🪲 Fehler melden**: Melde gefundene Fehler im [Issue-Tracker](https://github.com/CrossPaste/crosspaste-desktop/issues/new/choose).
- **📖 Übersetzen**: Hilf mit, CrossPaste in deine [Sprache](crates/crosspaste-ui-core/i18n) zu übersetzen und zu verbessern (siehe [i18n Style Guide](doc/en/I18nStyleGuide.md)).
- **📝 Mitwirken**: [Code](doc/en/Contributing.md), Kommentare zu Issues und jeder andere Beitrag, der dem Projekt hilft, sind herzlich willkommen.
- **💖 Sponsor werden**: Unterstütze die fortlaufende Entwicklung und Pflege finanziell über [GitHub Sponsors](https://github.com/sponsors/CrossPaste).

## 📝 Mitwirkende
<!-- contributors --><a href="https://github.com/guiyanakuang"><img src="https://wsrv.nl/?url=github.com/guiyanakuang.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="guiyanakuang" /></a>&nbsp;<a href="https://github.com/BiFangKNT"><img src="https://wsrv.nl/?url=github.com/BiFangKNT.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="BiFangKNT" /></a>&nbsp;<a href="https://github.com/haifengwang1987"><img src="https://wsrv.nl/?url=github.com/haifengwang1987.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="haifengwang1987" /></a>&nbsp;<a href="https://github.com/amir1376"><img src="https://wsrv.nl/?url=github.com/amir1376.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="amir1376" /></a>&nbsp;<a href="https://github.com/Blushyes"><img src="https://wsrv.nl/?url=github.com/Blushyes.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Blushyes" /></a>&nbsp;<a href="https://github.com/Burakceliks"><img src="https://wsrv.nl/?url=github.com/Burakceliks.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Burakceliks" /></a>&nbsp;<a href="https://github.com/emmanuel-ferdman"><img src="https://wsrv.nl/?url=github.com/emmanuel-ferdman.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="emmanuel-ferdman" /></a>&nbsp;<a href="https://github.com/Fldicoahkiin"><img src="https://wsrv.nl/?url=github.com/Fldicoahkiin.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Fldicoahkiin" /></a>&nbsp;<a href="https://github.com/mvanhorn"><img src="https://wsrv.nl/?url=github.com/mvanhorn.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="mvanhorn" /></a>&nbsp;<a href="https://github.com/swording-k"><img src="https://wsrv.nl/?url=github.com/swording-k.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="swording-k" /></a>&nbsp;<a href="https://github.com/YuShenLiu06"><img src="https://wsrv.nl/?url=github.com/YuShenLiu06.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="YuShenLiu06" /></a>&nbsp;<a href="https://github.com/sunxiang0918"><img src="https://wsrv.nl/?url=github.com/sunxiang0918.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="sunxiang0918" /></a>&nbsp;<a href="https://github.com/Pandas886"><img src="https://wsrv.nl/?url=github.com/Pandas886.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Pandas886" /></a>&nbsp;<!-- contributors -->

## 💖 Sponsoren
<!-- sponsors --><a href="https://github.com/liaokaime"><img src="https://wsrv.nl/?url=github.com/liaokaime.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="liaokai" /></a>&nbsp;<a href="https://github.com/jaepil-choi"><img src="https://wsrv.nl/?url=github.com/jaepil-choi.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Jaepil.Choi" /></a>&nbsp;<!-- sponsors -->
