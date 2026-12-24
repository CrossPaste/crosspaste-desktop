<div align="center">
   <img src="doc/zh/marketing.webp" width="986px" height="518px" alt="海報" />
   <h1>CrossPaste：跨裝置的通用剪貼簿</h1>
   <p>
      <b>在任意裝置間複製貼上，就像在同一台裝置上操作一樣自然流暢</b>
      <br />
      <br />
      <a href="README.md">English</a>
       ·
      <a href="README.zh-CN.md">简体中文</a>
       ·
      <b>繁體中文</b>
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
      <a href="https://crosspaste.com/zh-Hant/" target="_blank">官方網站</a>
       ·
      <a href="https://deepwiki.com/CrossPaste/crosspaste-desktop" target="_blank">Wiki</a>
       ·
      <a href="https://crosspaste.com/zh-Hant/download" target="_blank">下載</a>
       ·
      <a href="https://crosspaste.com/video?from=github" target="_blank">影片</a>
      <br />
   </p>

   <a href="https://trendshift.io/repositories/15491?utm_source=repository-badge&amp;utm_medium=badge&amp;utm_campaign=badge-repository-15491" target="_blank" rel="noopener noreferrer"><img src="https://trendshift.io/api/badge/repositories/15491" alt="CrossPaste%2Fcrosspaste-desktop | Trendshift" width="250" height="55"/></a>

   [![CI](https://github.com/CrossPaste/crosspaste-desktop/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/CrossPaste/crosspaste-desktop/actions/workflows/ci.yml)
   ![Dependabot](https://img.shields.io/badge/Dependabot-enabled-2cbe4e.svg?logo=dependabot&logoColor=white)
   ![Rust](https://img.shields.io/badge/Core-Rust-dea584.svg?logo=rust&logoColor=white)
   ![Native UI](https://img.shields.io/badge/UI-SwiftUI%20%7C%20WinUI%203%20%7C%20GTK4-3a7af2)
   [![SQLite](https://img.shields.io/badge/Database-SQLite-39477F?logo=sqlite&logoColor=white)](https://www.sqlite.org/)
   ![OS](https://img.shields.io/badge/OS-Windows%20%7C%20macOS%20%7C%20Linux-2cbe4e)
   [![Download](https://img.shields.io/badge/Download-CrossPaste-2cbe4e?logo=download&link=https://crosspaste.com/zh-Hant/download)](https://crosspaste.com/zh-Hant/download)
   [![AGPL-3.0](https://img.shields.io/badge/License-AGPL%20v3-2cbe4e.svg)](LICENSE)
   [![Listed on mcpservers.org](https://mcpservers.org/badge.svg)](https://mcpservers.org/servers/crosspaste/crosspaste-desktop)
   [![Ask DeepWiki](https://img.shields.io/badge/Ask-DeepWiki-2cbe4e)](https://deepwiki.com/CrossPaste/crosspaste-desktop)

   <a href="https://github.com/sponsors/CrossPaste"><img src="https://img.shields.io/badge/sponsor-30363D?style=social&logo=GitHub-Sponsors&logoColor=#white" height="30px"></a>
   <img src="https://img.shields.io/github/stars/CrossPaste/crosspaste-desktop?style=social" height="30px">
</div>

> [!IMPORTANT]
> **⚡ 原生桌面架構（v3.0 已正式發布）**：CrossPaste Desktop **v3.0.0** 現已基於原生 Rust 架構正式發布——共享 Rust 核心搭配 macOS SwiftUI + AppKit、Windows WinUI 3、Linux GTK4（Wayland 與 X11）原生介面，啟動更快、記憶體占用更低，並 100% 相容既有 Kotlin 2.x 資料與已配對裝置。
>
> 原有 Kotlin Compose Desktop 程式碼庫（**v2.x**，終版 `2.3.2`）已歸檔保留於 [`archive/kotlin-v2`](https://github.com/CrossPaste/crosspaste-desktop/tree/archive/kotlin-v2) 分支。

## ✨ 特色

- **🔄 即時共享**：裝置之間即時共享剪貼簿內容，操作自然流暢。
- **🖥️ 跨平台一致體驗**：macOS、Windows 與 Linux 版本介面一致，無須改變操作習慣。
- **📋 豐富類型支援**：輕鬆處理多種剪貼簿類型：文字、色彩、URL、HTML、RTF、圖片與檔案。
- **🔒 端對端加密保護**：採用非對稱加密演算法與 PAKE（v3）配對協定，全方位保障資料安全。
- **🌐 僅限區域網路無伺服器架構**：本機儲存、無伺服器架構。隱私保護完全由你掌控。
- **🧹 智慧空間管理**：即時空間統計、自動清理、安全遷移目錄與匯入／匯出。
- **🔍 內建 OCR**：本機從圖片擷取文字，全程離線，截圖永遠不會離開你的裝置。
- **🤖 MCP 伺服器**：透過 Model Context Protocol（支援 Streamable HTTP 與相容 SSE）將剪貼簿歷史提供給 AI 助理（如 Claude 等）使用。
- **🧩 外掛系統**：透過自訂腳本與外部行程外掛擴充剪貼簿右鍵選單，請參閱[外掛指南](doc/plugins/README.md)。
- **⌨️ 命令列工具**：在終端機與腳本中複製、貼上、搜尋、即時監看、配對及執行 headless 守護程式，請參閱[命令列指南](doc/zh/CLI.md)。

## 🏗 開發起步

需要安裝 Rust `1.89+`（建議使用 [rustup](https://rustup.rs/)）。

1. 複製專案儲存庫

   ```bash
   git clone https://github.com/CrossPaste/crosspaste-desktop.git
   cd crosspaste-desktop
   ```

2. 建置、測試並檢查共享 Rust 核心與 CLI

   ```bash
   cargo build
   cargo test
   cargo clippy --all-targets
   ```

3. 建置並啟動對應平台的原生桌面介面（或 headless 守護程式）

   - **macOS**（SwiftUI + AppKit）：`./apps/macos/scripts/build.sh debug` — 請參閱 [apps/macos/README.md](apps/macos/README.md)
   - **Windows**（C# + WinUI 3）：`pwsh apps/windows/scripts/build.ps1` — 請參閱 [apps/windows/README.md](apps/windows/README.md)
   - **Linux**（GTK4）：`./apps/linux/scripts/build.sh debug` — 請參閱 [apps/linux/README.md](apps/linux/README.md)
   - **Headless 守護程式與 CLI**（debug 建置預設使用隔離的 `.dev-data/` 目錄）：
     ```bash
     cargo run -p crosspaste-cli -- --headless
     cargo run -p crosspaste-cli -- status
     ```

更多架構說明、發佈流程與版本紀錄請參閱 [docs/REWRITE.md](docs/REWRITE.md)、[docs/release.md](docs/release.md)、[docs/LICENSING.md](docs/LICENSING.md) 與 [CHANGELOG.md](CHANGELOG.md)。此外，關於 CrossPaste 的技術[部落格文章](https://crosspaste.com/blog/introduction)也持續連載，歡迎閱讀。

## 🗺️ 路線圖

CrossPaste **v3.0** 帶來原生 Rust 桌面端重寫，並整合了 OCR、MCP 伺服器、命令列模式與外掛系統。接下來我們正在開發：

- [ ] **雲端剪貼簿與瀏覽器擴充功能同步** — 跨網路加密同步與新一代桌面／擴充協作模式
- [ ] **遷移後儲存與設定格式升級** — 原子寫入設定格式與更多網頁圖片格式保留

請查看我們的[完整路線圖](doc/zh/Roadmap.md)以了解更多細節。

## 🙋 常見問題

這裡整理了一些[常見問題](doc/zh/FQA.md)。如果你有其他疑問，請建立 [issue](https://github.com/CrossPaste/crosspaste-desktop/issues/new/choose) 讓我們知道。

## 🤝 支持專案

- **🌟 為此儲存庫加上星號**：這是支持 CrossPaste 最簡單且免費的方式。
- **🪲 回報問題**：在[問題追蹤器](https://github.com/CrossPaste/crosspaste-desktop/issues/new/choose)回報你發現的任何錯誤。
- **📖 協助翻譯**：協助將 CrossPaste 翻譯與潤飾為你的[語言](crates/crosspaste-ui-core/i18n)（請參閱 [i18n 規範](doc/en/I18nStyleGuide.md)）。
- **📝 參與貢獻**：歡迎[貢獻程式碼](doc/zh/Contributing.md)、在 issue 中參與討論，以及任何有助於專案的貢獻。
- **💖 贊助支持**：透過 [GitHub Sponsors](https://github.com/sponsors/CrossPaste) 提供資金支持，協助專案持續開發與維護。

## 📝 貢獻者
<!-- contributors --><a href="https://github.com/guiyanakuang"><img src="https://wsrv.nl/?url=github.com/guiyanakuang.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="guiyanakuang" /></a>&nbsp;<a href="https://github.com/BiFangKNT"><img src="https://wsrv.nl/?url=github.com/BiFangKNT.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="BiFangKNT" /></a>&nbsp;<a href="https://github.com/haifengwang1987"><img src="https://wsrv.nl/?url=github.com/haifengwang1987.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="haifengwang1987" /></a>&nbsp;<a href="https://github.com/amir1376"><img src="https://wsrv.nl/?url=github.com/amir1376.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="amir1376" /></a>&nbsp;<a href="https://github.com/Blushyes"><img src="https://wsrv.nl/?url=github.com/Blushyes.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Blushyes" /></a>&nbsp;<a href="https://github.com/Burakceliks"><img src="https://wsrv.nl/?url=github.com/Burakceliks.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Burakceliks" /></a>&nbsp;<a href="https://github.com/emmanuel-ferdman"><img src="https://wsrv.nl/?url=github.com/emmanuel-ferdman.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="emmanuel-ferdman" /></a>&nbsp;<a href="https://github.com/Fldicoahkiin"><img src="https://wsrv.nl/?url=github.com/Fldicoahkiin.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Fldicoahkiin" /></a>&nbsp;<a href="https://github.com/mvanhorn"><img src="https://wsrv.nl/?url=github.com/mvanhorn.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="mvanhorn" /></a>&nbsp;<a href="https://github.com/swording-k"><img src="https://wsrv.nl/?url=github.com/swording-k.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="swording-k" /></a>&nbsp;<a href="https://github.com/YuShenLiu06"><img src="https://wsrv.nl/?url=github.com/YuShenLiu06.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="YuShenLiu06" /></a>&nbsp;<a href="https://github.com/sunxiang0918"><img src="https://wsrv.nl/?url=github.com/sunxiang0918.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="sunxiang0918" /></a>&nbsp;<a href="https://github.com/Pandas886"><img src="https://wsrv.nl/?url=github.com/Pandas886.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Pandas886" /></a>&nbsp;<!-- contributors -->

## 💖 贊助者
<!-- sponsors --><a href="https://github.com/liaokaime"><img src="https://wsrv.nl/?url=github.com/liaokaime.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="liaokai" /></a>&nbsp;<a href="https://github.com/jaepil-choi"><img src="https://wsrv.nl/?url=github.com/jaepil-choi.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Jaepil.Choi" /></a>&nbsp;<!-- sponsors -->
