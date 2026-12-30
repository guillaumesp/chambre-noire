# Chambre noire

Éditeur de photos RAW et DNG, écrit en Rust, pour Windows, Linux et Mac. L'interface est en français.

*A RAW and DNG photo editor written in Rust. The interface is in French; code and comments are in English.*

> Projet personnel en développement. Gardez des sauvegardes de vos photos et de votre bibliothèque.

## Ce que fait le logiciel
- **Édition** : lumière, courbe, couleur, détails, corrections optiques, recadrage et masques, avec annulation.
- **Masques** : sujet et ciel trouvés automatiquement, pinceau, radial et linéaire. Un masque peut réunir plusieurs formes, ajoutées ou retirées.
- **Copier et coller les réglages** : d'une photo à une autre, ou sur toutes les photos choisies dans la bibliothèque, avec annulation en une fois.
- **Bibliothèque** : grille, photo en grand, notes, drapeaux, tags, filtres, tri, collections et groupes de collections imbriqués.
- **Retouches sans toucher aux photos** : aucune fonction ne modifie, ne déplace ou ne supprime une photo originale. Les retouches sont enregistrées dans la bibliothèque (SQLite) ou, au choix, dans un fichier `.cn.json` à côté de chaque photo.
- **Mise à niveau sûre** : l'ancienne bibliothèque est copiée avant chaque changement de format et peut être reprise depuis les Préférences.
- **Presets** : import de presets Lightroom `.xmp`. Ce qui n'a pas d'équivalent est signalé.
- **Export** : JPEG, TIFF, PNG et DNG modifiable.
- **Carte graphique** : rendu par GPU, avec repli sur le processeur.
- **Assistant (facultatif)** : un serveur MCP local permet à Claude de proposer des réglages. Il est désactivé au départ et se règle dans Préférences > « Claude (MCP) ». Selon vos choix, il transmet au client MCP des réglages, des mesures et des aperçus de vos photos.

## État
- Mis au point surtout avec des fichiers ARW de Sony A7 IV et A7 V. Les autres appareils dépendent de [`rawler`](https://crates.io/crates/rawler) et sont peu ou pas essayés.
- Utilisé sous Windows 11 ARM64. Les programmes pour Windows x64 et Linux sont construits à chaque version, mais très peu essayés.
- La version Mac est construite et testée sur les machines de GitHub, mais **non essayée sur un vrai Mac**.
- Les échanges XMP et DNG n'ont pas été vérifiés dans Lightroom.

## Installer
Les programmes sont sur la [page des versions](https://github.com/guillaumesp/chambre-noire/releases) :

| Ordinateur | Fichier |
|---|---|
| Windows, processeur Intel ou AMD | `windows-x64.zip` |
| Windows, processeur ARM | `windows-arm64.zip` |
| Linux, Intel ou AMD (glibc 2.31 ou plus récente) | `linux-x64.zip` |
| Linux, ARM 64 bits (glibc 2.31 ou plus récente) | `linux-arm64.zip` |
| Mac à puce Apple, macOS 12 ou plus récent (non essayée sur un vrai Mac) | `macos-arm64.zip` |

Sous Windows et Linux :

1. Décompressez tout le fichier dans un dossier à vous, par exemple `Chambre noire` dans vos documents. Gardez les trois programmes ensemble.
2. Lancez `chambre-noire`.

Les programmes n'ont pas de certificat Windows : au premier lancement, Windows peut afficher un avertissement sur un éditeur inconnu.

### Sur Mac
Les Mac à processeur Intel ne sont pas pris en charge.

1. Décompressez le fichier et placez `Chambre noire` dans le dossier Applications avant de l'ouvrir.
2. Ouvrez-la. L'application n'est pas signée par un compte Apple payant : macOS refuse ce premier lancement. Fermez le message sans la mettre à la corbeille.
3. Dans Réglages > Confidentialité et sécurité, cliquez sur « Ouvrir quand même », puis confirmez.

macOS demande ensuite votre accord quand l'application lit pour la première fois le Bureau, les Documents, les Téléchargements, une carte mémoire ou un disque externe.

## Mises à jour
Au démarrage, une fois par jour au plus, l'application demande à GitHub quelle est la dernière version publiée. Rien n'est téléchargé ni installé sans votre clic sur « Installer et redémarrer ».

- **Ce qui est envoyé** : la demande de deux petits fichiers, sous le nom `chambre-noire`. Ni photo, ni réglage, ni identifiant, ni version utilisée. Comme pour tout téléchargement, GitHub voit votre adresse Internet.
- **La désactiver** : Préférences > « Mises à jour » > décocher « Chercher une nouvelle version au démarrage ». Aucune demande ne part plus, sauf si vous cliquez sur « Vérifier maintenant ».
- **Contrôle** : l'annonce est signée par l'auteur et contient l'empreinte des programmes. Un fichier modifié, incomplet ou plus ancien est refusé.
- **Pendant l'installation** : les autres programmes de Chambre noire doivent être fermés, y compris Claude s'il utilise l'outil MCP. Les trois programmes sont remplacés ensemble et les précédents gardés dans `version-precedente`.
- **Revenir en arrière** : si la nouvelle version ne démarre pas, la précédente revient d'elle-même. Vous pouvez aussi la reprendre dans Préférences > « Mises à jour » > « Revenir à la version… ». Si elle ne sait pas lire la bibliothèque actuelle, celle d'avant la mise à jour revient avec elle, et l'actuelle est mise de côté.

**Sur Mac**, l'application annonce la nouvelle version et ouvre la page des versions, mais ne s'installe pas elle-même : téléchargez le fichier, quittez Chambre noire, puis remplacez-la dans le dossier Applications. macOS peut demander à nouveau de l'autoriser. Votre bibliothèque est rangée ailleurs et n'est pas touchée par ce remplacement.

L'installation automatique demande un dossier où l'application peut écrire. Ailleurs, ou si vous avez compilé le programme, elle indique seulement la page des versions.

## Masques automatiques
Au premier usage de « Sujet » ou de « Ciel », l'application propose de télécharger un modèle (179 et 237 Mo) depuis GitHub ou Hugging Face. Rien n'est téléchargé sans votre accord. La recherche se fait ensuite sur votre ordinateur : vos photos ne sont pas envoyées.

## Compiler
Il faut Rust 1.95 et, sous Windows, les outils de compilation C++ de Visual Studio ; sur Mac, ceux de Xcode (`xcode-select --install`). `packaging/macos/bundle.sh` fait ensuite l'application Mac.

```
cargo run --release
```

Pour essayer sans toucher à votre bibliothèque habituelle, donnez un autre dossier de données :

```
cargo run --release -- --data-dir DOSSIER
```

| Programme | Rôle |
|---|---|
| `chambre-noire` | l'application |
| `chambre-noire-cli` | export et réglages en ligne de commande |
| `chambre-noire-mcp` | serveur MCP, lancé par Claude |

## Tests
```
cargo test
```

Les essais sur de vraies photos sont sautés si leurs chemins ne sont pas donnés : `CN_ARW` (un fichier ARW), `CN_TEST_RAW` (un dossier) et `CHAMBRE_NOIRE_RAW` (une liste de fichiers).
Sur un PC qui a peu de mémoire, lancez les suites une par une, par exemple `cargo test --test library`.

## Licence
[GPL-3.0](LICENSE). Les bibliothèques utilisées gardent leur propre licence. Le décodage des RAW vient de `rawler` (LGPL-2.1).

Lightroom et Adobe sont des marques d'Adobe, Claude est une marque d'Anthropic. Ce projet n'est lié à aucune de ces sociétés.
