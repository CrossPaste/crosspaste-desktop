<div align="center">
   <img src="doc/en/marketing.webp" width="986px" height="518px" alt="afiş" />
   <h1>CrossPaste: Cihazlar Arası Evrensel Pano</h1>
   <p>
      <b>Herhangi bir şeyi kopyalayın ve herhangi bir cihaza sorunsuzca yapıştırın</b>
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
      <a href="README.pt.md">Português</a>
       ·
      <b>Türkçe</b>
       ·
      <a href="README.fa.md">فارسی</a>
      <br />
      <a href="https://crosspaste.com/en/" target="_blank">Resmi Web Sitesi</a>
       ·
      <a href="https://deepwiki.com/CrossPaste/crosspaste-desktop" target="_blank">Wiki</a>
       ·
      <a href="https://crosspaste.com/en/download" target="_blank">İndir</a>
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
   [![Download](https://img.shields.io/badge/Download-CrossPaste-2cbe4e?logo=download&link=https://crosspaste.com/en/download)](https://crosspaste.com/en/download)
   [![AGPL-3.0](https://img.shields.io/badge/License-AGPL%20v3-2cbe4e.svg)](LICENSE)
   [![Listed on mcpservers.org](https://mcpservers.org/badge.svg)](https://mcpservers.org/servers/crosspaste/crosspaste-desktop)
   [![Ask DeepWiki](https://img.shields.io/badge/Ask-DeepWiki-2cbe4e)](https://deepwiki.com/CrossPaste/crosspaste-desktop)

   <a href="https://github.com/sponsors/CrossPaste"><img src="https://img.shields.io/badge/sponsor-30363D?style=social&logo=GitHub-Sponsors&logoColor=#white" height="30px"></a>
   <img src="https://img.shields.io/github/stars/CrossPaste/crosspaste-desktop?style=social" height="30px">
</div>

> [!IMPORTANT]
> **CrossPaste Desktop [v3.0.0](https://github.com/CrossPaste/crosspaste-desktop/releases/tag/3.0.0.3190) yayınlandı!** Ortak **Rust** çekirdeği ve gerçek yerel arayüz kabuklarıyla — **SwiftUI + AppKit** (macOS), **WinUI 3** (Windows x64 & ARM64) ve **GTK4** (Linux Wayland & X11) — sıfırdan yeniden inşa edildi; **%95'e kadar daha düşük bellek kullanımı**, **saniye altı başlangıç**, **%84'e kadar daha küçük paketler** ve desteklenen Kotlin 2.x kanallarında **sorunsuz yerinde yükseltme** sunar (eski kendinden imzalı Windows `.appinstaller` kurulumları tüm veriler korunarak manuel olarak taşınır).
>
> Önceki Kotlin Compose Desktop kod tabanı (**v2.x**, son sürüm `2.3.2`) [`archive/kotlin-v2`](https://github.com/CrossPaste/crosspaste-desktop/tree/archive/kotlin-v2) dalında arşivlenmiştir.

## 🚀 v3.0 Yenilikleri — Sıfırdan Yerel Olarak Yeniden İnşa Edildi

| | v2.x (Kotlin / JVM) | v3.0 (Yerel Rust) | İyileşme |
| --- | --- | --- | --- |
| **Çekirdek ve UI** | JVM + Compose Desktop | Rust çekirdeği + **SwiftUI / WinUI 3 / GTK4** | Yerel IME, odak, HiDPI ve Wayland |
| **Bellek (macOS)** | ~473 MB boşta / ~973 MB yoğun | **~22–26 MB** boşta / **135 → 88 MB** yoğun | **~%95'e kadar daha düşük** (`footprint`) |
| **Bellek (Windows 11)** | ~500 MB arka plan | **~87 MB** boşta (Private WS; gizlenince daha düşük) | **~%83 daha düşük** (Görev Yöneticisi) |
| **Bellek (Linux)** | JVM çalışma zamanı | **~64 MiB** boşta (`VmRSS`, GNOME Wayland) | JVM ek yükü sıfır |
| **Soğuk Başlangıç** | ~2.8 s | **~0.12–0.5 s** (Linux / Windows) | **1 saniyenin altında açılış** |
| **macOS Paketi** | Mimari başına ~152–154 MiB | **59.8 MiB** Universal `.dmg` | **~%61 daha küçük** (ARM64 + Intel) |
| **Windows Yükleyici** | 158.6 MiB kendinden imzalı MSIX | **70–74 MiB** Certum imzalı `.exe` | **~%54 daha küçük** + yerel **ARM64** |
| **Linux Paketleri** | 137–159 MiB (`.deb` / `.rpm`) | **22–29 MiB** (`.deb` / `.rpm`) · 52–54 MiB AppImage | **~%84'e kadar daha küçük** |

- **⚡ Bellek Odaklı Yerel Deneyim**: Sanallaştırılmış yatay kart şeritleri, bayt bütçeli LRU medya önbellekleri, 2048 px çözme sınırı ile uzun ekran görüntüsü üst dilimleme ve pencere gizlendiğinde otomatik boşta bellek geri kazanımı — yerel IME, klavye gezintisi, sürükle-bırak ve Wayland/HiDPI desteğiyle birlikte.
- **🔒 Protocol v4 (TLS 1.3 / mTLS) ve Daha Güçlü Bağlantı**: Cihaz başına P-256 sertifikalı tek portlu karşılıklı TLS 1.3 (`https://` / `wss://`), SPKI SHA-256 sabitleme, otomatik sertifika geçişi ve sürüm düşürme karşıtı kilit (v3 ile geriye dönük uyumlu); ayrıca asimetrik NAT/güvenlik duvarları için ters WebSocket kanalı yeniden kullanımı ve IP veya ana bilgisayar adıyla manuel eşleştirme.
- **📦 Yerel Dağıtım ve Çoklu Mimari**: Noter onaylı macOS Universal `.dmg` (Sparkle 2), Certum imzalı Windows Inno Setup (`x64` ve `ARM64`), 10 dilli Microsoft Store `.msixbundle`, imzalı Linux APT / DNF depoları ile bağımsız `.AppImage` / `.tar.gz` indirmeleri, ayrıca kabuk tamamlamalı yerel Rust `crosspaste` CLI ve `--headless` arka plan servisi.
- **🔄 v2.x'ten Sorunsuz Yükseltme (Desteklenen Kanallar)**: macOS (Conveyor → Sparkle 2), Windows Portable ZIP, Microsoft Store ve Linux APT/DNF üzerinden doğrudan yerinde yükseltme — mevcut SQLite geçmişi, `appConfig.json` ve eşleştirilmiş cihazlar yeniden eşleştirme olmadan korunur. Eski kendinden imzalı Windows Conveyor `.appinstaller` kurulumları otomatik olarak geçiş yapmaz; lütfen Microsoft Store, Inno Setup veya Windows Portable ZIP'e geçin (verileriniz ve eşleştirilmiş cihazlarınız otomatik olarak korunur).

## ✨ Özellikler

- **🔄 Gerçek Zamanlı Paylaşım**: Pano içeriğini cihazlar arasında anında ve sorunsuz bir şekilde paylaşın.
- **🖥️ Birleşik Çapraz Platform**: macOS, Windows ve Linux üzerinde tutarlı arayüz. Alışkanlıklarınızı değiştirmenize gerek yok.
- **📋 Zengin Tür Desteği**: Çeşitli pano türlerini işleyin: Metin, Renk, URL, HTML, RTF, Görsel, Dosya.
- **🔒 Uçtan Uca Şifreleme**: Veri güvenliğinizi tam olarak korumak için SPKI sabitlemeli TLS 1.3 / mTLS aktarımı (Protocol v4), asimetrik şifreleme ve PAKE eşleştirme (v3) kullanır.
- **🌐 Yalnızca LAN Sunucusuz Mimari**: Yerel depolama, sunucusuz mimari. Gizlilik koruması tamamen sizin kontrolünüzde.
- **🧹 Akıllı Alan Yönetimi**: Kullanım istatistikleri, otomatik temizleme, güvenli depolama taşıma ve içe/dışa aktarma.
- **🔍 Yerleşik OCR**: Görsellerden yerel olarak metin çıkarın — ağ çağrısı yok, ekran görüntüleriniz cihazdan asla çıkmaz.
- **🤖 MCP Sunucusu**: Model Context Protocol (Streamable HTTP ve eski SSE) aracılığıyla pano geçmişinizi yapay zeka asistanlarına (Claude vb.) açın.
- **🧩 Eklenti Sistemi**: Özel betikler ve işlem eklentileriyle pano sağ tık menüsünü genişletin. [Eklenti kılavuzuna](doc/plugins/README.md) bakın.
- **⌨️ Komut Satırı**: Terminalden ve betiklerden geçmişinizi kopyalayın, yapıştırın, arayın, canlı izleyin, cihaz eşleştirin ve headless arka plan servisi çalıştırın. [CLI kılavuzuna](doc/en/CLI.md) bakın.

## 🏗 Geliştirmeye Başlama

Rust `1.89+` gerektirir ([rustup](https://rustup.rs/) önerilir).

1. Depoyu klonlayın

   ```bash
   git clone https://github.com/CrossPaste/crosspaste-desktop.git
   cd crosspaste-desktop
   ```

2. Ortak Rust çekirdeğini ve CLI'yi derleyin, test edin ve kontrol edin

   ```bash
   cargo build
   cargo test
   cargo clippy --all-targets
   ```

3. Platformunuzun yerel masaüstü arayüzünü (veya headless servisini) derleyip çalıştırın

   - **macOS** (SwiftUI + AppKit): `./apps/macos/scripts/build.sh debug` — [apps/macos/README.md](apps/macos/README.md)
   - **Windows** (C# + WinUI 3): `pwsh apps/windows/scripts/build.ps1` — [apps/windows/README.md](apps/windows/README.md)
   - **Linux** (GTK4): `./apps/linux/scripts/build.sh debug` — [apps/linux/README.md](apps/linux/README.md)
   - **Headless servis ve CLI** (debug derlemeleri izole `.dev-data/` dizinini kullanır):
     ```bash
     cargo run -p crosspaste-cli -- --headless
     cargo run -p crosspaste-cli -- status
     ```

Mimari ayrıntılar, sürüm yayınlama süreci ve değişiklik günlüğü için [docs/REWRITE.md](docs/REWRITE.md), [docs/release.md](docs/release.md), [docs/LICENSING.md](docs/LICENSING.md) ve [CHANGELOG.md](CHANGELOG.md) belgelerine bakın. Ayrıca teknik [blog yazılarımızı](https://crosspaste.com/en/blog/introduction) da okuyabilirsiniz.

## 🗺️ Yol Haritası

CrossPaste **v3.0**, OCR, MCP sunucusu, CLI ve eklenti sisteminin yanında yerel Rust masaüstü yeniden yazımını sunar. Sırada üzerinde çalıştıklarımız:

- [ ] **Bulut Pano ve tarayıcı uzantısı senkronizasyonu** — ağlar arası şifreli senkronizasyon ve yenilenmiş masaüstü/uzantı iş birliği
- [ ] **Geçiş sonrası depolama ve yapılandırma iyileştirmeleri** — atomik yapılandırma formatı ve daha geniş web görseli (HEIC/SVG) desteği

Daha fazla ayrıntı için [tam yol haritamıza](doc/en/Roadmap.md) göz atın.

## 🙋 SSS

Derlenmiş bazı [SSS'ler](doc/en/FQA.md) burada yer almaktadır. Başka sorularınız varsa, bize bildirmek için lütfen bir [sorun (issue)](https://github.com/CrossPaste/crosspaste-desktop/issues/new/choose) oluşturun.

## 🤝 Projeyi Destekleyin

- **🌟 Bu depoya yıldız verin**: CrossPaste'i desteklemenin en kolay yoludur ve hiçbir maliyeti yoktur.
- **🪲 Hata bildirin**: Bulduğunuz hataları [sorun takipçisinde](https://github.com/CrossPaste/crosspaste-desktop/issues/new/choose) bildirin.
- **📖 Çevirin**: CrossPaste'in kendi [dilinize](crates/crosspaste-ui-core/i18n) çevrilmesine ve iyileştirilmesine yardımcı olun ([i18n Stil Kılavuzu](doc/en/I18nStyleGuide.md)).
- **📝 Katkıda bulunun**: [Kod](doc/en/Contributing.md), sorunlara yorum yapma ve projeye yardımcı olabilecek her türlü katkı memnuniyetle karşılanır.
- **💖 Sponsor olun**: Devam eden geliştirme ve bakıma yardımcı olmak için [GitHub Sponsors](https://github.com/sponsors/CrossPaste) üzerinden finansal destek sağlayın.

## 📝 Katkıda Bulunanlar
<!-- contributors --><a href="https://github.com/guiyanakuang"><img src="https://wsrv.nl/?url=github.com/guiyanakuang.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="guiyanakuang" /></a>&nbsp;<a href="https://github.com/BiFangKNT"><img src="https://wsrv.nl/?url=github.com/BiFangKNT.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="BiFangKNT" /></a>&nbsp;<a href="https://github.com/haifengwang1987"><img src="https://wsrv.nl/?url=github.com/haifengwang1987.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="haifengwang1987" /></a>&nbsp;<a href="https://github.com/amir1376"><img src="https://wsrv.nl/?url=github.com/amir1376.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="amir1376" /></a>&nbsp;<a href="https://github.com/Blushyes"><img src="https://wsrv.nl/?url=github.com/Blushyes.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Blushyes" /></a>&nbsp;<a href="https://github.com/Burakceliks"><img src="https://wsrv.nl/?url=github.com/Burakceliks.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Burakceliks" /></a>&nbsp;<a href="https://github.com/emmanuel-ferdman"><img src="https://wsrv.nl/?url=github.com/emmanuel-ferdman.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="emmanuel-ferdman" /></a>&nbsp;<a href="https://github.com/Fldicoahkiin"><img src="https://wsrv.nl/?url=github.com/Fldicoahkiin.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Fldicoahkiin" /></a>&nbsp;<a href="https://github.com/mvanhorn"><img src="https://wsrv.nl/?url=github.com/mvanhorn.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="mvanhorn" /></a>&nbsp;<a href="https://github.com/swording-k"><img src="https://wsrv.nl/?url=github.com/swording-k.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="swording-k" /></a>&nbsp;<a href="https://github.com/YuShenLiu06"><img src="https://wsrv.nl/?url=github.com/YuShenLiu06.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="YuShenLiu06" /></a>&nbsp;<a href="https://github.com/sunxiang0918"><img src="https://wsrv.nl/?url=github.com/sunxiang0918.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="sunxiang0918" /></a>&nbsp;<a href="https://github.com/Pandas886"><img src="https://wsrv.nl/?url=github.com/Pandas886.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Pandas886" /></a>&nbsp;<!-- contributors -->

## 💖 Sponsorlar
<!-- sponsors --><a href="https://github.com/liaokaime"><img src="https://wsrv.nl/?url=github.com/liaokaime.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="liaokai" /></a>&nbsp;<a href="https://github.com/jaepil-choi"><img src="https://wsrv.nl/?url=github.com/jaepil-choi.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Jaepil.Choi" /></a>&nbsp;<!-- sponsors -->
