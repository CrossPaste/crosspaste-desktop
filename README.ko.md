<div align="center">
   <img src="doc/en/marketing.webp" width="986px" height="518px" alt="포스터" />
   <h1>CrossPaste: 기기 간 범용 클립보드</h1>
   <p>
      <b>무엇이든 복사하고 어느 기기에나 매끄럽게 붙여넣기</b>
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
      <b>한국어</b>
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
      <a href="https://crosspaste.com/ko/" target="_blank">공식 웹사이트</a>
       ·
      <a href="https://deepwiki.com/CrossPaste/crosspaste-desktop" target="_blank">Wiki</a>
       ·
      <a href="https://crosspaste.com/ko/download" target="_blank">다운로드</a>
       ·
      <a href="https://crosspaste.com/en/video?from=github" target="_blank">동영상</a>
      <br />
   </p>

   <a href="https://trendshift.io/repositories/15491?utm_source=repository-badge&amp;utm_medium=badge&amp;utm_campaign=badge-repository-15491" target="_blank" rel="noopener noreferrer"><img src="https://trendshift.io/api/badge/repositories/15491" alt="CrossPaste%2Fcrosspaste-desktop | Trendshift" width="250" height="55"/></a>

   [![CI](https://github.com/CrossPaste/crosspaste-desktop/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/CrossPaste/crosspaste-desktop/actions/workflows/ci.yml)
   ![Dependabot](https://img.shields.io/badge/Dependabot-enabled-2cbe4e.svg?logo=dependabot&logoColor=white)
   ![Rust](https://img.shields.io/badge/Core-Rust-dea584.svg?logo=rust&logoColor=white)
   ![Native UI](https://img.shields.io/badge/UI-SwiftUI%20%7C%20WinUI%203%20%7C%20GTK4-3a7af2)
   [![SQLite](https://img.shields.io/badge/Database-SQLite-39477F?logo=sqlite&logoColor=white)](https://www.sqlite.org/)
   ![OS](https://img.shields.io/badge/OS-Windows%20%7C%20macOS%20%7C%20Linux-2cbe4e)
   [![Download](https://img.shields.io/badge/Download-CrossPaste-2cbe4e?logo=download&link=https://crosspaste.com/ko/download)](https://crosspaste.com/ko/download)
   [![AGPL-3.0](https://img.shields.io/badge/License-AGPL%20v3-2cbe4e.svg)](LICENSE)
   [![Listed on mcpservers.org](https://mcpservers.org/badge.svg)](https://mcpservers.org/servers/crosspaste/crosspaste-desktop)
   [![Ask DeepWiki](https://img.shields.io/badge/Ask-DeepWiki-2cbe4e)](https://deepwiki.com/CrossPaste/crosspaste-desktop)

   <a href="https://github.com/sponsors/CrossPaste"><img src="https://img.shields.io/badge/sponsor-30363D?style=social&logo=GitHub-Sponsors&logoColor=#white" height="30px"></a>
   <img src="https://img.shields.io/github/stars/CrossPaste/crosspaste-desktop?style=social" height="30px">
</div>

> [!IMPORTANT]
> **CrossPaste Desktop [v3.0.0](https://github.com/CrossPaste/crosspaste-desktop/releases/tag/3.0.0.3190) 정식 출시!** 공유 **Rust** 코어와 네이티브 UI 셸(**SwiftUI + AppKit** macOS, **WinUI 3** Windows x64/ARM64, **GTK4** Linux Wayland/X11)로 처음부터 다시 설계하여 **메모리 사용량 최대 95% 절감**, **1초 미만 콜드 스타트**, **패키지 크기 최대 84% 축소**, 그리고 지원되는 Kotlin 2.x 채널에서의 **원활한 인플레이스 업그레이드**를 제공합니다(레거시 Windows 자체 서명 `.appinstaller` 설치본은 데이터를 유지한 채 수동 전환이 필요합니다).
>
> 기존 Kotlin Compose Desktop 코드베이스(**v2.x**, 최종 릴리스 `2.3.2`)는 [`archive/kotlin-v2`](https://github.com/CrossPaste/crosspaste-desktop/tree/archive/kotlin-v2) 브랜치에 아카이브되어 있습니다.

## 🚀 v3.0의 주요 변화 — 처음부터 네이티브로 재설계

| 항목 | v2.x (Kotlin / JVM) | v3.0 (네이티브 Rust) | 개선 효과 |
| --- | --- | --- | --- |
| **코어 및 UI** | JVM + Compose Desktop | Rust 코어 + **SwiftUI / WinUI 3 / GTK4** | 네이티브 IME, 포커스, HiDPI 및 Wayland |
| **메모리 (macOS)** | 유휴 ~473 MB / 고부하 ~973 MB | **유휴 ~22–26 MB** / **고부하 135 → 88 MB** | **최대 ~95% 절감** (`footprint`) |
| **메모리 (Windows 11)** | 백그라운드 ~500 MB | **유휴 ~87 MB** (Private WS; 창 숨김 후 더 낮음) | **~83% 절감** (작업 관리자) |
| **메모리 (Linux)** | JVM 런타임 | **유휴 ~64 MiB** (`VmRSS`, GNOME Wayland) | JVM 오버헤드 완전 제거 |
| **콜드 스타트** | ~2.8 s | **~0.12–0.5 s** (Linux / Windows) | **1초 미만 실행** |
| **macOS 패키지** | 아키텍처별 ~152–154 MiB | **59.8 MiB** Universal `.dmg` | **~61% 축소** (ARM64 + Intel 통합) |
| **Windows 설치 파일** | 158.6 MiB 자체 서명 MSIX | **70–74 MiB** Certum 서명 `.exe` | **~54% 축소** + 네이티브 **ARM64** |
| **Linux 패키지** | 137–159 MiB (`.deb` / `.rpm`) | **22–29 MiB** (`.deb` / `.rpm`) · 52–54 MiB AppImage | **최대 ~84% 축소** |

- **⚡ 메모리 최우선 네이티브 경험**: 가상화 가로 카드 스트립, 바이트 예산 기반 LRU 미디어 캐시, 2048 px 디코딩 상한 및 긴 스크린샷 상단 슬라이싱, 창 숨김 시 유휴 메모리 자동 회수 기능을 탑재했으며, 매끄러운 네이티브 IME·키보드 내비게이션·드래그 앤 드롭·Wayland/HiDPI를 지원합니다.
- **🔒 Protocol v4 (TLS 1.3 / mTLS) 및 강화된 연결성**: 단일 포트 상호 TLS 1.3(`https://` / `wss://`), 기기별 P-256 인증서, SPKI SHA-256 피닝, 인증서 자동 마이그레이션, 다운그레이드 방지 래칫(v3 피어와 하위 호환)을 추가했으며, 비대칭 NAT/방화벽 환경의 역방향 WebSocket 채널 재사용 및 IP/호스트명 수동 페어링을 지원합니다.
- **📦 네이티브 배포 및 멀티 아키텍처**: 공증된 macOS Universal `.dmg`(Sparkle 2), Certum 서명 Windows Inno Setup(`x64` & `ARM64`), 10개 언어 Microsoft Store `.msixbundle`, 서명된 Linux APT / DNF 저장소 및 독립형 `.AppImage` / `.tar.gz` 다운로드, 셸 자동 완성을 포함한 네이티브 Rust `crosspaste` CLI 및 `--headless` 데몬을 제공합니다.
- **🔄 v2.x에서 원활한 업그레이드 (지원 채널)**: macOS(Conveyor → Sparkle 2), Windows 포터블 ZIP, Microsoft Store, Linux APT/DNF에서 바로 인플레이스 업그레이드되며, 기존 SQLite 기록·`appConfig.json`·페어링 기기가 재페어링 없이 유지됩니다. 레거시 Windows Conveyor 자체 서명 `.appinstaller` 설치본은 자동 업그레이드 브리지가 지원되지 않으므로 Microsoft Store, Inno Setup 또는 Windows 포터블 ZIP으로 이전해 주세요(기존 데이터와 페어링 기기는 자동으로 보존됩니다).

## ✨ 주요 기능

- **🔄 실시간 공유**: 기기 간 클립보드 내용을 즉시 매끄럽게 공유합니다.
- **🖥️ 통일된 크로스 플랫폼**: macOS, Windows, Linux에서 일관된 인터페이스를 제공합니다. 사용 습관을 바꿀 필요가 없습니다.
- **📋 다양한 형식 지원**: 텍스트, 색상, URL, HTML, RTF, 이미지, 파일 등 다양한 클립보드 형식을 처리합니다.
- **🔒 종단 간 암호화**: TLS 1.3 / mTLS 전송(Protocol v4), SPKI 피닝, 비대칭 암호화 및 PAKE(v3) 페어링을 사용하여 데이터 보안을 철저히 보호합니다.
- **🌐 LAN 전용 서버리스**: 로컬 저장, 서버리스 아키텍처로 개인정보 보호를 직접 통제할 수 있습니다.
- **🧹 스마트 공간 관리**: 저장 공간 통계, 자동 정리, 안전한 저장소 이전 및 가져오기/내보내기를 지원합니다.
- **🔍 내장 OCR**: 이미지에서 텍스트를 로컬로 추출 — 네트워크 호출 없이 스크린샷이 기기 밖으로 나가지 않습니다.
- **🤖 MCP 서버**: Model Context Protocol(Streamable HTTP 및 기존 SSE)을 통해 클립보드 기록을 AI 어시스턴트(Claude 등)에 연결합니다.
- **🧩 플러그인 시스템**: 사용자 지정 스크립트와 프로세스 플러그인으로 우클릭 메뉴를 확장할 수 있습니다. [플러그인 가이드](doc/plugins/README.md)를 참고하세요.
- **⌨️ 명령줄 도구**: 터미널과 스크립트에서 기록을 복사, 붙여넣기, 검색, 실시간 감시, 페어링 및 headless 데몬으로 실행할 수 있습니다. [CLI 가이드](doc/en/CLI.md)를 참고하세요.

## 🏗 개발 시작하기

Rust `1.89+`([rustup](https://rustup.rs/) 권장)가 필요합니다.

1. 저장소 클론

   ```bash
   git clone https://github.com/CrossPaste/crosspaste-desktop.git
   cd crosspaste-desktop
   ```

2. 공유 Rust 코어 및 CLI 빌드·테스트·린트

   ```bash
   cargo build
   cargo test
   cargo clippy --all-targets
   ```

3. 플랫폼별 네이티브 데스크톱 셸(또는 headless 데몬) 실행

   - **macOS** (SwiftUI + AppKit): `./apps/macos/scripts/build.sh debug` — [apps/macos/README.md](apps/macos/README.md)
   - **Windows** (C# + WinUI 3): `pwsh apps/windows/scripts/build.ps1` — [apps/windows/README.md](apps/windows/README.md)
   - **Linux** (GTK4): `./apps/linux/scripts/build.sh debug` — [apps/linux/README.md](apps/linux/README.md)
   - **Headless 데몬 & CLI** (디버그 빌드는 격리된 `.dev-data/` 사용):
     ```bash
     cargo run -p crosspaste-cli -- --headless
     cargo run -p crosspaste-cli -- status
     ```

아키텍처, 릴리스 절차 및 변경 이력은 [docs/REWRITE.md](docs/REWRITE.md), [docs/release.md](docs/release.md), [docs/LICENSING.md](docs/LICENSING.md), [CHANGELOG.md](CHANGELOG.md)를 참고하세요. CrossPaste 기술 [블로그 시리즈](https://crosspaste.com/en/blog/introduction)도 함께 확인할 수 있습니다.

## 🗺️ 로드맵

CrossPaste **v3.0**은 OCR, MCP 서버, CLI, 플러그인 시스템과 함께 네이티브 Rust 데스크톱 재작성을 선보입니다. 다음 목표:

- [ ] **클라우드 클립보드 및 브라우저 확장 프로그램 동기화** — 네트워크 간 암호화 동기화와 새로운 데스크톱/확장 협업 모델
- [ ] **마이그레이션 이후 저장소 및 설정 형식 개선** — 원자적 설정 저장 및 웹 이미지 형식(HEIC/SVG) 유지

자세한 내용은 [전체 로드맵](doc/en/Roadmap.md)에서 확인하세요.

## 🙋 자주 묻는 질문(FAQ)

자주 묻는 질문은 [FAQ](doc/en/FQA.md)에 정리되어 있습니다. 다른 질문이 있다면 [이슈](https://github.com/CrossPaste/crosspaste-desktop/issues/new/choose)를 생성해 알려주세요.

## 🤝 프로젝트 후원 및 참여

- **🌟 저장소에 스타 누르기**: 비용 없이 CrossPaste를 응원하는 가장 쉬운 방법입니다.
- **🪲 버그 제보**: 발견한 버그는 [이슈 트래커](https://github.com/CrossPaste/crosspaste-desktop/issues/new/choose)에 제보해 주세요.
- **📖 번역 참여**: CrossPaste를 본인의 [언어](crates/crosspaste-ui-core/i18n)로 번역하고 다듬는 데 도움을 주세요([i18n 스타일 가이드](doc/en/I18nStyleGuide.md) 참고).
- **📝 기여하기**: [코드 기여](doc/en/Contributing.md), 이슈 댓글 등 프로젝트에 도움이 되는 모든 기여를 환영합니다.
- **💖 스폰서 되기**: 지속적인 개발과 유지 관리를 위해 [GitHub Sponsors](https://github.com/sponsors/CrossPaste)를 통해 후원해 주세요.

## 📝 기여자
<!-- contributors --><a href="https://github.com/guiyanakuang"><img src="https://wsrv.nl/?url=github.com/guiyanakuang.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="guiyanakuang" /></a>&nbsp;<a href="https://github.com/BiFangKNT"><img src="https://wsrv.nl/?url=github.com/BiFangKNT.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="BiFangKNT" /></a>&nbsp;<a href="https://github.com/haifengwang1987"><img src="https://wsrv.nl/?url=github.com/haifengwang1987.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="haifengwang1987" /></a>&nbsp;<a href="https://github.com/amir1376"><img src="https://wsrv.nl/?url=github.com/amir1376.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="amir1376" /></a>&nbsp;<a href="https://github.com/Blushyes"><img src="https://wsrv.nl/?url=github.com/Blushyes.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Blushyes" /></a>&nbsp;<a href="https://github.com/Burakceliks"><img src="https://wsrv.nl/?url=github.com/Burakceliks.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Burakceliks" /></a>&nbsp;<a href="https://github.com/emmanuel-ferdman"><img src="https://wsrv.nl/?url=github.com/emmanuel-ferdman.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="emmanuel-ferdman" /></a>&nbsp;<a href="https://github.com/Fldicoahkiin"><img src="https://wsrv.nl/?url=github.com/Fldicoahkiin.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Fldicoahkiin" /></a>&nbsp;<a href="https://github.com/mvanhorn"><img src="https://wsrv.nl/?url=github.com/mvanhorn.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="mvanhorn" /></a>&nbsp;<a href="https://github.com/swording-k"><img src="https://wsrv.nl/?url=github.com/swording-k.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="swording-k" /></a>&nbsp;<a href="https://github.com/YuShenLiu06"><img src="https://wsrv.nl/?url=github.com/YuShenLiu06.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="YuShenLiu06" /></a>&nbsp;<a href="https://github.com/sunxiang0918"><img src="https://wsrv.nl/?url=github.com/sunxiang0918.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="sunxiang0918" /></a>&nbsp;<a href="https://github.com/Pandas886"><img src="https://wsrv.nl/?url=github.com/Pandas886.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Pandas886" /></a>&nbsp;<!-- contributors -->

## 💖 스폰서
<!-- sponsors --><a href="https://github.com/liaokaime"><img src="https://wsrv.nl/?url=github.com/liaokaime.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="liaokai" /></a>&nbsp;<a href="https://github.com/jaepil-choi"><img src="https://wsrv.nl/?url=github.com/jaepil-choi.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Jaepil.Choi" /></a>&nbsp;<!-- sponsors -->
