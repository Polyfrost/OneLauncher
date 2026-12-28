<div align="center">

<img src="../../.github/media/RepoBanner.png" alt="OneClient" />

# OneClient

Un launcher Minecraft open source avec des versions, des mods et des réglages prêts en un clic.

[![Release](https://img.shields.io/github/v/release/Polyfrost/OneLauncher?label=release)](https://github.com/Polyfrost/OneLauncher/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/Polyfrost/OneLauncher/total)](https://github.com/Polyfrost/OneLauncher/releases)
[![License](https://img.shields.io/github/license/Polyfrost/OneLauncher)](../../LICENSE)
[![Discord](https://img.shields.io/badge/Discord-Polyfrost-5865F2?logo=discord&logoColor=white)](https://discord.com/invite/polyfrost)

<a href="../../README.md">English</a> ·
<a href="README.ar.md">العربية</a> ·
<a href="README.de.md">Deutsch</a> ·
<a href="README.es.md">Español</a> ·
<b>Français</b> ·
<a href="README.hi.md">हिन्दी</a> ·
<a href="README.id.md">Bahasa Indonesia</a> ·
<a href="README.it.md">Italiano</a> ·
<a href="README.ja.md">日本語</a> ·
<a href="README.ko.md">한국어</a> ·
<a href="README.nl.md">Nederlands</a> ·
<a href="README.pl.md">Polski</a> ·
<a href="README.pt-BR.md">Português (Brasil)</a> ·
<a href="README.ru.md">Русский</a> ·
<a href="README.sv.md">Svenska</a> ·
<a href="README.tr.md">Türkçe</a> ·
<a href="README.uk.md">Українська</a> ·
<a href="README.vi.md">Tiếng Việt</a> ·
<a href="README.zh-CN.md">简体中文</a> ·
<a href="README.zh-TW.md">繁體中文</a>

</div>

> [!NOTE]
> Ceci est une traduction. La [version anglaise](../../README.md) fait référence. Vous avez vu une erreur ? Ouvrez une pull request avec la correction.

OneClient est un launcher pour Minecraft: Java Edition créé par [Polyfrost](https://polyfrost.org). Choisissez une version de Minecraft et il prépare le loader, Java et un ensemble de mods déjà testé. Vous pouvez aussi créer vos propres instances, installer des modpacks et récupérer ce que vous avez déjà dans un autre launcher.

<img src="../../.github/media/Home.png" alt="L'écran d'accueil" />

## Fonctionnalités

- **Prêt à jouer**: les versions OneClient sont livrées avec des lots de mods déjà configurés et tenus à jour. Les lots supplémentaires sont facultatifs.
- **Vos propres instances**: créez-les avec Fabric, Forge, NeoForge, Quilt, Ornithe ou sans loader.
- **Mods, packs de ressources et shaders**: cherchez sur Modrinth et CurseForge depuis le launcher, installez avec les dépendances et mettez à jour sur place.
- **Modpacks**: installez-les depuis Modrinth, CurseForge, un `.mrpack` ou un `.zip` CurseForge, et exportez les vôtres.
- **Récupérez vos affaires**: importez des instances de Prism Launcher, PolyMC, MultiMC et Modrinth App, ou vos fichiers du launcher officiel.
- **Partage et synchronisation**: envoyez à vos amis un code qui reproduit votre configuration exacte, ou gardez vos instances identiques sur tous vos ordinateurs.
- **Aide en cas de crash**: des explications pour les crashs courants et un diagnostic qui trouve le mod en cause en les désactivant par moitiés.
- **Java géré pour vous**: le bon Java est trouvé ou téléchargé pour chaque version de Minecraft.
- **Tout ce qui entoure le jeu**: mondes, captures d’écran, journaux, temps de jeu, skins et capes, amis et discussion, et thèmes.

## Captures d'écran

| Versions | Parcourir |
|---|---|
| <img src="../../.github/media/Versions.png" alt="Versions" /> | <img src="../../.github/media/Browse.png" alt="Parcourir" /> |
| **Garde-robe** | **Paramètres** |
| <img src="../../.github/media/Wardrobe.png" alt="Garde-robe" /> | <img src="../../.github/media/Settings.png" alt="Paramètres" /> |

## Installation

Téléchargez OneClient depuis [notre site](https://polyfrost.org/projects/oneclient) ou depuis la [dernière version sur GitHub](https://github.com/Polyfrost/OneLauncher/releases/latest).

| Système | Architecture | Téléchargements |
|---|---|---|
| Windows | x86_64, ARM64 | Installateur 🔄 |
| macOS | Intel, Apple Silicon | DMG 🔄, App Bundle 🔄 |
| Linux | x86_64 | AppImage 🔄, DEB, RPM, Flatpak, [COPR](https://copr.fedorainfracloud.org/coprs/polyfrost/OneClient/), [AUR](https://aur.archlinux.org/packages/oneclient-bin) |

> 🔄 OneClient se met à jour tout seul. Les autres paquets Linux se mettent à jour avec votre gestionnaire de paquets ou en installant le nouveau fichier.

<details>
<summary><b>Flatpak</b></summary>

Sur la plupart des bureaux, un double-clic sur le fichier `.flatpak` suffit. Depuis un terminal, dans le dossier du téléchargement :

```sh
flatpak install ./OneClient_*_linux_x86_64.flatpak
```

</details>

<details>
<summary><b>Fedora / RHEL (COPR)</b></summary>

```sh
sudo dnf copr enable polyfrost/OneClient
sudo dnf install oneclient-bin
```

</details>

<details>
<summary><b>Arch Linux (AUR)</b></summary>

Avec un assistant AUR comme `yay` :

```sh
yay -S oneclient-bin
```

</details>

## Premier lancement

1. Ouvrez OneClient et connectez-vous avec le compte Microsoft qui possède Minecraft: Java Edition.
2. Choisissez où ranger les données du jeu. Vous pourrez les déplacer plus tard dans les paramètres.
3. Sélectionnez les lots voulus et importez vos anciens fichiers Minecraft si vous en avez.
4. Choisissez une version sur l'écran d'accueil et lancez le jeu. Le premier lancement télécharge le jeu, il est donc plus long que les suivants.

## Ligne de commande

Ce que le launcher fait avec les instances est aussi disponible dans un terminal. Téléchargez le fichier `oneclient-cli` de votre système depuis la [dernière version](https://github.com/Polyfrost/OneLauncher/releases/latest) et renommez-le `oneclient`. En ligne de commande, une instance s’appelle un cluster.

```sh
oneclient clusters list
oneclient clusters create "Survival" --version 1.21.1 --loader fabric
oneclient cluster "Survival" package add sodium
oneclient cluster "Survival" launch
oneclient --help
```

## Questions

**Dois-je posséder Minecraft ?**

Oui. OneClient se connecte avec votre compte Microsoft et nécessite un exemplaire de Minecraft: Java Edition.

**Dois-je installer Java ?**

Non. OneClient utilise un Java adapté si vous en avez un et le télécharge sinon.

**Puis-je garder mon launcher actuel ?**

Oui. L'importation copie vos instances et les originales restent où elles sont.

**Mon jeu plante. Que faire ?**

Lisez l'explication que OneClient affiche après le crash. Si elle ne nomme pas le mod, lancez le diagnostic des mods dans les paramètres de l'instance.

**Où trouver de l'aide ou signaler un bug ?**

Demandez sur [Discord](https://discord.com/invite/polyfrost) ou ouvrez une [issue](https://github.com/Polyfrost/OneLauncher/issues) pour un bug. Le résultat de `oneclient info` nous aide dans les deux cas.

## Développement

OneClient est entièrement écrit en Rust et demande Rust 1.97 ou plus récent. La structure du projet, la création des paquets et la gestion des versions sont décrites dans le [README anglais](../../README.md#development).

```sh
git clone https://github.com/Polyfrost/OneLauncher
cd OneLauncher
cargo run -p oneclient_app
```

Le code, les rapports de bugs et les traductions sont les bienvenus. Lisez d’abord le [guide de contribution](../../CONTRIBUTING.md).

## Signature du code

Ce programme utilise la signature de code gratuite de [SignPath.io](https://signpath.io?utm_source=foundation&utm_medium=github&utm_campaign=0install) et un certificat de la [SignPath Foundation](https://signpath.org?utm_source=foundation&utm_medium=github&utm_campaign=0install). Merci beaucoup pour leur contribution au logiciel open source !

## Licence

OneClient est distribué sous la [GNU General Public License, version 3](../../LICENSE). La marque Polyfrost et certains fichiers inclus ont leurs propres conditions, indiquées dans [ATTRIBUTION.md](../../ATTRIBUTION.md).
