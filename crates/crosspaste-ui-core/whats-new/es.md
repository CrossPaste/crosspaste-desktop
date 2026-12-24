# [3.0.0] - 2026-12-22

## ⚡ Arquitectura nativa y rendimiento
Reconstruimos CrossPaste Desktop sobre un núcleo compartido en Rust con interfaces nativas en SwiftUI + AppKit (macOS), WinUI 3 (Windows x64 y ARM64) y GTK4 (Linux Wayland y X11). Listas virtualizadas, cachés acotadas y liberación de memoria en inactividad ofrecen un arranque más rápido, menor consumo y manejo nativo de teclado, IME y arrastrar y soltar, 100 % compatible con el historial, ajustes y dispositivos de 2.x.

## 🔒 Protocolo de sincronización v4 (TLS 1.3 / mTLS) y seguridad
Se agregó autenticación mutua TLS 1.3 en un solo puerto con fijación SPKI y migración automática para dispositivos emparejados, compatible con nodos v3 (con respaldo HTTP y degradación segura si falla TLS). Reutiliza WebSockets para sincronización inversa, añade emparejamiento por nombre de host, corrige el PIN de 6 dígitos en Windows y refuerza el análisis HTML/RTF/UTF-8, las rutas/URL y el cierre.

## 🔔 Centro de notificaciones, interfaz y extensiones
Encabezados y barras de título renovados en las tres plataformas (iconos macOS recortados sin borde), reglas unificadas para abrir URL/archivos, interruptor de animación de búsqueda y Centro de notificaciones persistente. Incluye estadísticas de almacenamiento, limpieza automática, migración segura, importación/exportación 2.x, proxy HTTP/SOCKS, prioridad OCR, MCP Streamable HTTP, compilaciones ThinLTO y la CLI nativa `crosspaste`.
