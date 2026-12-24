<div align="center">
   <img src="doc/en/marketing.webp" width="986px" height="518px" alt="پوستر" />
   <h1>CrossPaste: کلیپ‌بورد سراسری بین دستگاه‌ها</h1>
   <p>
      <b>هر چیزی را کپی کنید و روی هر دستگاهی به‌سادگی جای‌گذاری کنید</b>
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
      <a href="README.tr.md">Türkçe</a>
       ·
      <b>فارسی</b>
      <br />
      <a href="https://crosspaste.com/en/" target="_blank">وب‌سایت رسمی</a>
       ·
      <a href="https://deepwiki.com/CrossPaste/crosspaste-desktop" target="_blank">Wiki</a>
       ·
      <a href="https://crosspaste.com/en/download" target="_blank">دانلود</a>
       ·
      <a href="https://crosspaste.com/en/video?from=github" target="_blank">ویدیو</a>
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
> **نسخه [v3.0.0](https://github.com/CrossPaste/crosspaste-desktop/releases/tag/3.0.0.3190) نرم‌افزار CrossPaste Desktop منتشر شد!** بازنویسی‌شده از صفر با هسته مشترک **Rust** و رابط‌های کاربری بومی واقعی در **SwiftUI + AppKit** (macOS)، **WinUI 3** (Windows x64 و ARM64) و **GTK4** (Linux Wayland و X11) — با تا **95% مصرف حافظه کمتر**، **اجرای کمتر از یک ثانیه**، بسته‌های تا **84% کوچک‌تر** و **ارتقای بی‌دردسر درجا** در کانال‌های پشتیبانی‌شده Kotlin 2.x (نسخه‌های قدیمی خودامضای `.appinstaller` ویندوز با حفظ تمام داده‌ها به‌صورت دستی مهاجرت داده می‌شوند).
>
> کدبیس قبلی Kotlin Compose Desktop (**v2.x**، آخرین نسخه `2.3.2`) در شاخه [`archive/kotlin-v2`](https://github.com/CrossPaste/crosspaste-desktop/tree/archive/kotlin-v2) بایگانی شده است.

## 🚀 تازه‌های v3.0 — بازنویسی کامل بومی از صفر

| بخش | v2.x (Kotlin / JVM) | v3.0 (Rust بومی) | بهبود |
| --- | --- | --- | --- |
| **هسته و رابط کاربری** | JVM + Compose Desktop | هسته Rust + **SwiftUI / WinUI 3 / GTK4** | پشتیبانی بومی IME، فوکوس، HiDPI و Wayland |
| **حافظه (macOS)** | ~473 MB بیکار / ~973 MB سنگین | **~22–26 MB** بیکار / **135 → 88 MB** سنگین | **تا ~95% کمتر** (`footprint`) |
| **حافظه (Windows 11)** | ~500 MB پس‌زمینه | **~87 MB** بیکار (Private WS؛ کمتر پس از پنهان‌سازی) | **~83% کمتر** (Task Manager) |
| **حافظه (Linux)** | محیط اجرایی JVM | **~64 MiB** بیکار (`VmRSS`، GNOME Wayland) | بدون سربار JVM |
| **شروع سرد** | ~2.8 s | **~0.12–0.5 s** (Linux / Windows) | **اجرای زیر ۱ ثانیه** |
| **بسته macOS** | ~152–154 MiB / هر معماری | **59.8 MiB** Universal `.dmg` | **~61% کوچک‌تر** (ARM64 + Intel یکجا) |
| **نصب‌کننده Windows** | 158.6 MiB MSIX خودامضا | **70–74 MiB** `.exe` امضاشده با Certum | **~54% کوچک‌تر** + **ARM64** بومی |
| **بسته‌های Linux** | 137–159 MiB (`.deb` / `.rpm`) | **22–29 MiB** (`.deb` / `.rpm`) · 52–54 MiB AppImage | **تا ~84% کوچک‌تر** |

- **⚡ تجربه بومی با اولویت مصرف حافظه**: نوارهای کارت افقی مجازی‌سازی‌شده، کش رسانه LRU با سقف بایت، محدودیت رمزگشایی 2048 px همراه با برش بالای اسکرین‌شات‌های بلند و آزادسازی خودکار حافظه هنگام پنهان‌سازی پنجره‌ها — همراه با IME بومی، ناوبری صفحه‌کلید، کشیدن و رها کردن و Wayland/HiDPI.
- **🔒 پروتکل v4 (TLS 1.3 / mTLS) و اتصال پایدارتر**: TLS 1.3 متقابل روی تک‌پورت (`https://` / `wss://`) با گواهی‌های P-256 برای هر دستگاه، تثبیت اثر انگشت SPKI SHA-256، مهاجرت خودکار گواهی و محافظ ضدکاهش نسخه (سازگار با دستگاه‌های v3)، به علاوه استفاده مجدد معکوس از کانال WebSocket پشت NAT/فایروال نامتقارن و جفت‌سازی دستی با IP یا نام میزبان.
- **📦 توزیع بومی و چندمعماری**: فایل `.dmg` یونیورسال تأییدشده macOS (Sparkle 2)، نصب‌کننده Windows Inno Setup امضاشده با Certum (`x64` و `ARM64`)، بسته چندمعماری Microsoft Store `.msixbundle` (10 زبان)، مخازن امضاشده Linux APT / DNF در کنار بسته‌های مستقل `.AppImage` / `.tar.gz`، و ابزار خط فرمان `crosspaste` و سرویس `--headless` بومی Rust با تکمیل خودکار شل.
- **🔄 ارتقای بی‌دردسر از v2.x (کانال‌های پشتیبانی‌شده)**: ارتقای مستقیم و درجا در macOS (Conveyor → Sparkle 2)، نسخه قابل‌حمل ZIP ویندوز، Microsoft Store و Linux APT/DNF — با حفظ کامل تاریخچه SQLite، فایل `appConfig.json` و دستگاه‌های جفت‌شده بدون نیاز به جفت‌سازی مجدد. نصب‌های قدیمی خودامضای `.appinstaller` (Windows Conveyor) به‌طور خودکار به v3 منتقل نمی‌شوند؛ لطفاً به Microsoft Store، Inno Setup یا نسخه قابل‌حمل ZIP ویندوز مهاجرت کنید (داده‌ها و دستگاه‌های جفت‌شده شما به‌طور خودکار حفظ می‌شوند).

## ✨ ویژگی‌ها

- **🔄 اشتراک‌گذاری آنی**: محتوای کلیپ‌بورد را فوراً و بدون وقفه بین دستگاه‌ها به اشتراک بگذارید.
- **🖥️ تجربه یکپارچه چندسکویی**: رابط کاربری هماهنگ در macOS، ویندوز و لینوکس. بدون نیاز به تغییر عادت‌های کاری.
- **📋 پشتیبانی از انواع غنی**: پشتیبانی از انواع مختلف کلیپ‌بورد: متن، رنگ، نشانی وب (URL)، HTML، RTF، تصویر و فایل.
- **🔒 رمزنگاری سرتاسری**: استفاده از انتقال TLS 1.3 / mTLS (پروتکل v4) با تثبیت SPKI، رمزنگاری نامتقارن و جفت‌سازی PAKE (نسخه ۳) برای محافظت کامل از امنیت داده‌های شما.
- **🌐 فقط شبکه محلی (LAN) و بدون سرور**: ذخیره‌سازی محلی و معماری بدون سرور. کنترل کامل حریم خصوصی در دستان شماست.
- **🧹 مدیریت هوشمند فضا**: آمار مصرف فضا، پاک‌سازی خودکار، انتقال ایمن مسیر ذخیره‌سازی و درون‌ریزی/برون‌بری.
- **🔍 OCR داخلی**: استخراج متن از تصاویر به‌صورت محلی — بدون هیچ تماس شبکه‌ای؛ اسکرین‌شات‌های شما هرگز از دستگاه خارج نمی‌شوند.
- **🤖 سرور MCP**: تاریخچه کلیپ‌بورد خود را از طریق Model Context Protocol (با پشتیبانی Streamable HTTP و SSE قدیمی) در اختیار دستیارهای هوش مصنوعی قرار دهید.
- **🧩 سیستم افزونه**: منوی کلیک راست کلیپ‌بورد را با اسکریپت‌ها و افزونه‌های فرآیندی سفارشی گسترش دهید. [راهنمای افزونه‌ها](doc/plugins/README.md) را ببینید.
- **⌨️ خط فرمان**: تاریخچه خود را از ترمینال و اسکریپت‌ها کپی، جای‌گذاری، جستجو، پایش زنده و جفت‌سازی کنید یا سرویس headless اجرا نمایید. [راهنمای CLI](doc/en/CLI.md) را ببینید.

## 🏗 شروع توسعه

به Rust نسخه `1.89+` نیاز است (نصب از طریق [rustup](https://rustup.rs/)).

1. کلون کردن مخزن

   ```bash
   git clone https://github.com/CrossPaste/crosspaste-desktop.git
   cd crosspaste-desktop
   ```

2. ساخت، آزمایش و بررسی هسته مشترک Rust و CLI

   ```bash
   cargo build
   cargo test
   cargo clippy --all-targets
   ```

3. ساخت و اجرای پوسته بومی سیستم‌عامل خود (یا سرویس headless)

   - **macOS** (SwiftUI + AppKit): `./apps/macos/scripts/build.sh debug` — ببینید: [apps/macos/README.md](apps/macos/README.md)
   - **Windows** (C# + WinUI 3): `pwsh apps/windows/scripts/build.ps1` — ببینید: [apps/windows/README.md](apps/windows/README.md)
   - **Linux** (GTK4): `./apps/linux/scripts/build.sh debug` — ببینید: [apps/linux/README.md](apps/linux/README.md)
   - **سرویس Headless و CLI** (بیلدهای debug از مسیر ایزوله `.dev-data/` استفاده می‌کنند):
     ```bash
     cargo run -p crosspaste-cli -- --headless
     cargo run -p crosspaste-cli -- status
     ```

برای جزئیات معماری، فرآیند انتشار و تاریخچه تغییرات، [docs/REWRITE.md](docs/REWRITE.md)، [docs/release.md](docs/release.md)، [docs/LICENSING.md](docs/LICENSING.md) و [CHANGELOG.md](CHANGELOG.md) را مطالعه کنید. مجموعه [مقالات فنی](https://crosspaste.com/en/blog/introduction) نیز در وبلاگ ما منتشر می‌شود.

## 🗺️ نقشه راه

نسخه **v3.0** بازنویسی بومی دسکتاپ با Rust را در کنار OCR، سرور MCP، خط فرمان و سیستم افزونه ارائه می‌دهد. برنامه‌های بعدی ما:

- [ ] **کلیپ‌بورد ابری و همگام‌سازی افزونه مرورگر** — همگام‌سازی رمزنگاری‌شده بین شبکه‌ها و همکاری جدید دسکتاپ و افزونه
- [ ] **بهبودهای ذخیره‌سازی و پیکربندی پس از مهاجرت** — قالب اتمیک ذخیره تنظیمات و حفظ گسترده‌تر فرمت‌های تصویر وب (HEIC/SVG)

برای جزئیات بیشتر [نقشه راه کامل](doc/en/Roadmap.md) ما را بررسی کنید.

## 🙋 پرسش‌های متداول (FAQ)

برخی از [پرسش‌های متداول](doc/en/FQA.md) در اینجا گردآوری شده‌اند. اگر سؤال دیگری دارید، لطفاً یک [issue](https://github.com/CrossPaste/crosspaste-desktop/issues/new/choose) ایجاد کنید تا ما را در جریان بگذارید.

## 🤝 حمایت از پروژه

- **🌟 به این مخزن ستاره بدهید**: ساده‌ترین و رایگان‌ترین راه برای حمایت از CrossPaste است.
- **🪲 گزارش اشکال**: هرگونه خطایی که پیدا کردید در [ردیاب خطاها](https://github.com/CrossPaste/crosspaste-desktop/issues/new/choose) گزارش دهید.
- **📖 ترجمه**: در ترجمه و بهبود CrossPaste به [زبان](crates/crosspaste-ui-core/i18n) خود کمک کنید ([راهنمای سبک i18n](doc/en/I18nStyleGuide.md)).
- **📝 مشارکت**: [ارسال کد](doc/en/Contributing.md)، نظر دادن در issueها و هرگونه مشارکتی که به پروژه کمک کند با آغوش باز پذیرفته می‌شود.
- **💖 حمایت مالی**: برای کمک به توسعه و نگهداری مداوم پروژه، از طریق [GitHub Sponsors](https://github.com/sponsors/CrossPaste) حمایت مالی کنید.

## 📝 مشارکت‌کنندگان
<!-- contributors --><a href="https://github.com/guiyanakuang"><img src="https://wsrv.nl/?url=github.com/guiyanakuang.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="guiyanakuang" /></a>&nbsp;<a href="https://github.com/BiFangKNT"><img src="https://wsrv.nl/?url=github.com/BiFangKNT.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="BiFangKNT" /></a>&nbsp;<a href="https://github.com/haifengwang1987"><img src="https://wsrv.nl/?url=github.com/haifengwang1987.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="haifengwang1987" /></a>&nbsp;<a href="https://github.com/amir1376"><img src="https://wsrv.nl/?url=github.com/amir1376.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="amir1376" /></a>&nbsp;<a href="https://github.com/Blushyes"><img src="https://wsrv.nl/?url=github.com/Blushyes.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Blushyes" /></a>&nbsp;<a href="https://github.com/Burakceliks"><img src="https://wsrv.nl/?url=github.com/Burakceliks.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Burakceliks" /></a>&nbsp;<a href="https://github.com/emmanuel-ferdman"><img src="https://wsrv.nl/?url=github.com/emmanuel-ferdman.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="emmanuel-ferdman" /></a>&nbsp;<a href="https://github.com/Fldicoahkiin"><img src="https://wsrv.nl/?url=github.com/Fldicoahkiin.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Fldicoahkiin" /></a>&nbsp;<a href="https://github.com/mvanhorn"><img src="https://wsrv.nl/?url=github.com/mvanhorn.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="mvanhorn" /></a>&nbsp;<a href="https://github.com/swording-k"><img src="https://wsrv.nl/?url=github.com/swording-k.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="swording-k" /></a>&nbsp;<a href="https://github.com/YuShenLiu06"><img src="https://wsrv.nl/?url=github.com/YuShenLiu06.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="YuShenLiu06" /></a>&nbsp;<a href="https://github.com/sunxiang0918"><img src="https://wsrv.nl/?url=github.com/sunxiang0918.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="sunxiang0918" /></a>&nbsp;<a href="https://github.com/Pandas886"><img src="https://wsrv.nl/?url=github.com/Pandas886.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Pandas886" /></a>&nbsp;<!-- contributors -->

## 💖 حامیان مالی
<!-- sponsors --><a href="https://github.com/liaokaime"><img src="https://wsrv.nl/?url=github.com/liaokaime.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="liaokai" /></a>&nbsp;<a href="https://github.com/jaepil-choi"><img src="https://wsrv.nl/?url=github.com/jaepil-choi.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Jaepil.Choi" /></a>&nbsp;<!-- sponsors -->
