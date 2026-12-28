<div align="center">

<img src="../../.github/media/RepoBanner.png" alt="OneClient" />

# OneClient

开源的 Minecraft 启动器，版本、模组和设置一键就绪。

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
<b>简体中文</b> ·
<a href="README.zh-TW.md">繁體中文</a>

</div>

> [!NOTE]
> 本文为翻译版本，以[英文版](../../README.md)为准。发现错误？欢迎提交 pull request 修正。

OneClient 是 [Polyfrost](https://polyfrost.org) 开发的 Minecraft: Java Edition 启动器。选择一个 Minecraft 版本，它就会为你准备好加载器、Java 和一组经过测试的模组。你也可以创建自己的实例、安装整合包，或者把其他启动器里的内容带过来。

<img src="../../.github/media/Home.png" alt="主页" />

## 功能

- **开箱即玩**: OneClient 版本自带已配置好并持续更新的模组包，额外的模组包可自由选择。
- **自己的实例**: 可使用 Fabric、Forge、NeoForge、Quilt、Ornithe，也可以不用加载器。
- **模组、资源包和光影**: 在启动器内搜索 Modrinth 和 CurseForge，连同依赖一起安装，并直接更新。
- **整合包**: 可从 Modrinth、CurseForge、`.mrpack` 或 CurseForge 的 `.zip` 安装，也可以导出自己的整合包。
- **带上你的内容**: 从 Prism Launcher、PolyMC、MultiMC 和 Modrinth App 导入实例，或导入官方启动器的文件。
- **分享与同步**: 把与你完全相同的配置用一个代码发给朋友，或让所有电脑上的实例保持一致。
- **崩溃帮助**: 解释常见的崩溃原因，并通过每次停用一半模组来找出有问题的那个。
- **自动处理 Java**: 为每个 Minecraft 版本找到或下载合适的 Java。
- **游戏之外的一切**: 世界、截图、日志、游戏时长、皮肤和披风、好友和聊天，以及主题。

## 截图

| 版本 | 浏览 |
|---|---|
| <img src="../../.github/media/Versions.png" alt="版本" /> | <img src="../../.github/media/Browse.png" alt="浏览" /> |
| **衣柜** | **设置** |
| <img src="../../.github/media/Wardrobe.png" alt="衣柜" /> | <img src="../../.github/media/Settings.png" alt="设置" /> |

## 安装

从[我们的网站](https://polyfrost.org/projects/oneclient)或 [GitHub 最新发布](https://github.com/Polyfrost/OneLauncher/releases/latest)下载 OneClient。

| 系统 | 架构 | 下载 |
|---|---|---|
| Windows | x86_64, ARM64 | 安装程序 🔄 |
| macOS | Intel, Apple Silicon | DMG 🔄, App Bundle 🔄 |
| Linux | x86_64 | AppImage 🔄, DEB, RPM, Flatpak, [COPR](https://copr.fedorainfracloud.org/coprs/polyfrost/OneClient/), [AUR](https://aur.archlinux.org/packages/oneclient-bin) |

> 🔄 OneClient 会自动更新。其他 Linux 软件包通过包管理器更新，或安装新的文件。

<details>
<summary><b>Flatpak</b></summary>

在大多数桌面环境中，双击 `.flatpak` 文件即可安装。也可以在下载目录中打开终端执行：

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

使用 `yay` 等 AUR 助手：

```sh
yay -S oneclient-bin
```

</details>

## 首次启动

1. 打开 OneClient，用拥有 Minecraft: Java Edition 的 Microsoft 账户登录。
2. 选择游戏数据的存放位置，之后可以在设置中更改。
3. 选择需要的模组包，如果有旧的 Minecraft 文件也可以导入。
4. 在主页选择一个版本并启动。第一次会下载游戏，所以比之后要久一些。

## 命令行

启动器对实例的操作也可以在终端中完成。从[最新发布](https://github.com/Polyfrost/OneLauncher/releases/latest)下载适合你系统的 `oneclient-cli` 文件，并重命名为 `oneclient`。在命令行中，实例称为 cluster。

```sh
oneclient clusters list
oneclient clusters create "Survival" --version 1.21.1 --loader fabric
oneclient cluster "Survival" package add sodium
oneclient cluster "Survival" launch
oneclient --help
```

## 常见问题

**需要拥有 Minecraft 吗？**

需要。OneClient 使用你的 Microsoft 账户登录，并要求拥有 Minecraft: Java Edition。

**需要安装 Java 吗？**

不需要。如果已有合适的 Java，OneClient 会直接使用，没有则会下载。

**可以保留现在的启动器吗？**

可以。导入时会复制实例，原来的文件不会移动。

**游戏崩溃了怎么办？**

先看 OneClient 在崩溃后显示的说明。如果没有指出是哪个模组，就在实例设置中启动模组诊断。

**在哪里寻求帮助或报告错误？**

可以在 [Discord](https://discord.com/invite/polyfrost) 提问，如果是错误请提交 [issue](https://github.com/Polyfrost/OneLauncher/issues)。附上 `oneclient info` 的输出会很有帮助。

## 开发

OneClient 完全使用 Rust 编写，需要 Rust 1.97 或更高版本。项目结构、打包和版本管理请参阅[英文 README](../../README.md#development)。

```sh
git clone https://github.com/Polyfrost/OneLauncher
cd OneLauncher
cargo run -p oneclient_app
```

欢迎贡献代码、报告错误和参与翻译。请先阅读[贡献指南](../../CONTRIBUTING.md)。

## 代码签名

本程序使用 [SignPath.io](https://signpath.io?utm_source=foundation&utm_medium=github&utm_campaign=0install) 提供的免费代码签名，以及 [SignPath Foundation](https://signpath.org?utm_source=foundation&utm_medium=github&utm_campaign=0install) 颁发的证书。非常感谢他们对开源软件的贡献！

## 许可证

OneClient 采用 [GNU 通用公共许可证第 3 版](../../LICENSE)。Polyfrost 品牌和部分附带文件有各自的条款，详见 [ATTRIBUTION.md](../../ATTRIBUTION.md)。
