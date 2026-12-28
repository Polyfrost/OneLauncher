<div align="center">

<img src="../../.github/media/RepoBanner.png" alt="OneClient" />

# OneClient

버전, 모드, 설정을 클릭 한 번으로 준비하는 오픈 소스 Minecraft 런처입니다.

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
<b>한국어</b> ·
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
> 이 문서는 번역본이며 [영어판](../../README.md)이 기준입니다. 오류를 발견하셨나요? 수정 내용을 담아 pull request를 열어 주세요.

OneClient는 [Polyfrost](https://polyfrost.org)가 만든 Minecraft: Java Edition 런처입니다. Minecraft 버전을 고르면 로더와 Java, 검증된 모드 모음을 알아서 준비합니다. 직접 인스턴스를 만들거나 모드팩을 설치하고, 다른 런처에 있던 것을 가져올 수도 있습니다.

<img src="../../.github/media/Home.png" alt="홈 화면" />

## 기능

- **바로 플레이**: OneClient 버전에는 설정이 끝나 있고 계속 업데이트되는 모드 번들이 들어 있습니다. 추가 번들은 선택 사항입니다.
- **나만의 인스턴스**: Fabric, Forge, NeoForge, Quilt, Ornithe로 만들거나 로더 없이 만들 수 있습니다.
- **모드, 리소스 팩, 셰이더**: 런처 안에서 Modrinth와 CurseForge를 검색하고, 필요한 의존성까지 함께 설치하고, 바로 업데이트하세요.
- **모드팩**: Modrinth, CurseForge, `.mrpack` 파일, CurseForge `.zip` 파일에서 설치하고 직접 만든 모드팩을 내보낼 수 있습니다.
- **기존 데이터 가져오기**: Prism Launcher, PolyMC, MultiMC, Modrinth App의 인스턴스나 공식 런처의 파일을 가져오세요.
- **공유와 동기화**: 똑같은 구성을 코드로 친구에게 보내거나, 모든 컴퓨터에서 인스턴스를 똑같이 유지하세요.
- **충돌 해결 도움**: 흔한 충돌의 원인을 설명하고, 모드를 절반씩 꺼 보며 문제의 모드를 찾는 진단을 제공합니다.
- **Java 자동 관리**: Minecraft 버전마다 알맞은 Java를 찾거나 내려받습니다.
- **게임을 둘러싼 모든 것**: 세계, 스크린샷, 로그, 플레이 시간, 스킨과 망토, 친구와 채팅, 테마.

## 스크린샷

| 버전 | 둘러보기 |
|---|---|
| <img src="../../.github/media/Versions.png" alt="버전" /> | <img src="../../.github/media/Browse.png" alt="둘러보기" /> |
| **옷장** | **설정** |
| <img src="../../.github/media/Wardrobe.png" alt="옷장" /> | <img src="../../.github/media/Settings.png" alt="설정" /> |

## 설치

[웹사이트](https://polyfrost.org/projects/oneclient)나 [GitHub 최신 릴리스](https://github.com/Polyfrost/OneLauncher/releases/latest)에서 OneClient를 내려받으세요.

| 시스템 | 아키텍처 | 다운로드 |
|---|---|---|
| Windows | x86_64, ARM64 | 설치 프로그램 🔄 |
| macOS | Intel, Apple Silicon | DMG 🔄, App Bundle 🔄 |
| Linux | x86_64 | AppImage 🔄, DEB, RPM, Flatpak, [COPR](https://copr.fedorainfracloud.org/coprs/polyfrost/OneClient/), [AUR](https://aur.archlinux.org/packages/oneclient-bin) |

> 🔄 OneClient가 스스로 업데이트합니다. 나머지 Linux 패키지는 패키지 관리자로 업데이트하거나 새 파일을 설치하면 됩니다.

<details>
<summary><b>Flatpak</b></summary>

대부분의 데스크톱에서는 `.flatpak` 파일을 두 번 클릭하면 됩니다. 터미널에서는 내려받은 폴더에서 실행하세요.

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

`yay` 같은 AUR 도우미를 사용하세요.

```sh
yay -S oneclient-bin
```

</details>

## 처음 실행하기

1. OneClient를 열고 Minecraft: Java Edition을 보유한 Microsoft 계정으로 로그인하세요.
2. 게임 데이터를 저장할 위치를 고르세요. 나중에 설정에서 바꿀 수 있습니다.
3. 원하는 번들을 고르고, 예전 Minecraft 파일이 있으면 가져오세요.
4. 홈 화면에서 버전을 골라 실행하세요. 처음에는 게임을 내려받으므로 다음부터보다 오래 걸립니다.

## 명령줄

런처가 인스턴스로 하는 일은 터미널에서도 할 수 있습니다. [최신 릴리스](https://github.com/Polyfrost/OneLauncher/releases/latest)에서 시스템에 맞는 `oneclient-cli` 파일을 내려받아 이름을 `oneclient`로 바꾸세요. 명령줄에서는 인스턴스를 cluster라고 부릅니다.

```sh
oneclient clusters list
oneclient clusters create "Survival" --version 1.21.1 --loader fabric
oneclient cluster "Survival" package add sodium
oneclient cluster "Survival" launch
oneclient --help
```

## 자주 묻는 질문

**Minecraft를 가지고 있어야 하나요?**

네. OneClient는 Microsoft 계정으로 로그인하며 Minecraft: Java Edition이 필요합니다.

**Java를 설치해야 하나요?**

아니요. 알맞은 Java가 있으면 그것을 쓰고, 없으면 내려받습니다.

**지금 쓰는 런처를 계속 써도 되나요?**

네. 가져오기는 인스턴스를 복사하며 원본은 그대로 남습니다.

**게임이 충돌해요. 어떻게 하나요?**

충돌 후 OneClient가 보여 주는 설명을 읽어 보세요. 모드 이름이 나오지 않으면 인스턴스 설정에서 모드 진단을 시작하세요.

**도움을 받거나 버그를 신고하려면 어디로 가야 하나요?**

[Discord](https://discord.com/invite/polyfrost)에서 질문하거나, 버그라면 [이슈](https://github.com/Polyfrost/OneLauncher/issues)를 열어 주세요. 두 경우 모두 `oneclient info` 출력이 도움이 됩니다.

## 개발

OneClient는 전부 Rust로 작성되었으며 Rust 1.97 이상이 필요합니다. 프로젝트 구조, 패키징, 버전 관리는 [영어 README](../../README.md#development)에 있습니다.

```sh
git clone https://github.com/Polyfrost/OneLauncher
cd OneLauncher
cargo run -p oneclient_app
```

코드, 버그 신고, 번역을 모두 환영합니다. 먼저 [기여 가이드](../../CONTRIBUTING.md)를 읽어 주세요.

## 코드 서명

이 프로그램은 [SignPath.io](https://signpath.io?utm_source=foundation&utm_medium=github&utm_campaign=0install)의 무료 코드 서명과 [SignPath Foundation](https://signpath.org?utm_source=foundation&utm_medium=github&utm_campaign=0install)의 인증서를 사용합니다. 오픈 소스 소프트웨어에 대한 기여에 깊이 감사드립니다!

## 라이선스

OneClient는 [GNU 일반 공중 사용 허가서 버전 3](../../LICENSE)에 따라 배포됩니다. Polyfrost 브랜드와 일부 포함된 파일에는 별도의 조건이 있으며 [ATTRIBUTION.md](../../ATTRIBUTION.md)에 나와 있습니다.
