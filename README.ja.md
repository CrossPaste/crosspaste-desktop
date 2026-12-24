<div align="center">
   <img src="doc/en/marketing.webp" width="986px" height="518px" alt="ポスター" />
   <h1>CrossPaste：デバイス間ユニバーサルクリップボード</h1>
   <p>
      <b>あらゆる内容をコピーし、どのデバイスにもシームレスにペースト</b>
      <br />
      <br />
      <a href="README.md">English</a>
       ·
      <a href="README.zh-CN.md">简体中文</a>
       ·
      <a href="README.zh-Hant.md">繁體中文</a>
       ·
      <b>日本語</b>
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
      <a href="https://crosspaste.com/ja/" target="_blank">公式サイト</a>
       ·
      <a href="https://deepwiki.com/CrossPaste/crosspaste-desktop" target="_blank">Wiki</a>
       ·
      <a href="https://crosspaste.com/ja/download" target="_blank">ダウンロード</a>
       ·
      <a href="https://crosspaste.com/en/video?from=github" target="_blank">動画</a>
      <br />
   </p>

   <a href="https://trendshift.io/repositories/15491?utm_source=repository-badge&amp;utm_medium=badge&amp;utm_campaign=badge-repository-15491" target="_blank" rel="noopener noreferrer"><img src="https://trendshift.io/api/badge/repositories/15491" alt="CrossPaste%2Fcrosspaste-desktop | Trendshift" width="250" height="55"/></a>

   [![CI](https://github.com/CrossPaste/crosspaste-desktop/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/CrossPaste/crosspaste-desktop/actions/workflows/ci.yml)
   ![Dependabot](https://img.shields.io/badge/Dependabot-enabled-2cbe4e.svg?logo=dependabot&logoColor=white)
   ![Rust](https://img.shields.io/badge/Core-Rust-dea584.svg?logo=rust&logoColor=white)
   ![Native UI](https://img.shields.io/badge/UI-SwiftUI%20%7C%20WinUI%203%20%7C%20GTK4-3a7af2)
   [![SQLite](https://img.shields.io/badge/Database-SQLite-39477F?logo=sqlite&logoColor=white)](https://www.sqlite.org/)
   ![OS](https://img.shields.io/badge/OS-Windows%20%7C%20macOS%20%7C%20Linux-2cbe4e)
   [![Download](https://img.shields.io/badge/Download-CrossPaste-2cbe4e?logo=download&link=https://crosspaste.com/ja/download)](https://crosspaste.com/ja/download)
   [![AGPL-3.0](https://img.shields.io/badge/License-AGPL%20v3-2cbe4e.svg)](LICENSE)
   [![Listed on mcpservers.org](https://mcpservers.org/badge.svg)](https://mcpservers.org/servers/crosspaste/crosspaste-desktop)
   [![Ask DeepWiki](https://img.shields.io/badge/Ask-DeepWiki-2cbe4e)](https://deepwiki.com/CrossPaste/crosspaste-desktop)

   <a href="https://github.com/sponsors/CrossPaste"><img src="https://img.shields.io/badge/sponsor-30363D?style=social&logo=GitHub-Sponsors&logoColor=#white" height="30px"></a>
   <img src="https://img.shields.io/github/stars/CrossPaste/crosspaste-desktop?style=social" height="30px">
</div>

> [!IMPORTANT]
> **CrossPaste Desktop [v3.0.0](https://github.com/CrossPaste/crosspaste-desktop/releases/tag/3.0.0.3190) 正式リリース！** 共通の **Rust** コアと真のネイティブ UI（macOS **SwiftUI + AppKit**、Windows **WinUI 3** x64/ARM64、Linux **GTK4** Wayland/X11）で一から再構築。**メモリ使用量を最大 95% 削減**、**1 秒未満の高速起動**、**パッケージサイズ最大 84% 削減**を実現し、対応する Kotlin 2.x チャネルからの**シームレスなインプレースアップグレード**に対応しています（旧 Windows 自己署名 `.appinstaller` 版はデータを保持したまま手動移行が必要です）。
>
> 従来の Kotlin Compose Desktop コードベース（**v2.x**、最終リリース `2.3.2`）は [`archive/kotlin-v2`](https://github.com/CrossPaste/crosspaste-desktop/tree/archive/kotlin-v2) ブランチにアーカイブされています。

## 🚀 v3.0 の主な進化 — コアからネイティブに完全再構築

| 項目 | v2.x (Kotlin / JVM) | v3.0 (ネイティブ Rust) | 改善効果 |
| --- | --- | --- | --- |
| **コアと UI** | JVM + Compose Desktop | Rust コア + **SwiftUI / WinUI 3 / GTK4** | ネイティブ IME・フォーカス・HiDPI・Wayland |
| **メモリ (macOS)** | 待機 ~473 MB / 高負荷 ~973 MB | **待機 ~22–26 MB** / **高負荷 135 → 88 MB** | **最大 ~95% 削減** (`footprint`) |
| **メモリ (Windows 11)** | バックグラウンド ~500 MB | **待機 ~87 MB**（Private WS、非表示後はさらに低減） | **~83% 削減**（タスクマネージャー） |
| **メモリ (Linux)** | JVM ランタイム | **待機 ~64 MiB**（`VmRSS`、GNOME Wayland） | JVM オーバーヘッドを解消 |
| **コールドスタート** | ~2.8 s | **~0.12–0.5 s**（Linux / Windows） | **1 秒未満で起動** |
| **macOS パッケージ** | アーキテクチャ別 ~152–154 MiB | **59.8 MiB** Universal `.dmg` | **~61% 軽量化**（ARM64 + Intel 統合） |
| **Windows インストーラー** | 158.6 MiB 自己署名 MSIX | **70–74 MiB** Certum 署名 `.exe` | **~54% 軽量化**＋ネイティブ **ARM64** |
| **Linux パッケージ** | 137–159 MiB (`.deb` / `.rpm`) | **22–29 MiB** (`.deb` / `.rpm`) · 52–54 MiB AppImage | **最大 ~84% 軽量化** |

- **⚡ メモリ重視のネイティブ体験**：仮想化カードストリップ、バイト予算付き LRU メディアキャッシュ、2048 px デコード上限と縦長スクショ上部スライス、ウィンドウ非表示時のアイドルメモリ自動回収を搭載。ネイティブ IME・キーボード操作・ドラッグ＆ドロップ・Wayland / HiDPI にも対応します。
- **🔒 Protocol v4 (TLS 1.3 / mTLS) と接続性強化**：単一ポートの相互 TLS 1.3（`https://` / `wss://`）、デバイスごとの P-256 証明書、SPKI SHA-256 ピニング、証明書の自動移行、ダウングレード防止ラチェット（v3 ピアとも後方互換）を導入。さらに非対称 NAT / ファイアウォール越しの逆方向 WebSocket チャネル再利用や IP・ホスト名での手動ペアリングに対応しました。
- **📦 ネイティブ配布とマルチアーキテクチャ**：公証済み macOS Universal `.dmg`（Sparkle 2）、Certum 署名済み Windows Inno Setup（`x64` / `ARM64`）、10 言語対応 Microsoft Store `.msixbundle`、署名済み Linux APT / DNF リポジトリおよび単体配布の `.AppImage` / `.tar.gz`、さらにシェル補完付きネイティブ Rust `crosspaste` CLI・`--headless` デーモンを提供します。
- **🔄 v2.x からのシームレスな移行（対応チャネル）**：macOS（Conveyor → Sparkle 2）、Windows ポータブル ZIP、Microsoft Store、Linux APT / DNF でそのままインプレース更新可能。既存の SQLite 履歴、`appConfig.json`、ペアリング済みデバイスが再ペアリングなしで保持されます。旧 Windows Conveyor 自己署名 `.appinstaller` 版は自動ブリッジ非対応のため、Microsoft Store・Inno Setup・Windows ポータブル ZIP へ手動移行してください（データとペアリング済みデバイスは自動で保持されます）。

## ✨ 主な機能

- **🔄 リアルタイム共有**：デバイス間でクリップボードの内容を瞬時にシームレス共有。
- **🖥️ 統一されたクロスプラットフォーム体験**：macOS、Windows、Linux で一貫した UI を提供。操作習慣を変える必要はありません。
- **📋 豊富なデータ形式に対応**：テキスト、カラー、URL、HTML、RTF、画像、ファイルなど幅広いクリップボード形式を処理します。
- **🔒 エンドツーエンド暗号化**：TLS 1.3 / mTLS 転送（Protocol v4）と SPKI ピニング、非対称暗号化、PAKE ペアリング（v3）により、データセキュリティを万全に保護します。
- **🌐 LAN 専用・サーバーレス**：ローカル保存かつサーバーレス構成。プライバシー保護は完全に自分の手の中に。
- **🧹 スマート容量管理**：使用状況の統計、自動クリーンアップ、安全な保存先移行、インポート／エクスポートに対応。
- **🔍 内蔵 OCR**：画像からローカルでテキストを抽出 — ネットワーク通信なし、スクリーンショットが端末外に出ることはありません。
- **🤖 MCP サーバー**：Model Context Protocol（Streamable HTTP および従来の SSE 対応）を通じて、クリップボード履歴を AI アシスタント（Claude など）に公開します。
- **🧩 プラグインシステム**：カスタムスクリプトや外部プロセスプラグインで右クリックメニューを拡張可能。詳細は[プラグインガイド](doc/plugins/README.md)をご覧ください。
- **⌨️ コマンドライン**：ターミナルやスクリプトから履歴のコピー・ペースト・検索・監視・ペアリングや headless デーモン起動が可能。詳細は [CLI ガイド](doc/en/CLI.md)をご覧ください。

## 🏗 開発を始める

Rust `1.89+` が必要です（[rustup](https://rustup.rs/) 推奨）。

1. リポジトリをクローンする

   ```bash
   git clone https://github.com/CrossPaste/crosspaste-desktop.git
   cd crosspaste-desktop
   ```

2. 共通 Rust コアと CLI をビルド・テスト・リントする

   ```bash
   cargo build
   cargo test
   cargo clippy --all-targets
   ```

3. 各プラットフォームのネイティブシェル（または headless デーモン）を起動する

   - **macOS**（SwiftUI + AppKit）：`./apps/macos/scripts/build.sh debug` — [apps/macos/README.md](apps/macos/README.md)
   - **Windows**（C# + WinUI 3）：`pwsh apps/windows/scripts/build.ps1` — [apps/windows/README.md](apps/windows/README.md)
   - **Linux**（GTK4）：`./apps/linux/scripts/build.sh debug` — [apps/linux/README.md](apps/linux/README.md)
   - **Headless デーモン & CLI**（debug ビルドは隔離された `.dev-data/` を使用）：
     ```bash
     cargo run -p crosspaste-cli -- --headless
     cargo run -p crosspaste-cli -- status
     ```

アーキテクチャ、リリース手順、変更履歴については [docs/REWRITE.md](docs/REWRITE.md)、[docs/release.md](docs/release.md)、[docs/LICENSING.md](docs/LICENSING.md)、[CHANGELOG.md](CHANGELOG.md) をご覧ください。CrossPaste に関する技術[ブログ記事](https://crosspaste.com/en/blog/introduction)も公開しています。

## 🗺️ ロードマップ

CrossPaste **v3.0** では、OCR・MCP サーバー・CLI・プラグインシステムに加え、ネイティブ Rust デスクトップ再構築を実現しました。今後の計画：

- [ ] **クラウドクリップボードとブラウザ拡張機能の同期** — ネットワークを跨いだ暗号化同期とデスクトップ／拡張機能の新しい連携
- [ ] **移行後のストレージ・設定形式の改善** — アトミック設定保存や Web 画像形式（HEIC/SVG）保持

詳細は[完全なロードマップ](doc/en/Roadmap.md)をご覧ください。

## 🙋 よくある質問（FAQ）

よく寄せられる質問は [FAQ](doc/en/FQA.md) にまとめています。その他のご質問がある場合は、[Issue](https://github.com/CrossPaste/crosspaste-desktop/issues/new/choose) を作成してお知らせください。

## 🤝 プロジェクトを支援する

- **🌟 リポジトリにスターを付ける**：CrossPaste を応援する最も簡単で無料の方法です。
- **🪲 バグを報告する**：見つけた不具合は [Issue トラッカー](https://github.com/CrossPaste/crosspaste-desktop/issues/new/choose)で報告してください。
- **📖 翻訳する**：CrossPaste をあなたの[言語](crates/crosspaste-ui-core/i18n)に翻訳・改善する手助けをお願いします（[i18n スタイルガイド](doc/en/I18nStyleGuide.md)参照）。
- **📝 コントリビュートする**：[コード貢献](doc/en/Contributing.md)、Issue へのコメントなど、プロジェクトに役立つあらゆる貢献を歓迎します。
- **💖 スポンサーになる**：継続的な開発とメンテナンスを支援するため、[GitHub Sponsors](https://github.com/sponsors/CrossPaste) を通じてご支援いただけます。

## 📝 コントリビューター
<!-- contributors --><a href="https://github.com/guiyanakuang"><img src="https://wsrv.nl/?url=github.com/guiyanakuang.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="guiyanakuang" /></a>&nbsp;<a href="https://github.com/BiFangKNT"><img src="https://wsrv.nl/?url=github.com/BiFangKNT.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="BiFangKNT" /></a>&nbsp;<a href="https://github.com/haifengwang1987"><img src="https://wsrv.nl/?url=github.com/haifengwang1987.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="haifengwang1987" /></a>&nbsp;<a href="https://github.com/amir1376"><img src="https://wsrv.nl/?url=github.com/amir1376.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="amir1376" /></a>&nbsp;<a href="https://github.com/Blushyes"><img src="https://wsrv.nl/?url=github.com/Blushyes.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Blushyes" /></a>&nbsp;<a href="https://github.com/Burakceliks"><img src="https://wsrv.nl/?url=github.com/Burakceliks.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Burakceliks" /></a>&nbsp;<a href="https://github.com/emmanuel-ferdman"><img src="https://wsrv.nl/?url=github.com/emmanuel-ferdman.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="emmanuel-ferdman" /></a>&nbsp;<a href="https://github.com/Fldicoahkiin"><img src="https://wsrv.nl/?url=github.com/Fldicoahkiin.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Fldicoahkiin" /></a>&nbsp;<a href="https://github.com/mvanhorn"><img src="https://wsrv.nl/?url=github.com/mvanhorn.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="mvanhorn" /></a>&nbsp;<a href="https://github.com/swording-k"><img src="https://wsrv.nl/?url=github.com/swording-k.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="swording-k" /></a>&nbsp;<a href="https://github.com/YuShenLiu06"><img src="https://wsrv.nl/?url=github.com/YuShenLiu06.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="YuShenLiu06" /></a>&nbsp;<a href="https://github.com/sunxiang0918"><img src="https://wsrv.nl/?url=github.com/sunxiang0918.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="sunxiang0918" /></a>&nbsp;<a href="https://github.com/Pandas886"><img src="https://wsrv.nl/?url=github.com/Pandas886.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Pandas886" /></a>&nbsp;<!-- contributors -->

## 💖 スポンサー
<!-- sponsors --><a href="https://github.com/liaokaime"><img src="https://wsrv.nl/?url=github.com/liaokaime.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="liaokai" /></a>&nbsp;<a href="https://github.com/jaepil-choi"><img src="https://wsrv.nl/?url=github.com/jaepil-choi.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Jaepil.Choi" /></a>&nbsp;<!-- sponsors -->
