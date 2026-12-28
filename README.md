<div align="center">

<img src=".github/media/RepoBanner.png" alt="OneClient" />

# OneClient | OneLauncher

An open source Minecraft launcher with ready-made versions, mods and settings in one click.

[![Release](https://img.shields.io/github/v/release/Polyfrost/OneLauncher?label=release)](https://github.com/Polyfrost/OneLauncher/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/Polyfrost/OneLauncher/total)](https://github.com/Polyfrost/OneLauncher/releases)
[![License](https://img.shields.io/github/license/Polyfrost/OneLauncher)](LICENSE)
[![Discord](https://img.shields.io/badge/Discord-Polyfrost-5865F2?logo=discord&logoColor=white)](https://discord.com/invite/polyfrost)

[Install](#install) · [First launch](#first-launch) · [Command line](#command-line) · [Questions](#questions) · [Development](#development) · [Contributing](#contributing)

<b>English</b> ·
<a href="docs/readme/README.ar.md">العربية</a> ·
<a href="docs/readme/README.de.md">Deutsch</a> ·
<a href="docs/readme/README.es.md">Español</a> ·
<a href="docs/readme/README.fr.md">Français</a> ·
<a href="docs/readme/README.hi.md">हिन्दी</a> ·
<a href="docs/readme/README.id.md">Bahasa Indonesia</a> ·
<a href="docs/readme/README.it.md">Italiano</a> ·
<a href="docs/readme/README.ja.md">日本語</a> ·
<a href="docs/readme/README.ko.md">한국어</a> ·
<a href="docs/readme/README.nl.md">Nederlands</a> ·
<a href="docs/readme/README.pl.md">Polski</a> ·
<a href="docs/readme/README.pt-BR.md">Português (Brasil)</a> ·
<a href="docs/readme/README.ru.md">Русский</a> ·
<a href="docs/readme/README.sv.md">Svenska</a> ·
<a href="docs/readme/README.tr.md">Türkçe</a> ·
<a href="docs/readme/README.uk.md">Українська</a> ·
<a href="docs/readme/README.vi.md">Tiếng Việt</a> ·
<a href="docs/readme/README.zh-CN.md">简体中文</a> ·
<a href="docs/readme/README.zh-TW.md">繁體中文</a>

</div>

OneClient is a Minecraft: Java Edition launcher made by [Polyfrost](https://polyfrost.org). Pick a Minecraft version and it sets up the loader, Java and a tested set of mods for you. You can also build your own instances, install modpacks and bring over what you already have in another launcher.

This repository holds the desktop app, the command line tool and the core they share.

<img src=".github/media/Home.png" alt="The home screen" />

## Features

- **Ready to play**: OneClient versions come with bundles of mods that are set up for you and kept up to date. Extra bundles are optional.
- **Your own instances**: create them with Fabric, Forge, NeoForge, Quilt, Ornithe or no loader at all.
- **Mods, packs and shaders**: search Modrinth and CurseForge in the launcher, install with dependencies and update in place.
- **Modpacks**: install from Modrinth, CurseForge, a `.mrpack` or a CurseForge `.zip`, and export your own.
- **Bring your things**: import instances from Prism Launcher, PolyMC, MultiMC and the Modrinth App, or your files from the official launcher.
- **Sharing and sync**: send friends a code for your exact setup, or keep instances the same on all your computers.
- **Help with crashes**: explanations for common crashes, and mod diagnostics that find the mod causing a problem by turning them off in halves.
- **Java handled for you**: the right Java is found or downloaded for each Minecraft version.
- **Everything around the game**: worlds, screenshots, logs, playtime stats, skins and capes, friends and chat, and themes.

## Screenshots

| Versions | Browse |
|---|---|
| <img src=".github/media/Versions.png" alt="Versions" /> | <img src=".github/media/Browse.png" alt="Browse" /> |
| **Wardrobe** | **Settings** |
| <img src=".github/media/Wardrobe.png" alt="Wardrobe" /> | <img src=".github/media/Settings.png" alt="Settings" /> |

## Install

Download OneClient from [our website](https://polyfrost.org/projects/oneclient) or from the [latest GitHub release](https://github.com/Polyfrost/OneLauncher/releases/latest).

| System | Architecture | Downloads |
|---|---|---|
| Windows | x86_64, ARM64 | Installer 🔄 |
| macOS | Intel, Apple Silicon | DMG 🔄, App Bundle 🔄 |
| Linux | x86_64 | AppImage 🔄, DEB, RPM, Flatpak, [COPR](https://copr.fedorainfracloud.org/coprs/polyfrost/OneClient/), [AUR](https://aur.archlinux.org/packages/oneclient-bin) |

> 🔄 OneClient updates itself. The other Linux packages are updated by your package manager or by installing the new file.

<details>
<summary><b>Flatpak</b></summary>

On most desktops you can double click the `.flatpak` file. From a terminal, in the folder you downloaded it to:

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

With an AUR helper such as `yay`:

```sh
yay -S oneclient-bin
```

</details>

## First launch

1. Open OneClient and sign in with the Microsoft account that owns Minecraft: Java Edition.
2. Choose where your game data goes. You can move it later in Settings.
3. Pick the bundles you want, and import your old Minecraft files if you have any.
4. Choose a version on the home screen and press **Launch**. The first launch downloads the game, so it takes longer than the next ones.

## Command line

Everything the launcher does with instances is also available from a terminal. Download the `oneclient-cli` file for your system from the [latest release](https://github.com/Polyfrost/OneLauncher/releases/latest) and rename it to `oneclient`. On the command line an instance is called a cluster.

```sh
oneclient clusters list
oneclient clusters create "Survival" --version 1.21.1 --loader fabric
oneclient cluster "Survival" package add sodium
oneclient cluster "Survival" launch
oneclient --help
```

Commands run inside OneClient when it is open, and on their own otherwise. Add `--help` to any command to see its options.

## Questions

**Do I need to own Minecraft?**

Yes. OneClient signs in with your Microsoft account and needs a copy of Minecraft: Java Edition.

**Do I need to install Java?**

No. OneClient uses a suitable Java if you have one and downloads it if you don't.

**Can I keep my current launcher?**

Yes. Importing copies your instances, and the originals stay where they are.

**My game crashes. What now?**

Read the explanation OneClient shows after the crash. If it doesn't name the mod, start mod diagnostics in the instance settings.

**Where do I get help or report a bug?**

Ask on [Discord](https://discord.com/invite/polyfrost), or open an [issue](https://github.com/Polyfrost/OneLauncher/issues) for a bug. The output of `oneclient info` helps us with both.

## Development

OneClient is a pure Rust workspace. The window is drawn with [Freya](https://freyaui.dev), so there is no web view and no Node toolchain.

### Requirements

- Rust **1.97** or later, from [rustup](https://rustup.rs/)
- On Linux, a C compiler, `pkg-config` and the usual graphics packages. [CONTRIBUTING.md](CONTRIBUTING.md) has the details.

### Build and run

```sh
git clone https://github.com/Polyfrost/OneLauncher
cd OneLauncher

# The desktop app
cargo run -p oneclient_app

# The command line tool
cargo run -p oneclient_cli -- --help

# A release build
cargo build -p oneclient_app --release
```

### Check your changes

```sh
cargo fmt
cargo clippy
cargo test -p <crate you changed>
```

### Project layout

| Crate | What it does |
|---|---|
| [`oneclient_app`](packages/oneclient_app) | The desktop app |
| [`oneclient_cli`](packages/oneclient_cli) | The command line, shared with the app |
| [`oneclient_core`](packages/oneclient_core) | The launcher core: launching, importing, sharing, crash help |
| [`oneclient_content`](packages/oneclient_content) | Modrinth and CurseForge, stored packages, bundles and modpacks |
| [`oneclient_cluster`](packages/oneclient_cluster) | Instances, their settings and their files on disk |
| [`oneclient_mc`](packages/oneclient_mc) | Minecraft files, launch arguments and player profiles |
| [`oneclient_java`](packages/oneclient_java) | Finding, checking and installing Java |
| [`oneclient_auth`](packages/oneclient_auth) | Microsoft, Xbox and Minecraft sign in |
| [`oneclient_net`](packages/oneclient_net) | HTTP requests, retries, caching and verified downloads |
| [`oneclient_db`](packages/oneclient_db) | The SQLite database |
| [`oneclient_events`](packages/oneclient_events) | Notifications, progress and prompts |
| [`oneclient_polyplus`](packages/oneclient_polyplus) | The Poly+ services |
| [`oneclient_discord`](packages/oneclient_discord) | Discord status |
| [`oneclient_protocol`](packages/oneclient_protocol) | `oneclient://` links and desktop shortcuts |
| [`oneclient_common`](packages/oneclient_common), [`oneclient_macro`](packages/oneclient_macro), [`polyio`](packages/polyio) | Shared types, macros and file handling |

### Packaging

Installers are made with [cargo-packager](https://github.com/crabnebula-dev/cargo-packager). Its settings are in [`packages/oneclient_app/Cargo.toml`](packages/oneclient_app/Cargo.toml) under `[package.metadata.packager]`.

```sh
cargo install cargo-packager --locked

cargo build --release -p oneclient_app
cargo packager --release -p oneclient_app --formats <formats>
```

| System | Formats |
|---|---|
| Windows | `nsis` |
| macOS | `app,dmg` |
| Linux | `deb,appimage` |

### Versioning

All crates share the version in the root [`Cargo.toml`](Cargo.toml) under `[workspace.package]`.

Versions and release notes come from [Knope](https://knope.tech) change files in [`.changeset/`](.changeset). Add one for each change a user would notice, with `knope document-change` or by hand. The `OneClient Release Build` workflow collects them, raises the version, writes [`CHANGELOG.md`](CHANGELOG.md) and uses the new entry as the GitHub release text, which is also what the launcher's changelog page shows.

## Contributing

Code, bug reports and translations are all welcome. Please read the [contributing guidelines](CONTRIBUTING.md) and the [code of conduct](CODE_OF_CONDUCT.md) first.

- **App text** is translated on Crowdin. In this repository only [`en_us.json`](packages/oneclient_app/lang/en_us.json) is edited.
- **This README** is translated in [`docs/readme`](docs/readme). The English version is the reference. Corrections from native speakers are very welcome, open a pull request with the change.

## Code signing

This program uses free code signing provided by [SignPath.io](https://signpath.io?utm_source=foundation&utm_medium=github&utm_campaign=0install), and a certificate by the [SignPath Foundation](https://signpath.org?utm_source=foundation&utm_medium=github&utm_campaign=0install). We thank them very much for their contributions to open source software!

## License

OneClient is licensed under the [GNU General Public License, version 3](LICENSE). Polyfrost branding and some bundled files have their own terms, listed in [ATTRIBUTION.md](ATTRIBUTION.md).
