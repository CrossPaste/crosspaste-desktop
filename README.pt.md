<div align="center">
   <img src="doc/en/marketing.webp" width="986px" height="518px" alt="banner" />
   <h1>CrossPaste: Área de transferência universal entre dispositivos</h1>
   <p>
      <b>Copie qualquer coisa e cole em qualquer dispositivo, sem interrupções</b>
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
      <a href="README.es.md">Español</a>
       ·
      <a href="README.fr.md">Français</a>
       ·
      <b>Português</b>
       ·
      <a href="README.tr.md">Türkçe</a>
       ·
      <a href="README.fa.md">فارسی</a>
      <br />
      <a href="https://crosspaste.com/en/" target="_blank">Site oficial</a>
       ·
      <a href="https://deepwiki.com/CrossPaste/crosspaste-desktop" target="_blank">Wiki</a>
       ·
      <a href="https://crosspaste.com/en/download" target="_blank">Download</a>
       ·
      <a href="https://crosspaste.com/en/video?from=github" target="_blank">Vídeo</a>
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
> **O CrossPaste Desktop [v3.0.0](https://github.com/CrossPaste/crosspaste-desktop/releases/tag/3.0.0.3190) chegou!** Reescrito do zero com um núcleo compartilhado em **Rust** e interfaces nativas reais — **SwiftUI + AppKit** (macOS), **WinUI 3** (Windows x64 e ARM64) e **GTK4** (Linux Wayland e X11) — entregando até **95% menos uso de memória**, **inicialização em menos de um segundo**, pacotes até **84% menores** e **atualizações diretas transparentes** nos canais compatíveis do Kotlin 2.x (instalações legadas `.appinstaller` autoassinadas no Windows exigem migração manual preservando todos os dados).
>
> A base de código anterior em Kotlin Compose Desktop (**v2.x**, última versão `2.3.2`) está arquivada na branch [`archive/kotlin-v2`](https://github.com/CrossPaste/crosspaste-desktop/tree/archive/kotlin-v2).

## 🚀 Novidades do v3.0 — Reescrito nativo do zero

| | v2.x (Kotlin / JVM) | v3.0 (Rust nativo) | Melhoria |
| --- | --- | --- | --- |
| **Núcleo e UI** | JVM + Compose Desktop | Núcleo Rust + **SwiftUI / WinUI 3 / GTK4** | IME, foco, HiDPI e Wayland nativos |
| **Memória (macOS)** | ~473 MB ocioso / ~973 MB intenso | **~22–26 MB** ocioso / **135 → 88 MB** intenso | **Até ~95% menos** (`footprint`) |
| **Memória (Windows 11)** | ~500 MB em segundo plano | **~87 MB** ocioso (Private WS; menor após ocultar) | **~83% menos** (Gerenciador de Tarefas) |
| **Memória (Linux)** | Runtime JVM | **~64 MiB** ocioso (`VmRSS`, GNOME Wayland) | Zero sobrecarga de JVM |
| **Inicialização a frio** | ~2.8 s | **~0.12–0.5 s** (Linux / Windows) | **Abertura em menos de 1 s** |
| **Pacote macOS** | ~152–154 MiB / arq. | **59.8 MiB** `.dmg` universal | **~61% menor** (ARM64 + Intel em um) |
| **Instalador Windows** | 158.6 MiB MSIX autoassinado | **70–74 MiB** `.exe` assinado com Certum | **~54% menor** + **ARM64** nativo |
| **Pacotes Linux** | 137–159 MiB (`.deb` / `.rpm`) | **22–29 MiB** (`.deb` / `.rpm`) · 52–54 MiB AppImage | **Até ~84% menores** |

- **⚡ Experiência nativa focada em memória**: Listas horizontais virtualizadas, caches LRU de mídia com limite em bytes, limite de decodificação de 2048 px com recorte superior de capturas longas e recuperação automática de memória ao ocultar janelas — junto com IME, teclado, arrastar e soltar e Wayland/HiDPI nativos.
- **🔒 Protocol v4 (TLS 1.3 / mTLS) e conectividade mais forte**: TLS 1.3 mútuo em porta única (`https://` / `wss://`) com certificados P-256 por dispositivo, pinning SPKI SHA-256, migração automática de certificados e proteção contra downgrade (compatível com v3), além de reuso reverso de WebSocket atrás de NAT/firewalls assimétricos e pareamento manual por IP ou hostname.
- **📦 Distribuição nativa e multiarquitetura**: `.dmg` universal de macOS notarizado (Sparkle 2), Inno Setup de Windows assinado com Certum (`x64` e `ARM64`), `.msixbundle` multiarquitetura na Microsoft Store (10 idiomas), repositórios Linux APT / DNF assinados junto com downloads avulsos `.AppImage` / `.tar.gz`, e CLI `crosspaste` + daemon `--headless` nativos em Rust com autocompletar de shell.
- **🔄 Atualização transparente do v2.x (canais compatíveis)**: Atualização direta no macOS (Conveyor → Sparkle 2), Windows Portable ZIP, Microsoft Store e Linux APT/DNF — preservando histórico SQLite, `appConfig.json` e dispositivos pareados sem precisar parear novamente. Instalações legadas `.appinstaller` autoassinadas do Windows Conveyor não têm transição automática; migre para Microsoft Store, Inno Setup ou Windows Portable ZIP (seus dados e dispositivos pareados são preservados automaticamente).

## ✨ Recursos

- **🔄 Compartilhamento em tempo real**: Compartilhe o conteúdo da área de transferência entre dispositivos instantaneamente e sem atritos.
- **🖥️ Multiplataforma unificada**: Interface consistente no macOS, Windows e Linux. Não é preciso mudar seus hábitos.
- **📋 Suporte a tipos ricos**: Lida com diversos tipos de dados da área de transferência: Texto, Cor, URL, HTML, RTF, Imagem e Arquivo.
- **🔒 Criptografia de ponta a ponta**: Usa transporte TLS 1.3 / mTLS (Protocol v4) com pinning SPKI, criptografia assimétrica e pareamento PAKE (v3) para proteger totalmente os seus dados.
- **🌐 Somente em LAN e sem servidor**: Armazenamento local e arquitetura sem servidor. Proteção de privacidade sob seu controle.
- **🧹 Gerenciamento inteligente de espaço**: Estatísticas de uso, limpeza automática, migração segura de armazenamento e importação/exportação.
- **🔍 OCR integrado**: Extraia texto de imagens localmente — sem chamadas de rede; suas capturas de tela nunca saem do dispositivo.
- **🤖 Servidor MCP**: Exponha o histórico da sua área de transferência para assistentes de IA (Claude, etc.) via Model Context Protocol (Streamable HTTP e SSE legado).
- **🧩 Sistema de plugins**: Estenda o menu de contexto da área de transferência com scripts personalizados e plugins de processo. Veja o [guia de plugins](doc/plugins/README.md).
- **⌨️ Linha de comando**: Copie, cole, pesquise, acompanhe em tempo real, pareie dispositivos e execute um daemon headless pelo terminal. Veja o [guia da CLI](doc/en/CLI.md).

## 🏗 Primeiros passos no desenvolvimento

Requer Rust `1.89+` (via [rustup](https://rustup.rs/)).

1. Clone o repositório

   ```bash
   git clone https://github.com/CrossPaste/crosspaste-desktop.git
   cd crosspaste-desktop
   ```

2. Compile, teste e valide o núcleo compartilhado em Rust e a CLI

   ```bash
   cargo build
   cargo test
   cargo clippy --all-targets
   ```

3. Compile e execute a interface nativa da sua plataforma (ou o daemon headless)

   - **macOS** (SwiftUI + AppKit): `./apps/macos/scripts/build.sh debug` — veja [apps/macos/README.md](apps/macos/README.md)
   - **Windows** (C# + WinUI 3): `pwsh apps/windows/scripts/build.ps1` — veja [apps/windows/README.md](apps/windows/README.md)
   - **Linux** (GTK4): `./apps/linux/scripts/build.sh debug` — veja [apps/linux/README.md](apps/linux/README.md)
   - **Daemon headless & CLI** (builds debug usam `.dev-data/` isolado):
     ```bash
     cargo run -p crosspaste-cli -- --headless
     cargo run -p crosspaste-cli -- status
     ```

Para detalhes de arquitetura, fluxo de lançamento e histórico de versões, consulte [docs/REWRITE.md](docs/REWRITE.md), [docs/release.md](docs/release.md), [docs/LICENSING.md](docs/LICENSING.md) e [CHANGELOG.md](CHANGELOG.md). Também publicamos [artigos técnicos](https://crosspaste.com/en/blog/introduction) em nosso blog.

## 🗺️ Roteiro (Roadmap)

O CrossPaste **v3.0** traz a reescrita nativa de desktop em Rust junto com OCR, servidor MCP, CLI e sistema de plugins. Veja no que estamos trabalhando a seguir:

- [ ] **Área de transferência na nuvem e sincronização da extensão de navegador** — sincronização criptografada entre redes e nova cooperação desktop/extensão
- [ ] **Melhorias pós-migração de armazenamento e configuração** — formato atômico de configuração e retenção ampliada de imagens web (HEIC/SVG)

Confira nosso [roteiro completo](doc/en/Roadmap.md) para mais detalhes.

## 🙋 Perguntas frequentes (FAQ)

Aqui estão algumas [perguntas frequentes](doc/en/FQA.md) reunidas. Se você tiver outras dúvidas, crie uma [issue](https://github.com/CrossPaste/crosspaste-desktop/issues/new/choose) para nos avisar.

## 🤝 Apoie o projeto

- **🌟 Dê uma estrela a este repositório**: É a forma mais fácil de apoiar o CrossPaste e não custa nada.
- **🪲 Reporte bugs**: Relate qualquer erro encontrado no [rastreador de issues](https://github.com/CrossPaste/crosspaste-desktop/issues/new/choose).
- **📖 Traduza**: Ajude a traduzir e aprimorar o CrossPaste para o seu [idioma](crates/crosspaste-ui-core/i18n) (veja o [guia de estilo i18n](doc/en/I18nStyleGuide.md)).
- **📝 Contribua**: [Código](doc/en/Contributing.md), comentários em issues e quaisquer contribuições que ajudem o projeto são muito bem-vindos.
- **💖 Patrocine**: Apoie financeiramente pelo [GitHub Sponsors](https://github.com/sponsors/CrossPaste) para ajudar no desenvolvimento e manutenção contínuos.

## 📝 Contribuidores
<!-- contributors --><a href="https://github.com/guiyanakuang"><img src="https://wsrv.nl/?url=github.com/guiyanakuang.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="guiyanakuang" /></a>&nbsp;<a href="https://github.com/BiFangKNT"><img src="https://wsrv.nl/?url=github.com/BiFangKNT.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="BiFangKNT" /></a>&nbsp;<a href="https://github.com/haifengwang1987"><img src="https://wsrv.nl/?url=github.com/haifengwang1987.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="haifengwang1987" /></a>&nbsp;<a href="https://github.com/amir1376"><img src="https://wsrv.nl/?url=github.com/amir1376.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="amir1376" /></a>&nbsp;<a href="https://github.com/Blushyes"><img src="https://wsrv.nl/?url=github.com/Blushyes.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Blushyes" /></a>&nbsp;<a href="https://github.com/Burakceliks"><img src="https://wsrv.nl/?url=github.com/Burakceliks.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Burakceliks" /></a>&nbsp;<a href="https://github.com/emmanuel-ferdman"><img src="https://wsrv.nl/?url=github.com/emmanuel-ferdman.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="emmanuel-ferdman" /></a>&nbsp;<a href="https://github.com/Fldicoahkiin"><img src="https://wsrv.nl/?url=github.com/Fldicoahkiin.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Fldicoahkiin" /></a>&nbsp;<a href="https://github.com/mvanhorn"><img src="https://wsrv.nl/?url=github.com/mvanhorn.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="mvanhorn" /></a>&nbsp;<a href="https://github.com/swording-k"><img src="https://wsrv.nl/?url=github.com/swording-k.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="swording-k" /></a>&nbsp;<a href="https://github.com/YuShenLiu06"><img src="https://wsrv.nl/?url=github.com/YuShenLiu06.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="YuShenLiu06" /></a>&nbsp;<a href="https://github.com/sunxiang0918"><img src="https://wsrv.nl/?url=github.com/sunxiang0918.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="sunxiang0918" /></a>&nbsp;<a href="https://github.com/Pandas886"><img src="https://wsrv.nl/?url=github.com/Pandas886.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Pandas886" /></a>&nbsp;<!-- contributors -->

## 💖 Patrocinadores
<!-- sponsors --><a href="https://github.com/liaokaime"><img src="https://wsrv.nl/?url=github.com/liaokaime.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="liaokai" /></a>&nbsp;<a href="https://github.com/jaepil-choi"><img src="https://wsrv.nl/?url=github.com/jaepil-choi.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Jaepil.Choi" /></a>&nbsp;<!-- sponsors -->
