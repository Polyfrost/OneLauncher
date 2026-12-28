<div align="center">

<img src="../../.github/media/RepoBanner.png" alt="OneClient" />

# OneClient

En Minecraft-launcher med öppen källkod där versioner, moddar och inställningar är klara med ett klick.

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
<a href="README.nl.md">Nederlands</a> ·
<a href="README.pl.md">Polski</a> ·
<a href="README.pt-BR.md">Português (Brasil)</a> ·
<a href="README.ru.md">Русский</a> ·
<b>Svenska</b> ·
<a href="README.tr.md">Türkçe</a> ·
<a href="README.uk.md">Українська</a> ·
<a href="README.vi.md">Tiếng Việt</a> ·
<a href="README.zh-CN.md">简体中文</a> ·
<a href="README.zh-TW.md">繁體中文</a>

</div>

> [!NOTE]
> Det här är en översättning. Den [engelska versionen](../../README.md) gäller. Har du hittat ett fel? Öppna en pull request med rättningen.

OneClient är en launcher för Minecraft: Java Edition från [Polyfrost](https://polyfrost.org). Välj en Minecraft-version så ordnar den loader, Java och en testad uppsättning moddar åt dig. Du kan också skapa egna instanser, installera modpacks och ta med det du redan har i en annan launcher.

<img src="../../.github/media/Home.png" alt="Startskärmen" />

## Funktioner

- **Redo att spela**: OneClient-versioner innehåller paket med färdiginställda moddar som hålls uppdaterade. Extra paket är valfria.
- **Egna instanser**: skapa dem med Fabric, Forge, NeoForge, Quilt, Ornithe eller helt utan loader.
- **Moddar, resurspaket och shaders**: sök på Modrinth och CurseForge i launchern, installera med beroenden och uppdatera på plats.
- **Modpacks**: installera från Modrinth, CurseForge, en `.mrpack` eller en `.zip` från CurseForge, och exportera dina egna.
- **Ta med dina saker**: importera instanser från Prism Launcher, PolyMC, MultiMC och Modrinth App, eller dina filer från den officiella launchern.
- **Delning och synkning**: skicka vänner en kod för exakt din uppsättning, eller håll instanser lika på alla dina datorer.
- **Hjälp vid krascher**: förklaringar till vanliga krascher och en moddiagnos som hittar den skyldiga genom att stänga av hälften i taget.
- **Java sköts åt dig**: rätt Java hittas eller laddas ner för varje Minecraft-version.
- **Allt runt spelet**: världar, skärmbilder, loggar, speltid, skins och capes, vänner och chatt samt teman.

## Skärmbilder

| Versioner | Bläddra |
|---|---|
| <img src="../../.github/media/Versions.png" alt="Versioner" /> | <img src="../../.github/media/Browse.png" alt="Bläddra" /> |
| **Garderob** | **Inställningar** |
| <img src="../../.github/media/Wardrobe.png" alt="Garderob" /> | <img src="../../.github/media/Settings.png" alt="Inställningar" /> |

## Installation

Ladda ner OneClient från [vår webbplats](https://polyfrost.org/projects/oneclient) eller från den [senaste versionen på GitHub](https://github.com/Polyfrost/OneLauncher/releases/latest).

| System | Arkitektur | Nedladdningar |
|---|---|---|
| Windows | x86_64, ARM64 | Installationsprogram 🔄 |
| macOS | Intel, Apple Silicon | DMG 🔄, App Bundle 🔄 |
| Linux | x86_64 | AppImage 🔄, DEB, RPM, Flatpak, [COPR](https://copr.fedorainfracloud.org/coprs/polyfrost/OneClient/), [AUR](https://aur.archlinux.org/packages/oneclient-bin) |

> 🔄 OneClient uppdaterar sig själv. Övriga Linux-paket uppdateras med din pakethanterare eller genom att installera den nya filen.

<details>
<summary><b>Flatpak</b></summary>

På de flesta skrivbord räcker det att dubbelklicka på `.flatpak`-filen. I en terminal, i mappen med nedladdningen:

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

Med ett AUR-verktyg som `yay`:

```sh
yay -S oneclient-bin
```

</details>

## Första starten

1. Öppna OneClient och logga in med Microsoft-kontot som äger Minecraft: Java Edition.
2. Välj var speldata ska sparas. Du kan ändra det senare i inställningarna.
3. Välj de paket du vill ha och importera dina gamla Minecraft-filer om du har några.
4. Välj en version på startskärmen och starta den. Första gången laddas spelet ner, så det tar längre tid än sedan.

## Kommandorad

Det launchern gör med instanser går också att göra i en terminal. Ladda ner filen `oneclient-cli` för ditt system från den [senaste versionen](https://github.com/Polyfrost/OneLauncher/releases/latest) och byt namn på den till `oneclient`. På kommandoraden kallas en instans för cluster.

```sh
oneclient clusters list
oneclient clusters create "Survival" --version 1.21.1 --loader fabric
oneclient cluster "Survival" package add sodium
oneclient cluster "Survival" launch
oneclient --help
```

## Frågor

**Måste jag äga Minecraft?**

Ja. OneClient loggar in med ditt Microsoft-konto och kräver ett exemplar av Minecraft: Java Edition.

**Måste jag installera Java?**

Nej. OneClient använder ett passande Java om du har det och laddar annars ner ett.

**Kan jag behålla min nuvarande launcher?**

Ja. Importen kopierar dina instanser och originalen ligger kvar.

**Spelet kraschar. Vad gör jag?**

Läs förklaringen som OneClient visar efter kraschen. Om den inte nämner modden startar du moddiagnosen i instansens inställningar.

**Var får jag hjälp eller rapporterar en bugg?**

Fråga på [Discord](https://discord.com/invite/polyfrost) eller öppna ett [ärende](https://github.com/Polyfrost/OneLauncher/issues) för en bugg. Utskriften från `oneclient info` hjälper oss i båda fallen.

## Utveckling

OneClient är helt skrivet i Rust och kräver Rust 1.97 eller senare. Projektets struktur, paketering och versionshantering beskrivs i den [engelska README-filen](../../README.md#development).

```sh
git clone https://github.com/Polyfrost/OneLauncher
cd OneLauncher
cargo run -p oneclient_app
```

Kod, buggrapporter och översättningar är välkomna. Läs [riktlinjerna för bidrag](../../CONTRIBUTING.md) först.

## Kodsignering

Programmet använder gratis kodsignering från [SignPath.io](https://signpath.io?utm_source=foundation&utm_medium=github&utm_campaign=0install) och ett certifikat från [SignPath Foundation](https://signpath.org?utm_source=foundation&utm_medium=github&utm_campaign=0install). Stort tack för deras bidrag till öppen källkod!

## Licens

OneClient är licensierat under [GNU General Public License, version 3](../../LICENSE). Varumärket Polyfrost och vissa medföljande filer har egna villkor, se [ATTRIBUTION.md](../../ATTRIBUTION.md).
