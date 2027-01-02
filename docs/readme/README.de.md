<div align="center">

<img src="../../.github/media/RepoBanner.png" alt="OneClient" />

# OneClient

Ein quelloffener Minecraft-Launcher mit fertigen Versionen, Mods und Einstellungen per Klick.

[![Release](https://img.shields.io/github/v/release/Polyfrost/OneLauncher?label=release)](https://github.com/Polyfrost/OneLauncher/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/Polyfrost/OneLauncher/total)](https://github.com/Polyfrost/OneLauncher/releases)
[![License](https://img.shields.io/github/license/Polyfrost/OneLauncher)](../../LICENSE)
[![Discord](https://img.shields.io/badge/Discord-Polyfrost-5865F2?logo=discord&logoColor=white)](https://discord.com/invite/polyfrost)

<a href="../../README.md">English</a> ·
<a href="README.ar.md">العربية</a> ·
<b>Deutsch</b> ·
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
<a href="README.sv.md">Svenska</a> ·
<a href="README.tr.md">Türkçe</a> ·
<a href="README.uk.md">Українська</a> ·
<a href="README.vi.md">Tiếng Việt</a> ·
<a href="README.zh-CN.md">简体中文</a> ·
<a href="README.zh-TW.md">繁體中文</a>

</div>

> [!NOTE]
> Dies ist eine Übersetzung. Maßgeblich ist die [englische Version](../../README.md). Fehler gefunden? Öffne einen Pull Request mit der Korrektur.

OneClient ist ein Launcher für Minecraft: Java Edition von [Polyfrost](https://polyfrost.org). Wähle eine Minecraft-Version und er richtet Loader, Java und eine getestete Auswahl an Mods für dich ein. Du kannst auch eigene Instanzen erstellen, Modpacks installieren und übernehmen, was du schon in einem anderen Launcher hast.

<img src="../../.github/media/Home.png" alt="Der Startbildschirm" />

## Funktionen

- **Sofort spielbereit**: OneClient-Versionen enthalten fertig eingerichtete Mod-Pakete, die aktuell gehalten werden. Zusätzliche Pakete sind optional.
- **Eigene Instanzen**: erstelle sie mit Fabric, Forge, NeoForge, Quilt, Ornithe oder ganz ohne Loader.
- **Mods, Ressourcenpakete und Shader**: durchsuche Modrinth und CurseForge im Launcher, installiere samt Abhängigkeiten und aktualisiere direkt dort.
- **Modpacks**: installiere sie von Modrinth, CurseForge, aus einer `.mrpack` oder einer CurseForge-`.zip` und exportiere deine eigenen.
- **Bring deine Sachen mit**: importiere Instanzen aus Prism Launcher, PolyMC, MultiMC und der Modrinth App oder deine Dateien aus dem offiziellen Launcher.
- **Teilen und Synchronisieren**: schick Freunden einen Code für genau dein Setup oder halte Instanzen auf all deinen Computern gleich.
- **Hilfe bei Abstürzen**: Erklärungen für häufige Abstürze und eine Mod-Diagnose, die den Verursacher findet, indem sie die Mods hälftig abschaltet.
- **Java inklusive**: für jede Minecraft-Version wird das passende Java gefunden oder heruntergeladen.
- **Alles rund ums Spiel**: Welten, Screenshots, Logs, Spielzeit, Skins und Umhänge, Freunde und Chat sowie Designs.

## Screenshots

| Versionen | Durchsuchen |
|---|---|
| <img src="../../.github/media/Versions.png" alt="Versionen" /> | <img src="../../.github/media/Browse.png" alt="Durchsuchen" /> |
| **Garderobe** | **Einstellungen** |
| <img src="../../.github/media/Wardrobe.png" alt="Garderobe" /> | <img src="../../.github/media/Settings.png" alt="Einstellungen" /> |

## Installation

Lade OneClient von [unserer Website](https://polyfrost.org/projects/oneclient) oder aus dem [neuesten GitHub-Release](https://github.com/Polyfrost/OneLauncher/releases/latest) herunter.

| System | Architektur | Downloads |
|---|---|---|
| Windows | x86_64, ARM64 | Installer 🔄 |
| macOS | Intel, Apple Silicon | DMG 🔄, App Bundle 🔄 |
| Linux | x86_64 | AppImage 🔄, DEB, RPM, Flatpak, [COPR](https://copr.fedorainfracloud.org/coprs/polyfrost/OneClient/), [AUR](https://aur.archlinux.org/packages/oneclient-bin) |

> 🔄 OneClient aktualisiert sich selbst. Die übrigen Linux-Pakete aktualisierst du über deine Paketverwaltung oder durch Installieren der neuen Datei.

<details>
<summary><b>Flatpak</b></summary>

Auf den meisten Desktops genügt ein Doppelklick auf die `.flatpak`-Datei. Im Terminal, im Download-Ordner:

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

Mit einem AUR-Helfer wie `yay`:

```sh
yay -S oneclient-bin
```

</details>

## Erster Start

1. Öffne OneClient und melde dich mit dem Microsoft-Konto an, dem Minecraft: Java Edition gehört.
2. Wähle, wo deine Spieldaten liegen sollen. Das lässt sich später in den Einstellungen ändern.
3. Such dir die gewünschten Pakete aus und importiere deine alten Minecraft-Dateien, falls vorhanden.
4. Wähle auf dem Startbildschirm eine Version und starte sie. Beim ersten Mal wird das Spiel heruntergeladen, deshalb dauert es länger als danach.

## Kommandozeile

Was der Launcher mit Instanzen macht, geht auch im Terminal. Lade die Datei `oneclient-cli` für dein System aus dem [neuesten Release](https://github.com/Polyfrost/OneLauncher/releases/latest) und benenne sie in `oneclient` um. Auf der Kommandozeile heißt eine Instanz Cluster.

```sh
oneclient clusters list
oneclient clusters create "Survival" --version 1.21.1 --loader fabric
oneclient cluster "Survival" package add sodium
oneclient cluster "Survival" launch
oneclient --help
```

## Fragen

**Muss ich Minecraft besitzen?**

Ja. OneClient meldet sich mit deinem Microsoft-Konto an und setzt Minecraft: Java Edition voraus.

**Muss ich Java installieren?**

Nein. OneClient nutzt ein passendes Java, falls vorhanden, und lädt es sonst herunter.

**Kann ich meinen jetzigen Launcher behalten?**

Ja. Beim Import werden deine Instanzen kopiert, die Originale bleiben, wo sie sind.

**Mein Spiel stürzt ab. Was nun?**

Lies die Erklärung, die OneClient nach dem Absturz zeigt. Nennt sie den Mod nicht, starte die Mod-Diagnose in den Einstellungen der Instanz.

**Wo bekomme ich Hilfe oder melde einen Fehler?**

Frag auf [Discord](https://discord.com/invite/polyfrost) oder öffne für einen Fehler ein [Issue](https://github.com/Polyfrost/OneLauncher/issues). Die Ausgabe von `oneclient info` hilft uns in beiden Fällen.

## Entwicklung

OneClient ist komplett in Rust geschrieben und braucht Rust 1.97 oder neuer. Projektaufbau, Paketierung und Versionierung beschreibt die [englische README](../../README.md#development).

```sh
git clone https://github.com/Polyfrost/OneLauncher
cd OneLauncher
cargo run -p oneclient_app
```

Code, Fehlermeldungen und Übersetzungen sind willkommen. Lies vorher die [Richtlinien für Beiträge](../../CONTRIBUTING.md).

## Codesignatur

Dieses Programm nutzt die kostenlose Codesignatur von [SignPath.io](https://signpath.io?utm_source=foundation&utm_medium=github&utm_campaign=0install) und ein Zertifikat der [SignPath Foundation](https://signpath.org?utm_source=foundation&utm_medium=github&utm_campaign=0install). Vielen Dank für ihren Beitrag zu Open-Source-Software!

## Lizenz

OneClient steht unter der [GNU General Public License, Version 3](../../LICENSE). Für die Marke Polyfrost und einige enthaltene Dateien gelten eigene Bedingungen, siehe [ATTRIBUTION.md](../../ATTRIBUTION.md).
