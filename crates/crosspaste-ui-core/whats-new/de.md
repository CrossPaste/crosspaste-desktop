# [3.0.1] - 2026-12-29

## 📋 Bearbeitbare Office-/WPS-/iWork-Formate & UI-Feinschliff
Bewahrt native Formate aus Microsoft Office, WPS Office und Apple iWork in Verlauf und Sync, sodass Formen, Folien und Tabellen bearbeitbar bleiben. Neu: Aufnahmeschalter pro Inhaltstyp mit Tooltips, eine Löschen-Schaltfläche im Tastenkürzel-Dialog, Gerätenamen auf Kopplungskarten, lautloser Kaltstart ohne Suchfenster sowie macOS-27/27.3-Hinweise für Auto-Einfügen.

## 🔒 Sicherheit, Protokoll-v4-Wiederherstellung & Sync
Stellt Protokoll-v4-Geräte bei TLS-Zertifikatswechsel mit erhaltenen Schlüsseln automatisch wieder her (Neuinstallationen ohne Schlüssel bleiben bis zur Neukopplung unverifiziert, ohne Downgrade) und prüft Kopplungsdaten sowie Verschlüsselung bei geschützten LAN-Datentransfers. Begrenzt Zwischenablage-Lesegrößen, schützt ImageIO/WIC vor Pixelbomben, härtet Backups gegen Symlinks/ZIP-Bomben, erlaubt manuellen Sync trotz Filtern und ergänzt `crosspaste://pair` sowie CLI-`host[:port]`.

## ⚡ Atomare Konfiguration, Plattform-Fixes & mehr MCP-Tools
Migriert Einstellungen auf absturzsicheres `config.json` v2 und `state.json` v1 und trennt SQLite in Schreiber und parallelen Lesepool. Nutzt natives MSIX-`StartupTask` im Microsoft Store, behebt Windows-Delayed-Render-Bilder und Linux-Wayland-Echo-Races, erweitert MCP auf 11 Tools, liefert Windows NativeAOT mit signiertem Deinstaller und unterstützt 10 Store-Sprachen.

# [3.0.0] - 2026-12-22

## ⚡ Native Desktop-Architektur & Leistung
CrossPaste Desktop wurde auf einem Rust-Kern mit nativen UIs für macOS (SwiftUI + AppKit), Windows (WinUI 3, x64 & ARM64) und Linux (GTK4, Wayland & X11) neu gebaut. Virtualisierte Listen, begrenzte Caches und Speicherfreigabe im Leerlauf sorgen für schnelleren Start, weniger RAM sowie native Tastatur-, IME- und Drag-and-Drop-Bedienung – voll kompatibel mit 2.x-Daten und Geräten.

## 🔒 Sync-Protokoll v4 (TLS 1.3 / mTLS) & Sicherheit
Gegenseitige TLS-1.3-Auth über einen Port mit SPKI-Pinning und Auto-Migration gekoppelter Geräte, kompatibel mit v3 (inkl. HTTP-Fallback und sanftem Rückfall bei TLS-Fehlern). Nutzt bestehende WebSockets für Rückwärts-Sync, ergänzt Hostname-Kopplung, behebt den 6-stelligen Windows-PIN und härtet HTML/RTF/UTF-8-Parsing, URL-/Pfadprüfungen sowie das Beenden ab.

## 🔔 Benachrichtigungscenter, UI & Erweiterungen
Überarbeitete Karten- und Detail-Titelleisten (mit zugeschnittenen macOS-Icons), einheitliche URL-/Datei-Regeln, Suchanimations-Schalter und dauerhaftes Benachrichtigungscenter. Mit Speicherstatistik, Auto-Bereinigung, sicherer Migration, 2.x-Import/Export, HTTP/SOCKS-Proxy, OCR-Sprachpriorität, Streamable-HTTP-MCP, ThinLTO-Builds und nativer `crosspaste`-CLI.
