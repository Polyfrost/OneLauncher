<div align="center">

<img src="../../.github/media/RepoBanner.png" alt="OneClient" />

# OneClient

開放原始碼的 Minecraft 啟動器，版本、模組和設定一鍵就緒。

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
<a href="README.sv.md">Svenska</a> ·
<a href="README.tr.md">Türkçe</a> ·
<a href="README.uk.md">Українська</a> ·
<a href="README.vi.md">Tiếng Việt</a> ·
<a href="README.zh-CN.md">简体中文</a> ·
<b>繁體中文</b>

</div>

> [!NOTE]
> 本文為翻譯版本，以[英文版](../../README.md)為準。發現錯誤？歡迎提交 pull request 修正。

OneClient 是 [Polyfrost](https://polyfrost.org) 開發的 Minecraft: Java Edition 啟動器。選擇一個 Minecraft 版本，它就會為你準備好載入器、Java 和一組經過測試的模組。你也可以建立自己的實例、安裝模組包，或把其他啟動器裡的內容帶過來。

<img src="../../.github/media/Home.png" alt="主畫面" />

## 功能

- **立即開玩**: OneClient 版本內含已設定好並持續更新的模組組合，額外的組合可自由選擇。
- **自己的實例**: 可使用 Fabric、Forge、NeoForge、Quilt、Ornithe，也可以不使用載入器。
- **模組、資源包和光影**: 在啟動器內搜尋 Modrinth 和 CurseForge，連同相依項目一起安裝，並直接更新。
- **模組包**: 可從 Modrinth、CurseForge、`.mrpack` 或 CurseForge 的 `.zip` 安裝，也可以匯出自己的模組包。
- **帶上你的內容**: 從 Prism Launcher、PolyMC、MultiMC 和 Modrinth App 匯入實例，或匯入官方啟動器的檔案。
- **分享與同步**: 用一組代碼把完全相同的設定傳給朋友，或讓所有電腦上的實例保持一致。
- **當機協助**: 說明常見的當機原因，並透過每次停用一半模組找出有問題的那個。
- **自動處理 Java**: 為每個 Minecraft 版本找到或下載合適的 Java。
- **遊戲之外的一切**: 世界、螢幕截圖、紀錄檔、遊玩時間、外觀和披風、好友和聊天，以及佈景主題。

## 螢幕截圖

| 版本 | 瀏覽 |
|---|---|
| <img src="../../.github/media/Versions.png" alt="版本" /> | <img src="../../.github/media/Browse.png" alt="瀏覽" /> |
| **衣櫃** | **設定** |
| <img src="../../.github/media/Wardrobe.png" alt="衣櫃" /> | <img src="../../.github/media/Settings.png" alt="設定" /> |

## 安裝

從[我們的網站](https://polyfrost.org/projects/oneclient)或 [GitHub 最新版本](https://github.com/Polyfrost/OneLauncher/releases/latest)下載 OneClient。

| 系統 | 架構 | 下載 |
|---|---|---|
| Windows | x86_64, ARM64 | 安裝程式 🔄 |
| macOS | Intel, Apple Silicon | DMG 🔄, App Bundle 🔄 |
| Linux | x86_64 | AppImage 🔄, DEB, RPM, Flatpak, [COPR](https://copr.fedorainfracloud.org/coprs/polyfrost/OneClient/), [AUR](https://aur.archlinux.org/packages/oneclient-bin) |

> 🔄 OneClient 會自動更新。其他 Linux 套件透過套件管理員更新，或安裝新的檔案。

<details>
<summary><b>Flatpak</b></summary>

在大多數桌面環境中，按兩下 `.flatpak` 檔案即可安裝。也可以在下載資料夾中開啟終端機執行：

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

使用 `yay` 等 AUR 輔助工具：

```sh
yay -S oneclient-bin
```

</details>

## 首次啟動

1. 開啟 OneClient，用擁有 Minecraft: Java Edition 的 Microsoft 帳戶登入。
2. 選擇遊戲資料的存放位置，之後可以在設定中變更。
3. 選擇需要的模組組合，如果有舊的 Minecraft 檔案也可以匯入。
4. 在主畫面選擇一個版本並啟動。第一次會下載遊戲，所以比之後久一些。

## 命令列

啟動器對實例的操作也可以在終端機中完成。從[最新版本](https://github.com/Polyfrost/OneLauncher/releases/latest)下載適合你系統的 `oneclient-cli` 檔案，並重新命名為 `oneclient`。在命令列中，實例稱為 cluster。

```sh
oneclient clusters list
oneclient clusters create "Survival" --version 1.21.1 --loader fabric
oneclient cluster "Survival" package add sodium
oneclient cluster "Survival" launch
oneclient --help
```

## 常見問題

**需要擁有 Minecraft 嗎？**

需要。OneClient 使用你的 Microsoft 帳戶登入，並要求擁有 Minecraft: Java Edition。

**需要安裝 Java 嗎？**

不需要。如果已有合適的 Java，OneClient 會直接使用，沒有則會下載。

**可以保留現在的啟動器嗎？**

可以。匯入時會複製實例，原本的檔案不會移動。

**遊戲當機了怎麼辦？**

先看 OneClient 在當機後顯示的說明。如果沒有指出是哪個模組，就在實例設定中啟動模組診斷。

**在哪裡尋求協助或回報錯誤？**

可以在 [Discord](https://discord.com/invite/polyfrost) 發問，如果是錯誤請提交 [issue](https://github.com/Polyfrost/OneLauncher/issues)。附上 `oneclient info` 的輸出會很有幫助。

## 開發

OneClient 完全使用 Rust 撰寫，需要 Rust 1.97 或更新版本。專案結構、封裝和版本管理請參閱[英文 README](../../README.md#development)。

```sh
git clone https://github.com/Polyfrost/OneLauncher
cd OneLauncher
cargo run -p oneclient_app
```

歡迎貢獻程式碼、回報錯誤和參與翻譯。請先閱讀[貢獻指南](../../CONTRIBUTING.md)。

## 程式碼簽章

本程式使用 [SignPath.io](https://signpath.io?utm_source=foundation&utm_medium=github&utm_campaign=0install) 提供的免費程式碼簽章，以及 [SignPath Foundation](https://signpath.org?utm_source=foundation&utm_medium=github&utm_campaign=0install) 核發的憑證。非常感謝他們對開放原始碼軟體的貢獻！

## 授權條款

OneClient 採用 [GNU 通用公共授權條款第 3 版](../../LICENSE)。Polyfrost 品牌和部分附帶檔案有各自的條款，詳見 [ATTRIBUTION.md](../../ATTRIBUTION.md)。
