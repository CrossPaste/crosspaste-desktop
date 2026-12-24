<div align="center">
   <img src="doc/en/marketing.webp" width="986px" height="518px" alt="affiche" />
   <h1>CrossPaste : Presse-papiers universel entre appareils</h1>
   <p>
      <b>Copiez n'importe quoi et collez-le sur n'importe quel appareil, en toute fluidité</b>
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
      <b>Français</b>
       ·
      <a href="README.pt.md">Português</a>
       ·
      <a href="README.tr.md">Türkçe</a>
       ·
      <a href="README.fa.md">فارسی</a>
      <br />
      <a href="https://crosspaste.com/en/" target="_blank">Site officiel</a>
       ·
      <a href="https://deepwiki.com/CrossPaste/crosspaste-desktop" target="_blank">Wiki</a>
       ·
      <a href="https://crosspaste.com/en/download" target="_blank">Télécharger</a>
       ·
      <a href="https://crosspaste.com/en/video?from=github" target="_blank">Vidéo</a>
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
> **CrossPaste Desktop [v3.0.0](https://github.com/CrossPaste/crosspaste-desktop/releases/tag/3.0.0.3190) est disponible !** Réécrit de zéro avec un noyau **Rust** partagé et de vraies interfaces natives — **SwiftUI + AppKit** (macOS), **WinUI 3** (Windows x64 & ARM64) et **GTK4** (Linux Wayland & X11) — offrant jusqu'à **95% de mémoire en moins**, un **démarrage inférieur à la seconde**, des paquets jusqu'à **84% plus légers** et des **mises à niveau sur place fluides** sur les canaux Kotlin 2.x pris en charge (les anciennes installations Windows `.appinstaller` auto-signées se migrent manuellement en conservant toutes vos données).
>
> L'ancienne base de code Kotlin Compose Desktop (**v2.x**, dernière version `2.3.2`) est archivée sur la branche [`archive/kotlin-v2`](https://github.com/CrossPaste/crosspaste-desktop/tree/archive/kotlin-v2).

## 🚀 Nouveautés de la v3.0 — Réécrit en natif de fond en comble

| | v2.x (Kotlin / JVM) | v3.0 (Rust natif) | Amélioration |
| --- | --- | --- | --- |
| **Noyau & UI** | JVM + Compose Desktop | Noyau Rust + **SwiftUI / WinUI 3 / GTK4** | IME, focus, HiDPI & Wayland natifs |
| **Mémoire (macOS)** | ~473 MB au repos / ~973 MB chargé | **~22–26 MB** au repos / **135 → 88 MB** chargé | **Jusqu'à ~95% en moins** (`footprint`) |
| **Mémoire (Windows 11)** | ~500 MB en arrière-plan | **~87 MB** au repos (Private WS ; moins après masquage) | **~83% en moins** (Gestionnaire des tâches) |
| **Mémoire (Linux)** | Runtime JVM | **~64 MiB** au repos (`VmRSS`, GNOME Wayland) | Zéro surcoût JVM |
| **Démarrage à froid** | ~2.8 s | **~0.12–0.5 s** (Linux / Windows) | **Lancement en moins d'une seconde** |
| **Paquet macOS** | ~152–154 MiB / arch. | **59.8 MiB** `.dmg` universel | **~61% plus léger** (ARM64 + Intel) |
| **Installateur Windows** | 158.6 MiB MSIX auto-signé | **70–74 MiB** `.exe` signé Certum | **~54% plus léger** + **ARM64** natif |
| **Paquets Linux** | 137–159 MiB (`.deb` / `.rpm`) | **22–29 MiB** (`.deb` / `.rpm`) · 52–54 MiB AppImage | **Jusqu'à ~84% plus légers** |

- **⚡ Expérience native économe en mémoire** : Listes horizontales virtualisées, caches médias LRU limités en octets, plafond de décodage à 2048 px avec recadrage supérieur des captures longues et libération automatique de la mémoire au masquage des fenêtres — avec IME, navigation clavier, glisser-déposer et Wayland/HiDPI natifs.
- **🔒 Protocol v4 (TLS 1.3 / mTLS) & connectivité renforcée** : TLS 1.3 mutuel sur port unique (`https://` / `wss://`) avec certificats P-256 par appareil, pinning SPKI SHA-256, migration automatique et verrou anti-rétrogradation (compatible v3), plus réutilisation inversée du canal WebSocket derrière NAT/pare-feu asymétriques et appairage manuel par IP ou nom d'hôte.
- **📦 Distribution native & multi-architectures** : `.dmg` universel macOS notarié (Sparkle 2), installeur Windows Inno Setup signé Certum (`x64` & `ARM64`), `.msixbundle` Microsoft Store multi-arch (10 langues), dépôts Linux APT / DNF signés ainsi que des téléchargements autonomes `.AppImage` / `.tar.gz`, et CLI `crosspaste` + démon `--headless` natifs en Rust avec complétions shell.
- **🔄 Mise à niveau fluide depuis la v2.x (canaux pris en charge)** : Mise à niveau directe sur macOS (Conveyor → Sparkle 2), Windows Portable ZIP, Microsoft Store et Linux APT/DNF — l'historique SQLite, `appConfig.json` et les appareils appairés sont conservés sans ré-appairage. Les anciennes installations Windows Conveyor `.appinstaller` auto-signées ne sont pas prises en charge en mise à niveau automatique ; migrez vers Microsoft Store, Inno Setup ou Windows Portable ZIP (vos données et appareils appairés sont conservés automatiquement).

## ✨ Fonctionnalités

- **🔄 Partage en temps réel** : Partagez instantanément et de manière transparente le contenu du presse-papiers entre vos appareils.
- **🖥️ Multiplateforme unifié** : Interface cohérente sur macOS, Windows et Linux. Inutile de changer vos habitudes.
- **📋 Prise en charge de types riches** : Gère de nombreux types de contenu : texte, couleur, URL, HTML, RTF, image, fichier.
- **🔒 Chiffrement de bout en bout** : Utilise le transport TLS 1.3 / mTLS (Protocol v4) avec pinning SPKI, le chiffrement asymétrique et l'appairage PAKE (v3) pour protéger intégralement vos données.
- **🌐 Réseau local uniquement et sans serveur** : Stockage local, architecture sans serveur. La protection de votre vie privée reste entre vos mains.
- **🧹 Gestion intelligente de l'espace** : Statistiques d'utilisation, nettoyage automatique, migration sécurisée du stockage et import/export.
- **🔍 OCR intégré** : Extrayez du texte à partir d'images localement — aucun appel réseau, vos captures d'écran ne quittent jamais l'appareil.
- **🤖 Serveur MCP** : Exposez l'historique de votre presse-papiers aux assistants IA (Claude, etc.) via le Model Context Protocol (Streamable HTTP et SSE hérité).
- **🧩 Système de plugins** : Étendez le menu contextuel du presse-papiers avec des scripts personnalisés et plugins de processus. Consultez le [guide des plugins](doc/plugins/README.md).
- **⌨️ Ligne de commande** : Copiez, collez, recherchez, surveillez en direct, appairez des appareils et exécutez un démon headless depuis le terminal. Consultez le [guide CLI](doc/en/CLI.md).

## 🏗 Démarrer le développement

Nécessite Rust `1.89+` (via [rustup](https://rustup.rs/)).

1. Cloner le dépôt

   ```bash
   git clone https://github.com/CrossPaste/crosspaste-desktop.git
   cd crosspaste-desktop
   ```

2. Compiler, tester et vérifier le noyau Rust partagé et la CLI

   ```bash
   cargo build
   cargo test
   cargo clippy --all-targets
   ```

3. Compiler et lancer l'interface native de votre plateforme (ou le démon headless)

   - **macOS** (SwiftUI + AppKit) : `./apps/macos/scripts/build.sh debug` — voir [apps/macos/README.md](apps/macos/README.md)
   - **Windows** (C# + WinUI 3) : `pwsh apps/windows/scripts/build.ps1` — voir [apps/windows/README.md](apps/windows/README.md)
   - **Linux** (GTK4) : `./apps/linux/scripts/build.sh debug` — voir [apps/linux/README.md](apps/linux/README.md)
   - **Démon headless & CLI** (les builds debug utilisent un répertoire `.dev-data/` isolé) :
     ```bash
     cargo run -p crosspaste-cli -- --headless
     cargo run -p crosspaste-cli -- status
     ```

Pour les détails d'architecture, la procédure de publication et le journal des versions, consultez [docs/REWRITE.md](docs/REWRITE.md), [docs/release.md](docs/release.md), [docs/LICENSING.md](docs/LICENSING.md) et [CHANGELOG.md](CHANGELOG.md). Une série d'[articles techniques](https://crosspaste.com/en/blog/introduction) est également disponible sur notre blog.

## 🗺️ Feuille de route

CrossPaste **v3.0** apporte la réécriture native en Rust aux côtés de l'OCR, du serveur MCP, de la CLI et du système de plugins. Voici nos prochaines étapes :

- [ ] **Presse-papiers cloud et synchronisation de l'extension navigateur** — synchronisation chiffrée inter-réseaux et nouvelle coopération bureau/extension
- [ ] **Améliorations post-migration du stockage et de la configuration** — format de configuration atomique et conservation étendue des images web (HEIC/SVG)

Consultez notre [feuille de route complète](doc/en/Roadmap.md) pour plus de détails.

## 🙋 FAQ

Voici quelques [questions fréquentes](doc/en/FQA.md) déjà recensées. Si vous avez d'autres questions, n'hésitez pas à ouvrir une [issue](https://github.com/CrossPaste/crosspaste-desktop/issues/new/choose) pour nous en informer.

## 🤝 Soutenir le projet

- **🌟 Ajoutez une étoile à ce dépôt** : Le moyen le plus simple et gratuit de soutenir CrossPaste.
- **🪲 Signalez des bugs** : Signalez tout problème rencontré sur le [suivi des issues](https://github.com/CrossPaste/crosspaste-desktop/issues/new/choose).
- **📖 Traduisez** : Aidez à traduire et améliorer CrossPaste dans votre [langue](crates/crosspaste-ui-core/i18n) (voir le [guide de style i18n](doc/en/I18nStyleGuide.md)).
- **📝 Contribuez** : [Code](doc/en/Contributing.md), commentaires sur les issues et toute contribution utile au projet sont les bienvenus.
- **💖 Devenez sponsor** : Soutenez financièrement le développement et la maintenance continus via [GitHub Sponsors](https://github.com/sponsors/CrossPaste).

## 📝 Contributeurs
<!-- contributors --><a href="https://github.com/guiyanakuang"><img src="https://wsrv.nl/?url=github.com/guiyanakuang.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="guiyanakuang" /></a>&nbsp;<a href="https://github.com/BiFangKNT"><img src="https://wsrv.nl/?url=github.com/BiFangKNT.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="BiFangKNT" /></a>&nbsp;<a href="https://github.com/haifengwang1987"><img src="https://wsrv.nl/?url=github.com/haifengwang1987.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="haifengwang1987" /></a>&nbsp;<a href="https://github.com/amir1376"><img src="https://wsrv.nl/?url=github.com/amir1376.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="amir1376" /></a>&nbsp;<a href="https://github.com/Blushyes"><img src="https://wsrv.nl/?url=github.com/Blushyes.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Blushyes" /></a>&nbsp;<a href="https://github.com/Burakceliks"><img src="https://wsrv.nl/?url=github.com/Burakceliks.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Burakceliks" /></a>&nbsp;<a href="https://github.com/emmanuel-ferdman"><img src="https://wsrv.nl/?url=github.com/emmanuel-ferdman.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="emmanuel-ferdman" /></a>&nbsp;<a href="https://github.com/Fldicoahkiin"><img src="https://wsrv.nl/?url=github.com/Fldicoahkiin.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Fldicoahkiin" /></a>&nbsp;<a href="https://github.com/mvanhorn"><img src="https://wsrv.nl/?url=github.com/mvanhorn.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="mvanhorn" /></a>&nbsp;<a href="https://github.com/swording-k"><img src="https://wsrv.nl/?url=github.com/swording-k.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="swording-k" /></a>&nbsp;<a href="https://github.com/YuShenLiu06"><img src="https://wsrv.nl/?url=github.com/YuShenLiu06.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="YuShenLiu06" /></a>&nbsp;<a href="https://github.com/sunxiang0918"><img src="https://wsrv.nl/?url=github.com/sunxiang0918.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="sunxiang0918" /></a>&nbsp;<a href="https://github.com/Pandas886"><img src="https://wsrv.nl/?url=github.com/Pandas886.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Pandas886" /></a>&nbsp;<!-- contributors -->

## 💖 Sponsors
<!-- sponsors --><a href="https://github.com/liaokaime"><img src="https://wsrv.nl/?url=github.com/liaokaime.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="liaokai" /></a>&nbsp;<a href="https://github.com/jaepil-choi"><img src="https://wsrv.nl/?url=github.com/jaepil-choi.png&w=120&h=120&fit=cover&mask=circle&output=png" width="60" height="60" alt="Jaepil.Choi" /></a>&nbsp;<!-- sponsors -->
