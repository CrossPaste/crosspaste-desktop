# [3.0.0] - 2026-12-22

## ⚡ Native Desktop-Architektur & Leistung
CrossPaste Desktop wurde auf einem Rust-Kern mit nativen UIs für macOS (SwiftUI + AppKit), Windows (WinUI 3, x64 & ARM64) und Linux (GTK4, Wayland & X11) neu gebaut. Virtualisierte Listen, begrenzte Caches und Speicherfreigabe im Leerlauf sorgen für schnelleren Start, weniger RAM sowie native Tastatur-, IME- und Drag-and-Drop-Bedienung – voll kompatibel mit 2.x-Daten und Geräten.

## 🔒 Sync-Protokoll v4 (TLS 1.3 / mTLS) & Sicherheit
Gegenseitige TLS-1.3-Auth über einen Port mit SPKI-Pinning und Auto-Migration gekoppelter Geräte, kompatibel mit v3 (inkl. HTTP-Fallback und sanftem Rückfall bei TLS-Fehlern). Nutzt bestehende WebSockets für Rückwärts-Sync, ergänzt Hostname-Kopplung, behebt den 6-stelligen Windows-PIN und härtet HTML/RTF/UTF-8-Parsing, URL-/Pfadprüfungen sowie das Beenden ab.

## 🔔 Benachrichtigungscenter, UI & Erweiterungen
Überarbeitete Karten- und Detail-Titelleisten (mit zugeschnittenen macOS-Icons), einheitliche URL-/Datei-Regeln, Suchanimations-Schalter und dauerhaftes Benachrichtigungscenter. Mit Speicherstatistik, Auto-Bereinigung, sicherer Migration, 2.x-Import/Export, HTTP/SOCKS-Proxy, OCR-Sprachpriorität, Streamable-HTTP-MCP, ThinLTO-Builds und nativer `crosspaste`-CLI.
