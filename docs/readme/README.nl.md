<div align="center">

<img src="../../.github/media/RepoBanner.png" alt="OneClient" />

# OneClient

Een opensource Minecraft-launcher met kant-en-klare versies, mods en instellingen in één klik.

[![Release](https://img.shields.io/github/v/release/Polyfrost/OneLauncher?label=release)](https://github.com/Polyfrost/OneLauncher/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/Polyfrost/OneLauncher/total)](https://github.com/Polyfrost/OneLauncher/releases)
[![License](https://img.shields.io/github/license/Polyfrost/OneLauncher)](../../LICENSE)
[![Discord](https://img.shields.io/badge/Discord-Polyfrost-5865F2?logo=discord&logoColor=white)](https://discord.com/invite/polyfrost)

<a href="../../README.md">English</a> ·
<a href="README.ar.md">العربية</a> ·
<a href="README.de.md">Deutsch</a> ·
<a href="README.es.md">Español</a> ·
<a href="README.fr.md">Français</a> ·
<a href="README.hi.md">हिन्दी</a> ·
<a href="README.id.md">Bahasa Indonesia</a> ·
<a href="README.it.md">Italiano</a> ·
<a href="README.ja.md">日本語</a> ·
<a href="README.ko.md">한국어</a> ·
<b>Nederlands</b> ·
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
> Dit is een vertaling. De [Engelse versie](../../README.md) is leidend. Een fout gezien? Open een pull request met de verbetering.

OneClient is een launcher voor Minecraft: Java Edition van [Polyfrost](https://polyfrost.org). Kies een Minecraft-versie en hij regelt de loader, Java en een geteste set mods voor je. Je kunt ook je eigen instanties maken, modpacks installeren en meenemen wat je al in een andere launcher hebt.

<img src="../../.github/media/Home.png" alt="Het startscherm" />

## Functies

- **Klaar om te spelen**: OneClient-versies bevatten bundels met mods die al zijn ingesteld en worden bijgewerkt. Extra bundels zijn optioneel.
- **Je eigen instanties**: maak ze met Fabric, Forge, NeoForge, Quilt, Ornithe of zonder loader.
- **Mods, resourcepacks en shaders**: zoek op Modrinth en CurseForge in de launcher, installeer inclusief afhankelijkheden en werk ze daar bij.
- **Modpacks**: installeer ze vanaf Modrinth, CurseForge, een `.mrpack` of een CurseForge-`.zip`, en exporteer je eigen packs.
- **Neem je spullen mee**: importeer instanties uit Prism Launcher, PolyMC, MultiMC en de Modrinth App, of je bestanden uit de officiële launcher.
- **Delen en synchroniseren**: stuur vrienden een code voor precies jouw opstelling, of houd instanties gelijk op al je computers.
- **Hulp bij crashes**: uitleg bij veelvoorkomende crashes en een moddiagnose die de boosdoener vindt door steeds de helft uit te zetten.
- **Java wordt geregeld**: voor elke Minecraft-versie wordt de juiste Java gevonden of gedownload.
- **Alles rondom het spel**: werelden, screenshots, logs, speeltijd, skins en capes, vrienden en chat, en thema’s.

## Screenshots

| Versies | Bladeren |
|---|---|
| <img src="../../.github/media/Versions.png" alt="Versies" /> | <img src="../../.github/media/Browse.png" alt="Bladeren" /> |
| **Kledingkast** | **Instellingen** |
| <img src="../../.github/media/Wardrobe.png" alt="Kledingkast" /> | <img src="../../.github/media/Settings.png" alt="Instellingen" /> |

## Installatie

Download OneClient van [onze website](https://polyfrost.org/projects/oneclient) of uit de [nieuwste GitHub-release](https://github.com/Polyfrost/OneLauncher/releases/latest).

| Systeem | Architectuur | Downloads |
|---|---|---|
| Windows | x86_64, ARM64 | Installatieprogramma 🔄 |
| macOS | Intel, Apple Silicon | DMG 🔄, App Bundle 🔄 |
| Linux | x86_64 | AppImage 🔄, DEB, RPM, Flatpak, [COPR](https://copr.fedorainfracloud.org/coprs/polyfrost/OneClient/), [AUR](https://aur.archlinux.org/packages/oneclient-bin) |

> 🔄 OneClient werkt zichzelf bij. De andere Linux-pakketten werk je bij met je pakketbeheerder of door het nieuwe bestand te installeren.

<details>
<summary><b>Flatpak</b></summary>

Op de meeste desktops kun je dubbelklikken op het `.flatpak`-bestand. In een terminal, in de map met de download:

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

Met een AUR-helper zoals `yay`:

```sh
yay -S oneclient-bin
```

</details>

## Eerste keer starten

1. Open OneClient en meld je aan met het Microsoft-account waarop Minecraft: Java Edition staat.
2. Kies waar je spelgegevens komen te staan. Je kunt dit later wijzigen in de instellingen.
3. Kies de bundels die je wilt en importeer je oude Minecraft-bestanden als je die hebt.
4. Kies een versie op het startscherm en start die. De eerste keer wordt het spel gedownload, dus dat duurt langer dan daarna.

## Opdrachtregel

Wat de launcher met instanties doet, kan ook vanuit een terminal. Download het bestand `oneclient-cli` voor jouw systeem uit de [nieuwste release](https://github.com/Polyfrost/OneLauncher/releases/latest) en hernoem het naar `oneclient`. Op de opdrachtregel heet een instantie een cluster.

```sh
oneclient clusters list
oneclient clusters create "Survival" --version 1.21.1 --loader fabric
oneclient cluster "Survival" package add sodium
oneclient cluster "Survival" launch
oneclient --help
```

## Vragen

**Moet ik Minecraft bezitten?**

Ja. OneClient meldt zich aan met je Microsoft-account en vereist een exemplaar van Minecraft: Java Edition.

**Moet ik Java installeren?**

Nee. OneClient gebruikt een geschikte Java als je die hebt en downloadt er anders een.

**Kan ik mijn huidige launcher houden?**

Ja. Bij het importeren worden je instanties gekopieerd en blijven de originelen staan.

**Mijn spel crasht. Wat nu?**

Lees de uitleg die OneClient na de crash toont. Staat de mod er niet bij, start dan de moddiagnose in de instellingen van de instantie.

**Waar krijg ik hulp of meld ik een bug?**

Vraag het op [Discord](https://discord.com/invite/polyfrost) of open een [issue](https://github.com/Polyfrost/OneLauncher/issues) voor een bug. De uitvoer van `oneclient info` helpt ons bij allebei.

## Ontwikkeling

OneClient is volledig in Rust geschreven en heeft Rust 1.97 of nieuwer nodig. De projectindeling, het maken van pakketten en het versiebeheer staan in de [Engelse README](../../README.md#development).

```sh
git clone https://github.com/Polyfrost/OneLauncher
cd OneLauncher
cargo run -p oneclient_app
```

Code, bugmeldingen en vertalingen zijn welkom. Lees eerst de [richtlijnen voor bijdragen](../../CONTRIBUTING.md).

## Codeondertekening

Dit programma gebruikt gratis codeondertekening van [SignPath.io](https://signpath.io?utm_source=foundation&utm_medium=github&utm_campaign=0install) en een certificaat van de [SignPath Foundation](https://signpath.org?utm_source=foundation&utm_medium=github&utm_campaign=0install). Hartelijk dank voor hun bijdrage aan opensourcesoftware!

## Licentie

OneClient valt onder de [GNU General Public License, versie 3](../../LICENSE). Voor het merk Polyfrost en sommige meegeleverde bestanden gelden eigen voorwaarden, zie [ATTRIBUTION.md](../../ATTRIBUTION.md).
