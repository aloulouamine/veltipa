<div align="center">

<img src="assets/icon-1024.png" alt="" width="128">

# Veltipa

**L'historique du presse-papiers pour Mac qui ne garde jamais vos mots de passe en clair.**

Tout ce que vous copiez — textes, captures, fichiers — à portée de **⌘⇧Z**, collé là où vous en étiez.
Natif, rapide, chiffré, et rien ne quitte votre Mac.

[![Build & captures macOS](https://github.com/aloulouamine/veltipa/actions/workflows/screenshots.yml/badge.svg)](https://github.com/aloulouamine/veltipa/actions/workflows/screenshots.yml)
[![Dernière version](https://img.shields.io/github/v/release/aloulouamine/veltipa?label=t%C3%A9l%C3%A9charger&color=6e5bf5)](https://github.com/aloulouamine/veltipa/releases/latest)
![macOS 13+](https://img.shields.io/badge/macOS-13%2B-black?logo=apple)
![Rust](https://img.shields.io/badge/Rust-egui-orange?logo=rust)
![11 langues](https://img.shields.io/badge/langues-11-6e5bf5)

<img src="docs/screenshots/hero.png" alt="Veltipa en thème clair et sombre : historique avec textes en plusieurs langues, fichier, image et lien" width="820">

</div>

## Mise à jour depuis CopyQ-rs

L'application s'appelle désormais **Veltipa**. Quittez l'ancienne application CopyQ-rs avant de lancer Veltipa. Votre historique, vos réglages, vos images et votre clé de chiffrement sont conservés à leur emplacement existant. macOS peut demander à nouveau l'autorisation **Accessibilité** ; réactivez également l'ouverture de session dans les réglages de Veltipa si vous l'utilisiez.

## Pourquoi Veltipa

- **⌘⇧Z, Entrée, c'est collé.** L'historique s'ouvre au-dessus de n'importe quelle app ; l'élément choisi est collé directement là où vous étiez, sans repasser par ⌘V.
- **Vos secrets restent secrets.** Les copies de 1Password, Bitwarden ou du trousseau sont ignorées. Les mots de passe copiés depuis une extension de navigateur sont repérés automatiquement. Ceux que vous choisissez de garder, comme vos images, sont chiffrés en AES-256 avec une clé rangée dans le trousseau macOS.
- **Tout ce que vous copiez, pas seulement du texte.** Captures d'écran avec vignette et aperçu, fichiers du Finder (vidéos, PDF, dossiers), liens.
- **Retrouvé en une frappe.** Recherche instantanée, sans tenir compte des accents ni de la casse, dans des milliers d'éléments.
- **Les longs textes se reconnaissent d'un coup d'œil.** Un texte qui ne tient pas sur une ligne en montre une deuxième ; s'il en reste, une pastille l'indique : « +10 lignes », ou « texte long » quand c'est une ligne affichée qui est coupée. **⌘Y** ouvre le texte complet sous la liste, pour tout lire avant de coller.
- **Vos modèles, toujours à portée de main.** Créez autant d'onglets nommés que nécessaire, épinglez une copie avec le bouton **+** de sa ligne ou saisissez un **Nouveau texte**. Les textes restent modifiables (bouton crayon) et conservent leurs retours à la ligne.
- **Dans votre langue.** 11 langues, interface entièrement en miroir pour l'arabe, chinois, japonais et coréen avec les polices du système.
- **Léger et discret.** Écrit en Rust : le presse-papiers n'est lu que lorsqu'il change et la base vit dans son propre thread.

### Face à l'historique intégré de macOS

| | Historique de macOS (Spotlight) | Veltipa |
| --- | --- | --- |
| Durée de conservation | 7 jours maximum | Illimitée, ou de 1 jour à 1 an |
| Mots de passe d'extensions de navigateur | Enregistrés comme du texte ordinaire | Repérés, masqués, chiffrés ou ignorés |
| Images sur le disque | — | Chiffrées (AES-256-GCM) |
| Collage direct dans l'app d'origine | — | Oui |
| Limites de taille et de nombre réglables | — | Oui |

## Installation

**[⬇ Télécharger la dernière version (.dmg)](https://github.com/aloulouamine/veltipa/releases/latest)** — macOS 13 Ventura ou plus récent, Mac Apple Silicon et Intel.

Ou avec [Homebrew](https://brew.sh/fr/) :

```bash
brew install --cask aloulouamine/tap/veltipa
```

Pour mettre à jour ensuite : `brew upgrade --cask veltipa`.

1. Avec le `.dmg`, ouvrez-le et glissez **Veltipa** dans **Applications**. Homebrew s'en charge pour vous.
2. Lancez l'app. Tant que les versions ne sont pas notarisées par Apple, macOS bloque le premier lancement : ouvrez **Réglages Système → Confidentialité et sécurité** et cliquez sur **Ouvrir quand même**.
3. Autorisez Veltipa dans **Réglages Système → Confidentialité et sécurité → Accessibilité** pour le collage direct. Sans cette autorisation, l'élément est copié et il reste à faire ⌘V.

Ensuite : copiez quelque chose, appuyez sur **⌘⇧Z**, choisissez avec **↑ ↓** et validez avec **Entrée**.

<details>
<summary>Compiler depuis les sources</summary>

```bash
# Rust requis : https://rustup.rs
cargo build --locked --release
bash ci/make_app.sh target/release/veltipa Veltipa.app   # app signée ad hoc, avec icône
open Veltipa.app
```

Pour essayer sans empaqueter : `cargo run --locked --release`.

</details>

## Raccourcis

| Touches | Action |
| --- | --- |
| **⌘⇧Z** | Ouvrir l'historique près du pointeur, sur l'écran et le bureau actifs, ou le masquer s'il est au premier plan (fonctionne en AZERTY, QWERTZ…) |
| **↑ / ↓** | Se déplacer dans la liste |
| **← / →** | Changer d'onglet, même pendant une recherche (sans boucler ; sens inversé en arabe) |
| **⌥← / ⌥→**, **⌘← / ⌘→** | Déplacer le curseur dans la recherche |
| **Entrée** ou clic | Coller l'élément dans l'app d'origine |
| **⌘Y** | Ouvrir ou fermer sous la liste le texte complet de l'élément sélectionné (ou l'aperçu d'une image) ; il suit la sélection, et un mot de passe y reste masqué |
| **Page préc. / Page suiv.** (**fn↑ / fn↓**) | Faire défiler le texte complet |
| **⌘⌫** | Supprimer l'élément sélectionné ; dans un onglet épinglé, une recherche non vide est seulement effacée, et garder les touches enfoncées ne supprime rien de plus |
| **⌘L** | Marquer ou démarquer un élément comme mot de passe (dans un onglet épinglé, seul un texte peut être marqué) |
| **Échap** | Fermer le texte complet, puis vider la recherche, puis masquer la fenêtre |

### Onglets épinglés

Dans l'éditeur de texte, **Échap** ferme immédiatement un texte inchangé. Si vous avez modifié le texte ou sa protection, l'éditeur reste ouvert : **Enregistrer** conserve les changements et **Annuler** les abandonne.
**Entrée** valide le nom lors de la création ou du renommage d'un onglet ; un nom vide garde le focus avec un message. Dans le texte multiligne, **Entrée** insère toujours un retour à la ligne.

L'onglet **Historique** reçoit toujours les nouvelles copies et garde ses limites habituelles. Épingler copie un élément dans un onglet sans le retirer de l'historique ; un même contenu n'apparaît qu'une fois par onglet, mais peut appartenir à plusieurs onglets. Les onglets et leurs éléments gardent leur ordre d'insertion.

La recherche et les raccourcis de la liste s'appliquent uniquement à l'onglet sélectionné. Changer d'onglet conserve la recherche et remet la sélection en tête. Coller un élément épinglé ne le déplace pas et ne l'ajoute pas à l'historique. La fenêtre retrouve le dernier onglet de la session ; un nouveau lancement commence sur l'historique.

Les éléments épinglés **n'expirent jamais** et sont exclus des limites de taille et de nombre, de **Tout effacer** et de la suppression des mots de passe dans les réglages. Le compteur concerne l'onglet affiché ; **Tout effacer** n'est proposé que dans l'historique. Renommer ou supprimer un onglet se fait sous sa barre ; supprimer demande confirmation et efface ses éléments.

Épingler une image copie son fichier chiffré et sa vignette dans `pinned-images/` avant d'enregistrer l'épingle. L'historique et les onglets nettoient chacun leur propre dossier ; la dernière désépingle supprime la copie épinglée. Un retour à la version 0.5.0 peut nettoyer `images/` sans toucher aux images épinglées.
Au démarrage, les fichiers sans référence sont nettoyés dans chaque dossier seulement si toutes ses références sont lisibles. Un accès au trousseau rétabli permet ainsi de rattraper les suppressions différées.

Les secrets épinglés restent chiffrés, masqués et exclus de la recherche. Si le chiffrement n'est pas disponible, l'enregistrement échoue avec un message explicite. Les éléments épinglés impossibles à déchiffrer sont conservés ; leur nombre est affiché dans l'onglet et dans la confirmation de suppression. Les flèches et les touches de validation/suppression restent dans l'éditeur ou les réglages lorsqu'ils sont ouverts.

Les onglets sont chargés en arrière-plan au démarrage, et la détection des mots de passe déjà enregistrés ne retarde pas la fenêtre. Une demande de clé pour une épingle ou un marquage peut encore faire attendre l'action de l'interface, mais ne garde pas le verrou de l'historique : la surveillance peut continuer à enregistrer les copies. Les réponses anciennes ne remplacent pas des modifications plus récentes.

La surveillance démarre avant l'ouverture de la base : les copies faites pendant une demande du trousseau au lancement rejoignent l'historique une fois celui-ci chargé. Les images copiées pendant une demande de clé attendent en mémoire, compressées, jusqu'à 256 Mo ; au-delà, l'image est ignorée et le journal l'indique.

## Réglages

<div align="center">
<img src="docs/screenshots/reglages.png" alt="Panneau Réglages : onglets Général et Limites" width="820">
</div>

- **Général** : langue, collage automatique, enregistrement des images, ouverture au démarrage, icône du Dock, enregistrement et détection des mots de passe. **Masquer l'icône du Dock** (désactivé par défaut) retire Veltipa du Dock et de ⌘Tab : l'historique s'ouvre avec **⌘⇧Z** ou l'icône de la barre des menus, dont le menu permet aussi de quitter.
- **Limites** : nombre d'éléments (500 par défaut), d'images (50), taille d'un texte (1 000 Ko), taille totale (200 Mo), taille d'une image (50 Mpx), durée de conservation (illimitée par défaut). **Appliquer** indique d'abord combien d'éléments seront supprimés ; **Valeurs par défaut** restaure les réglages d'origine.
- **Pause**, en bas de la fenêtre, arrête l'enregistrement le temps d'une copie sensible.

## 11 langues, y compris de droite à gauche

<div align="center">
<img src="docs/screenshots/langues.png" alt="Interface en japonais, en arabe (en miroir) et en chinois simplifié" width="820">
</div>

Anglais, français, allemand, espagnol, italien, portugais (Brésil), japonais, coréen, chinois simplifié et traditionnel, arabe. Par défaut, la langue de macOS ; modifiable dans **Réglages → Général → Langue**.

En arabe, toute l'interface passe de droite à gauche. Un texte arabe copié s'affiche dans le bon sens quelle que soit la langue choisie, même mêlé de latin ou de chiffres. Les chemins et les dimensions restent lisibles de gauche à droite. Des tests vérifient, avec les vraies polices du Mac, l'ordre des glyphes dans chaque langue.

## Sécurité et confidentialité

- **Aucun accès réseau** : l'historique reste sur votre Mac.
- **Mots de passe ignorés par défaut** : les copies marquées confidentielles ou temporaires (convention [nspasteboard.org](http://nspasteboard.org)) ne sont ni lues ni enregistrées.
- **Détection des mots de passe d'extensions** (Dashlane, 1Password, Bitwarden…, qui copient sans marqueur) : un texte sans espace de 8 à 128 caractères mêlant majuscules, minuscules et chiffres est traité comme un mot de passe. Les éléments déjà enregistrés sont rattrapés au lancement.
- **Chiffrement** : si vous choisissez de garder les mots de passe, ils sont chiffrés en AES-256-GCM, affichés masqués (••••) et exclus de la recherche. Images et vignettes sont chiffrées avec une sous-clé de la même clé, liée à leur nom. La clé de 256 bits vit dans le **trousseau macOS** (service `com.amine.copyq-rs`) ; doublons et suppressions passent par une empreinte HMAC-SHA256.
- **Jamais en clair** : si le trousseau est inaccessible, un nouveau mot de passe reste en mémoire et une image n'est pas gardée. Les données en clair des anciennes versions sont chiffrées au lancement. Si un texte déjà enregistré en clair est recopié comme mot de passe sans accès au trousseau, sa ligne est gardée et un message prévient que du texte en clair reste dans la base.
- Marquer après coup un élément de l'historique exige la clé avant de remplacer sa ligne. Si le trousseau refuse l'accès, l'élément reste inchangé et un message signale l'échec ; de même si l'élément a changé pendant l'attente. Démarquer un élément gardé en mémoire faute de clé l'enregistre comme un texte ordinaire.
- Quand un secret remplace un texte en clair, la base est reconstruite (`VACUUM`, activé explicitement dans Turso), puis son journal est tronqué, une seule fois pour un lot. Un échec n'annule pas l'enregistrement : un message prévient que du texte en clair peut rester, et le nettoyage est retenté aux écritures suivantes et au prochain lancement. Un checkpoint seul ne suffit pas : les pages libres peuvent encore contenir l'ancien texte. Les tests recherchent les anciens octets dans `history.db` et `history.db-wal`, y compris avec des pages libres et des textes sur plusieurs pages. Cela ne purge pas les sauvegardes ni les anciennes copies conservées par le système de fichiers.

## Où sont mes données ?

| Quoi | Où |
| --- | --- |
| Historique et onglets épinglés (base [Turso](https://github.com/tursodatabase/turso)) | `~/Library/Application Support/com.amine.copyq-rs/history.db` |
| Images chiffrées de l'historique (`.png.enc`) | `~/Library/Application Support/com.amine.copyq-rs/images/` |
| Images et vignettes épinglées (chiffrées) | `~/Library/Application Support/com.amine.copyq-rs/pinned-images/` |
| Réglages | `~/Library/Application Support/com.amine.copyq-rs/settings.json` |
| Journal | `~/Library/Logs/veltipa/veltipa.log` |

Les fichiers copiés depuis le Finder sont gardés par leur emplacement, pas copiés ; ils sont signalés « introuvable » s'ils ont été déplacés.

## Feuille de route

- [ ] Exclure certaines applications de l'historique
- [x] Épingler des favoris et des modèles dans des onglets
- [ ] Coller en texte brut
- [ ] Raccourci global configurable
- [x] Mode barre des menus seule (sans icône dans le Dock)

## Développement

```bash
cargo test --locked       # tests unitaires
cargo clippy --locked -- -D warnings
cargo fmt --check
```

Chaque `git push` lance sur un Mac GitHub (macOS 15) : formatage et Clippy, tests unitaires, tests de bout en bout avec le vrai presse-papiers (`ci/e2e.py`), auto-test de l'app empaquetée (`ci/bundle_selftest.sh`) et captures d'écran dans plusieurs langues et thèmes. Résultats sur la branche `ci-results`.

Les dépendances Rust sont figées dans `Cargo.lock` ; les commandes CI utilisent `--locked`. Un [audit de sécurité](docs/dependencies-security.md) bloque les vulnérabilités connues à chaque changement de dépendances et chaque semaine.

**Publier une version** : mettre à jour `version` dans `Cargo.toml` et la racine de `Cargo.lock` (avec `cargo check`), puis lancer **Actions → Release → Run workflow** en cochant *publier* (ou pousser un tag `vX.Y.Z`). Le workflow `release.yml` compile un binaire universel, construit `Veltipa-X.Y.Z.dmg`, le vérifie et publie la release. Avec les secrets `MACOS_CERT_P12`, `MACOS_CERT_PASSWORD`, `APPLE_ID`, `APPLE_TEAM_ID` et `APPLE_APP_PASSWORD`, l'app est signée Developer ID et notarisée.

Les images de ce README sont composées à partir de ces captures : `python3 ci/readme_shots.py <shots> docs/screenshots` (la CI les dépose aussi dans `shots/readme/`).

<details>
<summary>Architecture du code</summary>

| Fichier | Rôle |
|---|---|
| `src/main.rs` | Démarrage, fenêtre eframe |
| `src/history.rs` | Historique en mémoire, recherche, limites, import de l'ancien JSON |
| `src/storage.rs` | Base Turso dans un thread dédié (seul module à faire du SQL) |
| `src/clipboard.rs` | Surveillance du presse-papiers, encodage des images en arrière-plan |
| `src/pasteboard.rs` | Accès NSPasteboard : compteur, types, filtre des mots de passe |
| `src/media.rs` | Images : PNG, vignettes, empreintes, fichiers chiffrés |
| `src/paste.rs` | Collage automatique (app d'origine, ⌘V simulé) |
| `src/crypto.rs` | Chiffrement AES-256-GCM (mots de passe, fichiers) et empreintes HMAC |
| `src/keychain.rs` | Clé de chiffrement dans le trousseau macOS |
| `src/i18n.rs`, `locales/` | Traductions (11 langues), détection de la langue, ordre bidirectionnel |
| `src/settings.rs` | Réglages persistants (`settings.json`) |
| `src/logging.rs` | Journal fichier, gestion des panics, verrous récupérables |
| `src/single_instance.rs` | Instance unique (verrou + socket Unix) |
| `src/login_item.rs` | Ouverture au démarrage (`SMAppService`) |
| `src/app/mod.rs` | Interface egui : état, recherche, pied de page, raccourcis clavier |
| `src/app/row.rs` | Lignes de la liste : aperçu, icône, vignette, actions |
| `src/app/preview.rs` | Texte complet de l'élément sélectionné (⌘Y), mis en page par blocs visibles |
| `src/app/tabs.rs` | Onglets épinglés, navigation gauche/droite, dialogues et éditeur de texte |
| `src/app/settings_panel.rs` | Panneau Réglages (Général, Limites) |
| `src/app/widgets.rs` | Composants (interrupteur, touches, texte bidirectionnel) |
| `src/icons.rs` | Icônes vectorielles |
| `src/theme.rs` | Thème clair / sombre (suit macOS), polices système par écriture |
| `src/hotkey.rs` | Raccourci global ⌘⇧Z |
| `src/keyboard.rs` | Trouve la touche « Z » selon la disposition (AZERTY, QWERTZ…) |
| `src/tray.rs` | Icône et menu de la barre des menus |
| `src/platform.rs` | Afficher/masquer via `NSApplication` sur macOS, placement près du pointeur, icône du Dock |

</details>

---

<sub>Inspiré de [CopyQ](https://hluk.github.io/CopyQ/), le gestionnaire de presse-papiers multiplateforme, sans affiliation avec ce projet. Écrit en Rust avec [egui](https://github.com/emilk/egui).</sub>
