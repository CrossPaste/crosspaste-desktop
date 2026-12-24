<div align="center">
   <img src="doc/en/marketing.webp" width="986px" height="518px" alt="póster" />
   <h1>CrossPaste: Portapapeles universal entre dispositivos</h1>
   <p>
      <b>Copia cualquier cosa y pégala en cualquier dispositivo sin interrupciones</b>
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
      <a href="README.de.md">Deutsch</a>
       ·
      <b>Español</b>
       ·
      <a href="README.fr.md">Français</a>
       ·
      <a href="README.pt.md">Português</a>
       ·
      <a href="README.tr.md">Türkçe</a>
       ·
      <a href="README.fa.md">فارسی</a>
      <br />
      <a href="https://crosspaste.com/es/" target="_blank">Sitio web oficial</a>
       ·
      <a href="https://deepwiki.com/CrossPaste/crosspaste-desktop" target="_blank">Wiki</a>
       ·
      <a href="https://crosspaste.com/es/download" target="_blank">Descargar</a>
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
   [![Download](https://img.shields.io/badge/Download-CrossPaste-2cbe4e?logo=download&link=https://crosspaste.com/es/download)](https://crosspaste.com/es/download)
   [![AGPL-3.0](https://img.shields.io/badge/License-AGPL%20v3-2cbe4e.svg)](LICENSE)
   [![Listed on mcpservers.org](https://mcpservers.org/badge.svg)](https://mcpservers.org/servers/crosspaste/crosspaste-desktop)
   [![Ask DeepWiki](https://img.shields.io/badge/Ask-DeepWiki-2cbe4e)](https://deepwiki.com/CrossPaste/crosspaste-desktop)

   <a href="https://github.com/sponsors/CrossPaste"><img src="https://img.shields.io/badge/sponsor-30363D?style=social&logo=GitHub-Sponsors&logoColor=#white" height="30px"></a>
   <img src="https://img.shields.io/github/stars/CrossPaste/crosspaste-desktop?style=social" height="30px">
</div>

> [!IMPORTANT]
> **⚡ Arquitectura nativa (v3.0 — publicada)**: CrossPaste Desktop **v3.0.0** ya está disponible oficialmente con la arquitectura nativa en Rust: un núcleo compartido en Rust con interfaces nativas para macOS (SwiftUI + AppKit), Windows (WinUI 3) y Linux (GTK4 / Wayland y X11) para un arranque rápido, menor uso de memoria y compatibilidad total con datos y dispositivos emparejados de Kotlin 2.x.
>
> El código anterior de Kotlin Compose Desktop (**v2.x**, última versión `2.3.2`) se encuentra archivado en la rama [`archive/kotlin-v2`](https://github.com/CrossPaste/crosspaste-desktop/tree/archive/kotlin-v2).

## ✨ Características

- **🔄 Compartición en tiempo real**: Comparte el contenido del portapapeles entre dispositivos al instante y sin fricciones.
- **🖥️ Multiplataforma unificada**: Interfaz coherente en macOS, Windows y Linux. Sin necesidad de cambiar tus hábitos.
- **📋 Amplia compatibilidad de tipos**: Admite múltiples formatos de portapapeles: texto, color, URL, HTML, RTF, imagen y archivo.
- **🔒 Cifrado de extremo a extremo**: Utiliza cifrado asimétrico y emparejamiento PAKE (v3) para proteger completamente la seguridad de tus datos.
- **🌐 Solo en LAN y sin servidor**: Almacenamiento local y arquitectura sin servidor. Tu privacidad está bajo tu control.
- **🧹 Gestión inteligente de espacio**: Estadísticas de uso, limpieza automática, migración segura de almacenamiento e importación/exportación.
- **🔍 OCR integrado**: Extrae texto de imágenes localmente — sin llamadas de red; tus capturas de pantalla nunca salen del dispositivo.
- **🤖 Servidor MCP**: Expone el historial de tu portapapeles a asistentes de IA (Claude, etc.) mediante el Model Context Protocol (Streamable HTTP y SSE heredado).
- **🧩 Sistema de complementos**: Amplía el menú contextual del portapapeles con scripts personalizados y complementos de proceso. Consulta la [guía de complementos](doc/plugins/README.md).
- **⌨️ Línea de comandos**: Copia, pega, busca, supervisa en vivo, empareja dispositivos y ejecuta un demonio headless desde la terminal. Consulta la [guía de CLI](doc/en/CLI.md).

## 🏗 Primeros pasos para el desarrollo

Requiere Rust `1.89+` (a través de [rustup](https://rustup.rs/)).

1. Clona el repositorio

   ```bash
   git clone https://github.com/CrossPaste/crosspaste-desktop.git
   cd crosspaste-desktop
   ```

2. Compila, prueba y analiza el núcleo compartido en Rust y la CLI

   ```bash
   cargo build
   cargo test
   cargo clippy --all-targets
   ```

3. Compila y ejecuta la interfaz nativa de tu plataforma (o el demonio headless)

   - **macOS** (SwiftUI + AppKit): `./apps/macos/scripts/build.sh debug` — consulta [apps/macos/README.md](apps/macos/README.md)
   - **Windows** (C# + WinUI 3): `pwsh apps/windows/scripts/build.ps1` — consulta [apps/windows/README.md](apps/windows/README.md)
   - **Linux** (GTK4): `./apps/linux/scripts/build.sh debug` — consulta [apps/linux/README.md](apps/linux/README.md)
   - **Demonio headless y CLI** (las compilaciones de depuración usan `.dev-data/` aislado):
     ```bash
     cargo run -p crosspaste-cli -- --headless
     cargo run -p crosspaste-cli -- status
     ```

Para detalles de arquitectura, flujo de publicación e historial de cambios, consulta [docs/REWRITE.md](docs/REWRITE.md), [docs/release.md](docs/release.md), [docs/LICENSING.md](docs/LICENSING.md) y [CHANGELOG.md](CHANGELOG.md). También publicamos [artículos técnicos](https://crosspaste.com/en/blog/introduction) en nuestro blog.

## 🗺️ Hoja de ruta

CrossPaste **v3.0** incorpora la reescritura nativa de escritorio en Rust junto con OCR, servidor MCP, CLI y sistema de complementos. Esto es en lo que estamos trabajando a continuación:

- [ ] **Portapapeles en la nube y sincronización de extensión de navegador** — sincronización cifrada entre redes y nueva cooperación escritorio/extensión
- [ ] **Mejoras de almacenamiento y configuración posmigración** — formato de configuración atómico y conservación ampliada de formatos de imagen web (HEIC/SVG)

Consulta nuestra [hoja de ruta completa](doc/en/Roadmap.md) para más detalles.

## 🙋 Preguntas frecuentes (FAQ)

Aquí tienes algunas [preguntas frecuentes](doc/en/FQA.md) recopiladas. Si tienes otras dudas, por favor crea un [issue](https://github.com/CrossPaste/crosspaste-desktop/issues/new/choose) para hacérnoslo saber.

## 🤝 Apoya el proyecto

- **🌟 Dale una estrella a este repositorio**: Es la forma más sencilla de apoyar a CrossPaste y no cuesta nada.
- **🪲 Reporta errores**: Informa de cualquier error que encuentres en el [rastreador de issues](https://github.com/CrossPaste/crosspaste-desktop/issues/new/choose).
- **📖 Traduce**: Ayuda a traducir y perfeccionar CrossPaste a tu [idioma](crates/crosspaste-ui-core/i18n) (consulta la [guía de estilo i18n](doc/en/I18nStyleGuide.md)).
- **📝 Contribuye**: [Código](doc/en/Contributing.md), comentarios en issues y cualquier contribución que ayude al proyecto son bienvenidos.
- **💖 Patrocina**: Apoya económicamente mediante [GitHub Sponsors](https://github.com/sponsors/CrossPaste) para ayudar con el desarrollo y mantenimiento continuo.

## 📝 Colaboradores
<!-- contributors --><a href="https://github.com/guiyanakuang"><img src="https://wsrv.nl/?url=github.com/guiyanakuang.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="guiyanakuang" /></a>&nbsp;<a href="https://github.com/BiFangKNT"><img src="https://wsrv.nl/?url=github.com/BiFangKNT.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="BiFangKNT" /></a>&nbsp;<a href="https://github.com/haifengwang1987"><img src="https://wsrv.nl/?url=github.com/haifengwang1987.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="haifengwang1987" /></a>&nbsp;<a href="https://github.com/amir1376"><img src="https://wsrv.nl/?url=github.com/amir1376.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="amir1376" /></a>&nbsp;<a href="https://github.com/Blushyes"><img src="https://wsrv.nl/?url=github.com/Blushyes.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Blushyes" /></a>&nbsp;<a href="https://github.com/Burakceliks"><img src="https://wsrv.nl/?url=github.com/Burakceliks.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Burakceliks" /></a>&nbsp;<a href="https://github.com/emmanuel-ferdman"><img src="https://wsrv.nl/?url=github.com/emmanuel-ferdman.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="emmanuel-ferdman" /></a>&nbsp;<a href="https://github.com/Fldicoahkiin"><img src="https://wsrv.nl/?url=github.com/Fldicoahkiin.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Fldicoahkiin" /></a>&nbsp;<a href="https://github.com/mvanhorn"><img src="https://wsrv.nl/?url=github.com/mvanhorn.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="mvanhorn" /></a>&nbsp;<a href="https://github.com/swording-k"><img src="https://wsrv.nl/?url=github.com/swording-k.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="swording-k" /></a>&nbsp;<a href="https://github.com/YuShenLiu06"><img src="https://wsrv.nl/?url=github.com/YuShenLiu06.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="YuShenLiu06" /></a>&nbsp;<a href="https://github.com/sunxiang0918"><img src="https://wsrv.nl/?url=github.com/sunxiang0918.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="sunxiang0918" /></a>&nbsp;<a href="https://github.com/Pandas886"><img src="https://wsrv.nl/?url=github.com/Pandas886.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Pandas886" /></a>&nbsp;<!-- contributors -->

## 💖 Patrocinadores
<!-- sponsors --><a href="https://github.com/liaokaime"><img src="https://wsrv.nl/?url=github.com/liaokaime.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="liaokai" /></a>&nbsp;<a href="https://github.com/jaepil-choi"><img src="https://wsrv.nl/?url=github.com/jaepil-choi.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Jaepil.Choi" /></a>&nbsp;<!-- sponsors -->
