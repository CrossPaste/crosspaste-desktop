# [3.0.1] - 2026-12-29

## 📋 Formatos editables Office/WPS/iWork, filtros y mejoras UI
Conserva formatos nativos de Microsoft Office, WPS Office y Apple iWork en el historial y la sincronización para pegar formas, diapositivas y hojas editables. Añade interruptores de registro local por tipo con avisos, botón Borrar en el editor de atajos, nombre del dispositivo en tarjetas de emparejamiento, inicio en frío sin abrir Búsqueda y guía de permisos de Pegado automático para macOS 27 / 27.3.

## 🔒 Seguridad, recuperación v4 y sincronización
Recupera automáticamente dispositivos Protocolo v4 tras rotación de certificados TLS o reinstalación sin degradar la seguridad, y exige credenciales reales y cifrado en todas las rutas LAN. Limita lecturas del portapapeles, protege ImageIO/WIC contra bombas de píxeles, refuerza copias ante enlaces simbólicos y bombas ZIP, permite que la sincronización manual ignore filtros automáticos y añade QR URI `crosspaste://pair` y CLI `host[:port]`.

## ⚡ Configuración atómica, correcciones y MCP ampliado
Migra ajustes a `config.json` v2 y `state.json` v1 atómicos y divide SQLite en un escritor con grupo de lectura concurrente. Migra el inicio de Microsoft Store a MSIX `StartupTask`, corrige imágenes de renderizado diferido en Windows y carreras de eco en Wayland, amplía MCP a 11 herramientas, activa NativeAOT con desinstalador firmado en Windows y añade soporte de 10 idiomas en Microsoft Store.

# [3.0.0] - 2026-12-22

## ⚡ Arquitectura nativa y rendimiento
Reconstruimos CrossPaste Desktop sobre un núcleo compartido en Rust con interfaces nativas en SwiftUI + AppKit (macOS), WinUI 3 (Windows x64 y ARM64) y GTK4 (Linux Wayland y X11). Listas virtualizadas, cachés acotadas y liberación de memoria en inactividad ofrecen un arranque más rápido, menor consumo y manejo nativo de teclado, IME y arrastrar y soltar, 100 % compatible con el historial, ajustes y dispositivos de 2.x.

## 🔒 Protocolo de sincronización v4 (TLS 1.3 / mTLS) y seguridad
Se agregó autenticación mutua TLS 1.3 en un solo puerto con fijación SPKI y migración automática para dispositivos emparejados, compatible con nodos v3 (con respaldo HTTP y degradación segura si falla TLS). Reutiliza WebSockets para sincronización inversa, añade emparejamiento por nombre de host, corrige el PIN de 6 dígitos en Windows y refuerza el análisis HTML/RTF/UTF-8, las rutas/URL y el cierre.

## 🔔 Centro de notificaciones, interfaz y extensiones
Encabezados y barras de título renovados en las tres plataformas (iconos macOS recortados sin borde), reglas unificadas para abrir URL/archivos, interruptor de animación de búsqueda y Centro de notificaciones persistente. Incluye estadísticas de almacenamiento, limpieza automática, migración segura, importación/exportación 2.x, proxy HTTP/SOCKS, prioridad OCR, MCP Streamable HTTP, compilaciones ThinLTO y la CLI nativa `crosspaste`.
