<div align="center">

<img src=".github/media/RepoBanner.png" alt="Repository Banner" />

# OneClient Abasing Edition
The monorepo containing the code for OneLauncher, OneClient, and their core backend.

OneClient is a Minecraft client featuring fully 100% open-source components, offering many packaged and pre-configured mods in one click.

This repository builds **OneClient Abasing Edition**, the Abasing fork of [Polyfrost's OneClient](https://github.com/Polyfrost/OneLauncher): the original project environment is preserved, and every fork build is clearly branded as the Abasing Edition.

</div>

## Installing

Install OneClient Abasing Edition from this repository's [releases](https://github.com/Abasing/OneLauncher/releases) - dev builds are cut automatically on every push to `main`.

Upstream OneClient installs from [polyfrost.org/projects/oneclient](https://polyfrost.org/projects/oneclient)
as well as [Polyfrost's GitHub releases](https://github.com/Polyfrost/OneLauncher/releases/latest).

| Windows (x86_64 & ARM64) | macOS (Intel & Apple Silicon) | Linux (x86_64)                                          |
|------------------|-------------------------------|---------------------------------------------------------|
| Installer 🔄      | DMG 🔄                        | AppImage 🔄                                             |
|                  | App Bundle 🔄                 | DEB                                                     |
|                  |                               | RPM                                                     |
|                  |                               | *[RPM (COPR)](https://copr.fedorainfracloud.org/coprs/polyfrost/OneClient/) 🔄 |
|                  |                               | [AUR](https://aur.archlinux.org/packages/oneclient-bin)|
|                  |                               | Flatpak|

> 🔄 = Has support for autoupdating built-in

<details>

<summary><h3>Flatpak Installation</h3></summary>

On most big distros, you can just double-click the .flatpak file to install it. You can also:
1. First, navigate to the folder the .flatpak was downloaded in: (e.g. Downloads)
```
cd Downloads
```
2. You can then install the package: (change filename with the one you downloaded)
```
flatpak install ./OneClient_2.11.0_linux_x86_64.flatpak 
```
</details>
<details>

<summary><h3>COPR Installation</h3></summary>

On supported distributions (RHEL, Fedora, etc.), you can make use of the Fedora COPR instead of using the AppImage or manually installing the RPM file.
1. First, you have to enable the repository:
```
sudo dnf copr enable polyfrost/OneClient
```
2. You can then install the package:
```
sudo dnf install oneclient-bin
```

</details>

## Contributing

We welcome contributions! Please read our [contributing guidelines](CONTRIBUTING.md) before getting started.


### Requirements

The project targets **Rust 1.97** or later. You can install Rust via [rustup](https://rustup.rs/).


### Building & Running

```sh
# Run the app
cargo run -p oneclient_app

# Build a release binary
cargo build -p oneclient_app --release
```


### Packaging / Releasing

Installers are produced with [**cargo-packager**](https://github.com/crabnebula-dev/cargo-packager)
(the standalone bundler spun out of the Tauri bundler). Config lives in
[`packages/oneclient_app/Cargo.toml`](./packages/oneclient_app/Cargo.toml) under
`[package.metadata.packager]`.

```sh
cargo install cargo-packager --locked

# Build the binary, then bundle it for the current OS:
cargo build --release -p oneclient_app
cargo packager --release -p oneclient_app --formats <targets>
#   Windows: nsis      macOS: app,dmg      Linux: deb,appimage
```


### Versioning

The workspace shares a single version, defined in the root [`Cargo.toml`](./Cargo.toml) under `[workspace.package]`.

Versions and release notes come from [Knope](https://knope.tech) change files in [`.changeset/`](./.changeset).
Add one per user-facing change with `knope document-change` (installed via `cargo install knope`). The
`OneClient Release Build` workflow consumes them, bumps the version, writes [`CHANGELOG.md`](./CHANGELOG.md),
and uses the new entry as the GitHub release body, which is what the launcher's changelog page shows.


### Automated builds

| Workflow | Runs | Produces |
|---|---|---|
| CI | every push to `main` and every PR | format check, clippy and the test suite |
| OneClient Dev Builds (Unsigned) | every push to `main` | a numbered prerelease `oneclient-<version>-dev.N` with installers for Windows x86_64 & ARM64, macOS (Intel & Apple Silicon) and Linux x86_64, plus `SHA256SUMS.txt` |
| OneClient Release Build (Unsigned) | manual dispatch | consumes change files, bumps the version, tags `oneclient-<version>` and publishes installers + `SHA256SUMS.txt` |

Dev builds are cut automatically from `main`: every push lands its own tagged prerelease, so old builds stay
downloadable and build numbers never repeat. A commit message starting with `[skip ci]` postpones its dev build
to the next push, and a `Release-Title:` trailer (or the workflow's `title` input) names the release.

The upstream-only distribution workflows (SignPath signing, Apple notarization, AUR / COPR / Flatpak / changelog
publishing, Crowdin, the Nix updater) are carried unchanged from Polyfrost, but their jobs skip outside
`Polyfrost/OneLauncher` because they need Polyfrost's infrastructure secrets; the unsigned release workflow above
takes their place for builds from this fork.

## Code signing

This program uses free code signing provided by [SignPath.io](https://signpath.io?utm_source=foundation&utm_medium=github&utm_campaign=0install), and a certificate by the [SignPath Foundation](https://signpath.org?utm_source=foundation&utm_medium=github&utm_campaign=0install). We thank them very much to their contributions to OSS software!
