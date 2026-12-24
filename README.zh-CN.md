<div align="center">
   <img src="doc/zh/marketing.webp" width="986px" height="518px" alt="海报" />
   <h1>CrossPaste: 跨设备的通用剪贴板</h1>
   <p>
      <b>在任意设备间复制粘贴，就像在同一台设备上操作一样自然流畅</b>
      <br />
      <br />
      <a href="README.md">English</a>
       ·
      <b>简体中文</b>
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
      <a href="https://crosspaste.com/" target="_blank">官方网站</a>
       ·
      <a href="https://deepwiki.com/CrossPaste/crosspaste-desktop" target="_blank">Wiki</a>
       ·
      <a href="https://crosspaste.com/download" target="_blank">下载</a>
       ·
      <a href="https://crosspaste.com/video?from=github" target="_blank">视频</a>
      <br />
   </p>

   <a href="https://trendshift.io/repositories/15491?utm_source=repository-badge&amp;utm_medium=badge&amp;utm_campaign=badge-repository-15491" target="_blank" rel="noopener noreferrer"><img src="https://trendshift.io/api/badge/repositories/15491" alt="CrossPaste%2Fcrosspaste-desktop | Trendshift" width="250" height="55"/></a>

   [![CI](https://github.com/CrossPaste/crosspaste-desktop/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/CrossPaste/crosspaste-desktop/actions/workflows/ci.yml)
   ![Dependabot](https://img.shields.io/badge/Dependabot-enabled-2cbe4e.svg?logo=dependabot&logoColor=white)
   ![Rust](https://img.shields.io/badge/Core-Rust-dea584.svg?logo=rust&logoColor=white)
   ![Native UI](https://img.shields.io/badge/UI-SwiftUI%20%7C%20WinUI%203%20%7C%20GTK4-3a7af2)
   [![SQLite](https://img.shields.io/badge/Database-SQLite-39477F?logo=sqlite&logoColor=white)](https://www.sqlite.org/)
   ![OS](https://img.shields.io/badge/OS-Windows%20%7C%20macOS%20%7C%20Linux-2cbe4e)
   [![Download](https://img.shields.io/badge/Download-CrossPaste-2cbe4e?logo=download&link=https://crosspaste.com/download)](https://crosspaste.com/download)
   [![AGPL-3.0](https://img.shields.io/badge/License-AGPL%20v3-2cbe4e.svg)](LICENSE)
   [![Listed on mcpservers.org](https://mcpservers.org/badge.svg)](https://mcpservers.org/servers/crosspaste/crosspaste-desktop)
   [![Ask DeepWiki](https://img.shields.io/badge/Ask-DeepWiki-2cbe4e)](https://deepwiki.com/CrossPaste/crosspaste-desktop)

   <a href="https://github.com/sponsors/CrossPaste"><img src="https://img.shields.io/badge/sponsor-30363D?style=social&logo=GitHub-Sponsors&logoColor=#white" height="30px"></a>
   <img src="https://img.shields.io/github/stars/CrossPaste/crosspaste-desktop?style=social" height="30px">
</div>

> [!IMPORTANT]
> **CrossPaste Desktop [v3.0.0](https://github.com/CrossPaste/crosspaste-desktop/releases/tag/3.0.0.3190) 现已正式发布！** 基于共享 **Rust** 核心与三端真原生 UI（macOS **SwiftUI + AppKit**、Windows **WinUI 3** x64/ARM64、Linux **GTK4** Wayland/X11）彻底重构——**后台内存最高降低 95%**、**亚秒级冷启动**、**安装包最高瘦身 84%**，并支持受支持的 Kotlin 2.x 渠道**无损就地升级**（旧版 Windows 自签名 `.appinstaller` 需手动迁移并保留全部数据）。
>
> 原有 Kotlin Compose Desktop 代码库（**v2.x**，终版 `2.3.2`）已归档保留在 [`archive/kotlin-v2`](https://github.com/CrossPaste/crosspaste-desktop/tree/archive/kotlin-v2) 分支。

## 🚀 v3.0 重磅升级：从底层全面原生重构

| 对比维度 | v2.x（Kotlin / JVM） | v3.0（原生 Rust） | 核心提升 |
| --- | --- | --- | --- |
| **架构与界面** | JVM + Compose Desktop | Rust 核心 + **SwiftUI / WinUI 3 / GTK4** | 真原生输入法、焦点、HiDPI 与 Wayland |
| **内存占用（macOS）** | 待机 ~473 MB / 重载 ~973 MB | **待机 ~22–26 MB** / **重载 135 → 88 MB** | **最高降低 ~95%**（`footprint`） |
| **内存占用（Windows 11）** | 后台 ~500 MB | **后台 ~87 MB**（Private WS，隐藏窗口后更低） | **降低 ~83%**（任务管理器） |
| **内存占用（Linux）** | JVM 运行时 | **后台 ~64 MiB**（`VmRSS`，GNOME Wayland） | 彻底告别 JVM 内存开销 |
| **冷启动速度** | ~2.8 s | **~0.12–0.5 s**（Linux / Windows） | **亚秒级启动** |
| **macOS 安装包** | 单架构 ~152–154 MiB | **59.8 MiB** Universal `.dmg` | **体积减小 ~61%**（ARM64 + Intel 二合一） |
| **Windows 安装包** | 158.6 MiB 自签名 MSIX | **70–74 MiB** Certum 签名 `.exe` | **体积减小 ~54%**，新增原生 **ARM64** |
| **Linux 安装包** | 137–159 MiB（`.deb` / `.rpm`） | **22–29 MiB**（`.deb` / `.rpm`）· 52–54 MiB AppImage | **体积最高减小 ~84%** |

- **⚡ 极致内存与真原生体验**：全平台落地卡片列表虚拟化、有界字节预算 LRU 媒体缓存、2048 px 解码上限与长截图顶部切片，以及隐藏窗口自动销毁视图树与空闲内存回收；键盘导航、中文/CJK 输入法（IME）、拖拽与高分屏/Wayland 体验全面原生化。
- **🔒 同步协议 v4（TLS 1.3 / mTLS）与更稳连接**：新增单端口 TLS 1.3 双向证书认证（`https://` / `wss://`）、每设备独立 P-256 证书、SPKI SHA-256 指纹固定、已配对设备无感自动升级及防降级棘轮（无缝兼容 v3 设备）；同时支持复用发起端 WebSocket 反向通道穿越非对称防火墙/NAT，以及按 IP 或主机名手动配对。
- **📦 全平台原生分发与多架构覆盖**：提供公证版 macOS Universal `.dmg`（Sparkle 2）、Certum 签名 Windows Inno Setup 安装包（`x64` 与 `ARM64`）、支持 10 国语言的 Microsoft Store 多架构 `.msixbundle`、已签名的 Linux APT / DNF 仓库以及独立的 `.AppImage` / `.tar.gz` 下载包，并内置原生 Rust `crosspaste` CLI 与 `--headless` 守护进程（自带 Shell 自动补全）。
- **🔄 从 2.x 无损就地升级（受支持渠道）**：macOS（Conveyor → Sparkle 2）、Windows 便携版 ZIP、Microsoft Store 与 Linux APT/DNF 均支持直接就地升级，完整保留 SQLite 历史记录、`appConfig.json` 与已配对设备，无需重新配对。旧版 Windows Conveyor 自签名 `.appinstaller` 不支持自动桥接升级，请手动迁移至 Microsoft Store、Inno Setup 或 Windows 便携版 ZIP（原有数据与已配对设备会自动保留）。

## ✨ 特性

- **🔄 实时共享**：设备之间实时共享剪贴板内容，操作自然流畅。
- **🖥️ 跨平台统一体验**：macOS、Windows 和 Linux 版本界面一致，操作习惯无需改变。
- **📋 丰富的类型支持**：轻松处理多种剪贴板数据类型，包括文本、颜色、URL、HTML、RTF、图片和文件。
- **🔒 端到端加密保护**：采用 TLS 1.3 / mTLS 传输协议（v4）与 SPKI 指纹固定、非对称加密及 PAKE（v3）设备配对协议，全方位保障数据安全。
- **🌐 仅局域网无服务器**：本地存储，无服务器架构。你的数据，唯你所有。隐私保护，由你掌控。
- **🧹 智能空间管理**：提供实时空间统计、自动清理、安全迁移目录及导入/导出。
- **🔍 内置 OCR**：本地从图片中提取文字，全程离线，截图永远不会离开你的设备。
- **🤖 MCP 服务**：通过 Model Context Protocol（支持 Streamable HTTP 与兼容 SSE）把剪贴板历史暴露给 AI 助手（如 Claude 等）使用。
- **🧩 插件系统**：通过自定义脚本与外部进程插件扩展剪贴板右键菜单，参见[插件指南](doc/plugins/README.md)。
- **⌨️ 命令行工具**：在终端与脚本中复制、粘贴、搜索、实时监听、配对以及运行 headless 守护进程，参见[命令行指南](doc/zh/CLI.md)。

## 🏗 开发起步

需要安装 Rust `1.89+`（推荐使用 [rustup](https://rustup.rs/)）。

1. 克隆仓库

   ```bash
   git clone https://github.com/CrossPaste/crosspaste-desktop.git
   cd crosspaste-desktop
   ```

2. 构建、测试并检查共享 Rust 核心与 CLI

   ```bash
   cargo build
   cargo test
   cargo clippy --all-targets
   ```

3. 构建并运行对应平台的原生桌面壳（或 headless 守护进程）

   - **macOS**（SwiftUI + AppKit）：`./apps/macos/scripts/build.sh debug` — 参见 [apps/macos/README.md](apps/macos/README.md)
   - **Windows**（C# + WinUI 3）：`pwsh apps/windows/scripts/build.ps1` — 参见 [apps/windows/README.md](apps/windows/README.md)
   - **Linux**（GTK4）：`./apps/linux/scripts/build.sh debug` — 参见 [apps/linux/README.md](apps/linux/README.md)
   - **Headless 守护进程与 CLI**（debug 构建默认使用隔离的 `.dev-data/` 目录）：
     ```bash
     cargo run -p crosspaste-cli -- --headless
     cargo run -p crosspaste-cli -- status
     ```

更多架构说明、发布流程与版本历史请查看 [docs/REWRITE.md](docs/REWRITE.md)、[docs/release.md](docs/release.md)、[docs/LICENSING.md](docs/LICENSING.md) 与 [CHANGELOG.md](CHANGELOG.md)。另外关于 CrossPaste 的[技术博客](https://crosspaste.com/blog/introduction)也在持续连载，欢迎阅读。

## 🗺️ 路线图

CrossPaste **v3.0** 带来了原生 Rust 桌面端重写，并整合了 OCR、MCP 服务、命令行工具与插件系统。接下来我们正在筹备：

- [ ] **云剪贴板与浏览器扩展同步**：支持跨网络加密同步，并恢复桌面端与浏览器扩展的新一代协作模式
- [ ] **迁移后存储与配置格式升级**：原子写入配置格式与更广泛的网页图片格式保留

查看我们的[完整路线图](doc/zh/Roadmap.md)了解更多细节。

## 🙋 常见问题

这里收集了一些[常见问题](doc/zh/FQA.md)。如果你有其他问题，请创建 [issue](https://github.com/CrossPaste/crosspaste-desktop/issues/new/choose) 让我们知道。

## 🤝 支持项目

- **🌟 Star 这个项目**：这是支持 CrossPaste 最简单的方法。
- **🪲 报告错误**：在[问题追踪器](https://github.com/CrossPaste/crosspaste-desktop/issues/new/choose)上报告你发现的任何错误。
- **📖 翻译**：帮助 CrossPaste 翻译、润色到你的[语言](crates/crosspaste-ui-core/i18n)（参见 [i18n 规范](doc/en/I18nStyleGuide.md)）。
- **📝 贡献**：[贡献代码](doc/zh/Contributing.md)、评论 issue，欢迎一切可以帮助到项目的贡献。
- **💖 赞助支持**：通过 [GitHub Sponsors](https://github.com/sponsors/CrossPaste) 在经济上支持项目，以帮助持续开发和维护。

## 📝 贡献者
<!-- contributors --><a href="https://github.com/guiyanakuang"><img src="https://wsrv.nl/?url=github.com/guiyanakuang.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="guiyanakuang" /></a>&nbsp;<a href="https://github.com/BiFangKNT"><img src="https://wsrv.nl/?url=github.com/BiFangKNT.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="BiFangKNT" /></a>&nbsp;<a href="https://github.com/haifengwang1987"><img src="https://wsrv.nl/?url=github.com/haifengwang1987.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="haifengwang1987" /></a>&nbsp;<a href="https://github.com/amir1376"><img src="https://wsrv.nl/?url=github.com/amir1376.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="amir1376" /></a>&nbsp;<a href="https://github.com/Blushyes"><img src="https://wsrv.nl/?url=github.com/Blushyes.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Blushyes" /></a>&nbsp;<a href="https://github.com/Burakceliks"><img src="https://wsrv.nl/?url=github.com/Burakceliks.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Burakceliks" /></a>&nbsp;<a href="https://github.com/emmanuel-ferdman"><img src="https://wsrv.nl/?url=github.com/emmanuel-ferdman.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="emmanuel-ferdman" /></a>&nbsp;<a href="https://github.com/Fldicoahkiin"><img src="https://wsrv.nl/?url=github.com/Fldicoahkiin.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Fldicoahkiin" /></a>&nbsp;<a href="https://github.com/mvanhorn"><img src="https://wsrv.nl/?url=github.com/mvanhorn.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="mvanhorn" /></a>&nbsp;<a href="https://github.com/swording-k"><img src="https://wsrv.nl/?url=github.com/swording-k.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="swording-k" /></a>&nbsp;<a href="https://github.com/YuShenLiu06"><img src="https://wsrv.nl/?url=github.com/YuShenLiu06.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="YuShenLiu06" /></a>&nbsp;<a href="https://github.com/sunxiang0918"><img src="https://wsrv.nl/?url=github.com/sunxiang0918.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="sunxiang0918" /></a>&nbsp;<a href="https://github.com/Pandas886"><img src="https://wsrv.nl/?url=github.com/Pandas886.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Pandas886" /></a>&nbsp;<!-- contributors -->

## 💖 赞助
<!-- sponsors --><a href="https://github.com/liaokaime"><img src="https://wsrv.nl/?url=github.com/liaokaime.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="liaokai" /></a>&nbsp;<a href="https://github.com/jaepil-choi"><img src="https://wsrv.nl/?url=github.com/jaepil-choi.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Jaepil.Choi" /></a>&nbsp;<!-- sponsors -->
