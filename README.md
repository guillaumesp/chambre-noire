# Chambre noire

Éditeur de photos RAW et DNG, écrit en Rust, pour Windows et Linux. L'interface est en français.

*A RAW and DNG photo editor written in Rust. The interface is in French; code and comments are in English.*

> Projet personnel en développement. Gardez des sauvegardes de vos photos et de votre bibliothèque.

## Ce que fait le logiciel
- **Édition** : lumière, courbe, couleur, détails, corrections optiques, recadrage et masques, avec annulation.
- **Bibliothèque** : grille, photo en grand, notes, drapeaux, tags, filtres, tri, collections et groupes de collections imbriqués.
- **Retouches sans toucher aux photos** : aucune fonction ne modifie, ne déplace ou ne supprime une photo originale. Les retouches sont enregistrées dans la bibliothèque (SQLite) ou, au choix, dans un fichier `.cn.json` à côté de chaque photo.
- **Mise à niveau sûre** : l'ancienne bibliothèque est copiée avant chaque changement de format et peut être reprise depuis les Préférences.
- **Presets** : import de presets Lightroom `.xmp`. Ce qui n'a pas d'équivalent est signalé.
- **Export** : JPEG, TIFF, PNG et DNG modifiable.
- **Carte graphique** : rendu par GPU, avec repli sur le processeur.
- **Assistant (facultatif)** : un serveur MCP local permet à Claude de proposer des réglages. Il est désactivé au départ et se règle dans Préférences > « Claude (MCP) ». Selon vos choix, il transmet au client MCP des réglages, des mesures et des aperçus de vos photos.

## État
- Mis au point surtout avec des fichiers ARW de Sony A7 IV et A7 V. Les autres appareils dépendent de [`rawler`](https://crates.io/crates/rawler) et sont peu ou pas essayés.
- Utilisé sous Windows 11 ARM64. La version 0.2.0 n'a pas été essayée sous Linux, ni sous Windows x64.
- Les échanges XMP et DNG n'ont pas été vérifiés dans Lightroom.
- Aucun programme prêt à l'emploi n'est encore proposé : il faut compiler le code.

## Compiler
Il faut Rust 1.95 et, sous Windows, les outils de compilation C++ de Visual Studio.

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
