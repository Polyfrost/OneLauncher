<div align="center">

<img src="../../.github/media/RepoBanner.png" alt="OneClient" />

# OneClient

Un launcher per Minecraft open source con versioni, mod e impostazioni pronte in un clic.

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
<b>Italiano</b> ·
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
> Questa è una traduzione. Il riferimento è la [versione inglese](../../README.md). Hai trovato un errore? Apri una pull request con la correzione.

OneClient è un launcher per Minecraft: Java Edition creato da [Polyfrost](https://polyfrost.org). Scegli una versione di Minecraft e lui prepara il loader, Java e un insieme di mod già provato. Puoi anche creare le tue istanze, installare modpack e portare con te ciò che hai già in un altro launcher.

<img src="../../.github/media/Home.png" alt="La schermata iniziale" />

## Funzionalità

- **Pronto per giocare**: le versioni di OneClient includono pacchetti di mod già configurati e tenuti aggiornati. I pacchetti aggiuntivi sono facoltativi.
- **Le tue istanze**: creale con Fabric, Forge, NeoForge, Quilt, Ornithe o senza loader.
- **Mod, pacchetti di risorse e shader**: cerca su Modrinth e CurseForge dal launcher, installa con le dipendenze e aggiorna da lì.
- **Modpack**: installali da Modrinth, CurseForge, un `.mrpack` o uno `.zip` di CurseForge, ed esporta i tuoi.
- **Porta le tue cose**: importa istanze da Prism Launcher, PolyMC, MultiMC e Modrinth App, oppure i file del launcher ufficiale.
- **Condivisione e sincronizzazione**: manda agli amici un codice con la tua configurazione esatta o mantieni le istanze uguali su tutti i tuoi computer.
- **Aiuto con i crash**: spiegazioni per i crash più comuni e una diagnosi che trova la mod responsabile disattivandole a metà alla volta.
- **Java senza pensieri**: il Java giusto per ogni versione di Minecraft viene trovato o scaricato per te.
- **Tutto ciò che sta intorno al gioco**: mondi, screenshot, log, tempo di gioco, skin e mantelli, amici e chat, e temi.

## Screenshot

| Versioni | Esplora |
|---|---|
| <img src="../../.github/media/Versions.png" alt="Versioni" /> | <img src="../../.github/media/Browse.png" alt="Esplora" /> |
| **Guardaroba** | **Impostazioni** |
| <img src="../../.github/media/Wardrobe.png" alt="Guardaroba" /> | <img src="../../.github/media/Settings.png" alt="Impostazioni" /> |

## Installazione

Scarica OneClient dal [nostro sito](https://polyfrost.org/projects/oneclient) o dall'[ultima versione su GitHub](https://github.com/Polyfrost/OneLauncher/releases/latest).

| Sistema | Architettura | Download |
|---|---|---|
| Windows | x86_64, ARM64 | Programma di installazione 🔄 |
| macOS | Intel, Apple Silicon | DMG 🔄, App Bundle 🔄 |
| Linux | x86_64 | AppImage 🔄, DEB, RPM, Flatpak, [COPR](https://copr.fedorainfracloud.org/coprs/polyfrost/OneClient/), [AUR](https://aur.archlinux.org/packages/oneclient-bin) |

> 🔄 OneClient si aggiorna da solo. Gli altri pacchetti Linux si aggiornano con il gestore di pacchetti o installando il nuovo file.

<details>
<summary><b>Flatpak</b></summary>

Sulla maggior parte dei desktop basta un doppio clic sul file `.flatpak`. Da terminale, nella cartella del download:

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

Con un helper AUR come `yay`:

```sh
yay -S oneclient-bin
```

</details>

## Primo avvio

1. Apri OneClient e accedi con l'account Microsoft che possiede Minecraft: Java Edition.
2. Scegli dove salvare i dati di gioco. Potrai cambiarlo più tardi nelle impostazioni.
3. Seleziona i pacchetti che vuoi e importa i tuoi vecchi file di Minecraft, se ne hai.
4. Scegli una versione nella schermata iniziale e avviala. La prima volta il gioco viene scaricato, quindi ci vuole più tempo delle successive.

## Riga di comando

Ciò che il launcher fa con le istanze è disponibile anche da terminale. Scarica il file `oneclient-cli` per il tuo sistema dall'[ultima versione](https://github.com/Polyfrost/OneLauncher/releases/latest) e rinominalo in `oneclient`. Nella riga di comando un'istanza si chiama cluster.

```sh
oneclient clusters list
oneclient clusters create "Survival" --version 1.21.1 --loader fabric
oneclient cluster "Survival" package add sodium
oneclient cluster "Survival" launch
oneclient --help
```

## Domande

**Devo possedere Minecraft?**

Sì. OneClient accede con il tuo account Microsoft e richiede una copia di Minecraft: Java Edition.

**Devo installare Java?**

No. OneClient usa un Java adatto se ce l’hai e altrimenti lo scarica.

**Posso tenere il mio launcher attuale?**

Sì. L'importazione copia le tue istanze e gli originali restano dove sono.

**Il gioco va in crash. Che faccio?**

Leggi la spiegazione che OneClient mostra dopo il crash. Se non indica la mod, avvia la diagnosi delle mod nelle impostazioni dell'istanza.

**Dove chiedo aiuto o segnalo un bug?**

Chiedi su [Discord](https://discord.com/invite/polyfrost) o apri una [issue](https://github.com/Polyfrost/OneLauncher/issues) per un bug. L'output di `oneclient info` ci aiuta in entrambi i casi.

## Sviluppo

OneClient è scritto interamente in Rust e richiede Rust 1.97 o successivo. La struttura del progetto, la creazione dei pacchetti e il versionamento sono descritti nel [README inglese](../../README.md#development).

```sh
git clone https://github.com/Polyfrost/OneLauncher
cd OneLauncher
cargo run -p oneclient_app
```

Codice, segnalazioni di bug e traduzioni sono benvenuti. Leggi prima la [guida per contribuire](../../CONTRIBUTING.md).

## Firma del codice

Questo programma usa la firma del codice gratuita di [SignPath.io](https://signpath.io?utm_source=foundation&utm_medium=github&utm_campaign=0install) e un certificato della [SignPath Foundation](https://signpath.org?utm_source=foundation&utm_medium=github&utm_campaign=0install). Li ringraziamo molto per il loro contributo al software open source!

## Licenza

OneClient è distribuito con la [GNU General Public License, versione 3](../../LICENSE). Il marchio Polyfrost e alcuni file inclusi hanno condizioni proprie, elencate in [ATTRIBUTION.md](../../ATTRIBUTION.md).
