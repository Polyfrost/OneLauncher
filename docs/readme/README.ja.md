<div align="center">

<img src="../../.github/media/RepoBanner.png" alt="OneClient" />

# OneClient

バージョンも MOD も設定もワンクリックで揃う、オープンソースの Minecraft ランチャー。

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
<b>日本語</b> ·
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
> これは翻訳です。[英語版](../../README.md)が基準になります。誤りを見つけたら、修正の pull request を送ってください。

OneClient は [Polyfrost](https://polyfrost.org) が開発する Minecraft: Java Edition 用のランチャーです。Minecraft のバージョンを選ぶと、ローダー、Java、動作確認済みの MOD 一式が用意されます。自分のインスタンスを作ったり、Modpack を入れたり、ほかのランチャーにあるものを持ってくることもできます。

<img src="../../.github/media/Home.png" alt="ホーム画面" />

## 機能

- **すぐに遊べる**: OneClient のバージョンには、設定済みで更新され続ける MOD のバンドルが付いています。追加のバンドルは任意です。
- **自分のインスタンス**: Fabric、Forge、NeoForge、Quilt、Ornithe、またはローダーなしで作成できます。
- **MOD、リソースパック、シェーダー**: ランチャー内で Modrinth と CurseForge を検索し、依存関係ごとインストールして、そのまま更新できます。
- **Modpack**: Modrinth、CurseForge、`.mrpack`、CurseForge の `.zip` からインストールでき、自分のものを書き出すこともできます。
- **今のデータを引き継ぐ**: Prism Launcher、PolyMC、MultiMC、Modrinth App のインスタンスや、公式ランチャーのファイルを取り込めます。
- **共有と同期**: まったく同じ構成をコードで友だちに送ったり、すべてのパソコンでインスタンスを同じ状態に保ったりできます。
- **クラッシュ時のサポート**: よくあるクラッシュの説明と、MOD を半分ずつ無効にして原因を見つける診断があります。
- **Java はおまかせ**: Minecraft のバージョンごとに適した Java を探し、なければダウンロードします。
- **ゲームのまわりのことも**: ワールド、スクリーンショット、ログ、プレイ時間、スキンとマント、フレンドとチャット、テーマ。

## スクリーンショット

| バージョン | ブラウズ |
|---|---|
| <img src="../../.github/media/Versions.png" alt="バージョン" /> | <img src="../../.github/media/Browse.png" alt="ブラウズ" /> |
| **ワードローブ** | **設定** |
| <img src="../../.github/media/Wardrobe.png" alt="ワードローブ" /> | <img src="../../.github/media/Settings.png" alt="設定" /> |

## インストール

[公式サイト](https://polyfrost.org/projects/oneclient)または [GitHub の最新リリース](https://github.com/Polyfrost/OneLauncher/releases/latest)から OneClient をダウンロードしてください。

| システム | アーキテクチャ | ダウンロード |
|---|---|---|
| Windows | x86_64, ARM64 | インストーラー 🔄 |
| macOS | Intel, Apple Silicon | DMG 🔄, App Bundle 🔄 |
| Linux | x86_64 | AppImage 🔄, DEB, RPM, Flatpak, [COPR](https://copr.fedorainfracloud.org/coprs/polyfrost/OneClient/), [AUR](https://aur.archlinux.org/packages/oneclient-bin) |

> 🔄 OneClient が自動で更新されます。そのほかの Linux 用パッケージは、パッケージマネージャーか新しいファイルのインストールで更新します。

<details>
<summary><b>Flatpak</b></summary>

ほとんどのデスクトップ環境では `.flatpak` ファイルをダブルクリックするだけです。ターミナルでは、ダウンロードしたフォルダーで次を実行します。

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

`yay` などの AUR ヘルパーを使う場合:

```sh
yay -S oneclient-bin
```

</details>

## 初回起動

1. OneClient を開き、Minecraft: Java Edition を所有している Microsoft アカウントでサインインします。
2. ゲームデータの保存先を選びます。あとから設定で変更できます。
3. 使いたいバンドルを選び、以前の Minecraft のファイルがあれば取り込みます。
4. ホーム画面でバージョンを選んで起動します。初回はゲームをダウンロードするため、2 回目以降より時間がかかります。

## コマンドライン

ランチャーがインスタンスに対して行う操作は、ターミナルからも行えます。[最新リリース](https://github.com/Polyfrost/OneLauncher/releases/latest)からお使いのシステム用の `oneclient-cli` をダウンロードし、名前を `oneclient` に変えてください。コマンドラインではインスタンスを cluster と呼びます。

```sh
oneclient clusters list
oneclient clusters create "Survival" --version 1.21.1 --loader fabric
oneclient cluster "Survival" package add sodium
oneclient cluster "Survival" launch
oneclient --help
```

## よくある質問

**Minecraft を持っている必要はありますか？**

はい。OneClient は Microsoft アカウントでサインインし、Minecraft: Java Edition の所有が必要です。

**Java のインストールは必要ですか？**

いいえ。適した Java があればそれを使い、なければダウンロードします。

**今のランチャーも使い続けられますか？**

はい。取り込みではインスタンスがコピーされ、元のものはそのまま残ります。

**ゲームがクラッシュします。どうすればいいですか？**

クラッシュ後に OneClient が表示する説明を読んでください。MOD の名前が出ていなければ、インスタンスの設定から MOD の診断を始めてください。

**質問やバグ報告はどこでできますか？**

[Discord](https://discord.com/invite/polyfrost) で質問するか、バグなら [issue](https://github.com/Polyfrost/OneLauncher/issues) を作成してください。どちらの場合も `oneclient info` の出力が役に立ちます。

## 開発

OneClient はすべて Rust で書かれており、Rust 1.97 以降が必要です。プロジェクトの構成、パッケージング、バージョン管理は[英語版 README](../../README.md#development) にあります。

```sh
git clone https://github.com/Polyfrost/OneLauncher
cd OneLauncher
cargo run -p oneclient_app
```

コード、バグ報告、翻訳を歓迎します。先に[コントリビューションガイド](../../CONTRIBUTING.md)をお読みください。

## コード署名

このプログラムは [SignPath.io](https://signpath.io?utm_source=foundation&utm_medium=github&utm_campaign=0install) の無料コード署名と、[SignPath Foundation](https://signpath.org?utm_source=foundation&utm_medium=github&utm_campaign=0install) の証明書を使用しています。オープンソースソフトウェアへの貢献に深く感謝します。

## ライセンス

OneClient は [GNU General Public License バージョン 3](../../LICENSE) で公開されています。Polyfrost のブランドと一部の同梱ファイルには個別の条件があり、[ATTRIBUTION.md](../../ATTRIBUTION.md) に記載されています。
