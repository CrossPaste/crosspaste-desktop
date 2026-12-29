# [3.0.1] - 2026-12-29

## 📋 Formats Office/WPS/iWork éditables, filtres et finitions UI
Préserve les formats natifs de Microsoft Office, WPS Office et Apple iWork dans l'historique et la sync afin de coller formes, diapositives et tableaux éditables. Ajoute des interrupteurs d'enregistrement par type avec infobulles, un bouton Effacer pour les raccourcis, le nom de l'appareil sur les cartes d'appairage, un démarrage discret sans fenêtre Recherche et le guide Collage auto macOS 27 / 27.3.

## 🔒 Sécurité, reprise Protocole v4 et synchronisation
Rétablit les pairs Protocole v4 lors d'une rotation TLS si les clés sont conservées (une réinstallation sans clés reste non vérifiée jusqu'au réappairage, sans rétrogradation) et impose justificatifs et chiffrement sur les transferts protégés LAN. Plafonne la lecture du presse-papiers, protège ImageIO/WIC contre bombes de pixels et sauvegardes contre symlinks/ZIP, laisse la sync manuelle primer les filtres et ajoute `crosspaste://pair` et CLI `host[:port]`.

## ⚡ Config atomique, correctifs multiplateformes et MCP étendu
Migre les réglages vers `config.json` v2 et `state.json` v1 atomiques et sépare SQLite en écrivain unique et pool de lecture concurrent. Passe le démarrage Microsoft Store sur MSIX `StartupTask`, corrige les images différées Windows et les courses d'écho Wayland, porte le serveur MCP à 11 outils, passe Windows en NativeAOT signé et prend en charge 10 langues sur le Microsoft Store.

# [3.0.0] - 2026-12-22

## ⚡ Architecture native et performances
CrossPaste Desktop a été reconstruit sur un noyau Rust partagé avec des interfaces natives SwiftUI + AppKit (macOS), WinUI 3 (Windows x64 & ARM64) et GTK4 (Linux Wayland & X11). Listes virtualisées, caches bornés et libération mémoire au repos offrent un démarrage plus rapide, moins de RAM et une gestion native du clavier, de l'IME et du glisser-déposer — 100 % compatible avec l'historique, les réglages et les appareils 2.x.

## 🔒 Protocole de sync v4 (TLS 1.3 / mTLS) et sécurité
Ajout de l'authentification mutuelle TLS 1.3 sur un seul port avec épinglage SPKI et migration auto des appareils appairés, compatible avec v3 (repli HTTP si TLS bloque et dégradation gracieuse en cas d'échec). Réutilise les WebSockets pour la sync inverse, ajoute l'appairage par nom d'hôte, corrige le PIN à 6 chiffres sous Windows et renforce l'analyse HTML/RTF/UTF-8, les contrôles d'URL/chemins et l'arrêt.

## 🔔 Centre de notifications, interface et extensions
En-têtes et barres de titre repensés sur les trois plateformes (icônes macOS recadrées), règles unifiées d'ouverture d'URL/fichiers, option d'animation de recherche et Centre de notifications persistant. Inclut statistiques de stockage, nettoyage auto, migration sûre, import/export 2.x, proxy HTTP/SOCKS, priorité OCR, MCP Streamable HTTP, builds ThinLTO et la CLI native `crosspaste`.
