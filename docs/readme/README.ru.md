<div align="center">

<img src="../../.github/media/RepoBanner.png" alt="OneClient" />

# OneClient

Лаунчер Minecraft с открытым исходным кодом, где версии, моды и настройки готовы в один клик.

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
<b>Русский</b> ·
<a href="README.sv.md">Svenska</a> ·
<a href="README.tr.md">Türkçe</a> ·
<a href="README.uk.md">Українська</a> ·
<a href="README.vi.md">Tiếng Việt</a> ·
<a href="README.zh-CN.md">简体中文</a> ·
<a href="README.zh-TW.md">繁體中文</a>

</div>

> [!NOTE]
> Это перевод. Основной считается [английская версия](../../README.md). Нашли ошибку? Откройте pull request с исправлением.

OneClient — это лаунчер Minecraft: Java Edition от [Polyfrost](https://polyfrost.org). Выберите версию Minecraft, и он сам подготовит загрузчик, Java и проверенный набор модов. Можно также создавать свои сборки, устанавливать модпаки и переносить то, что уже есть в другом лаунчере.

<img src="../../.github/media/Home.png" alt="Главный экран" />

## Возможности

- **Сразу в игру**: версии OneClient включают наборы уже настроенных модов, которые обновляются. Дополнительные наборы необязательны.
- **Свои сборки**: создавайте их с Fabric, Forge, NeoForge, Quilt, Ornithe или совсем без загрузчика.
- **Моды, наборы ресурсов и шейдеры**: ищите на Modrinth и CurseForge прямо в лаунчере, устанавливайте вместе с зависимостями и обновляйте там же.
- **Модпаки**: устанавливайте с Modrinth, CurseForge, из файла `.mrpack` или `.zip` с CurseForge и экспортируйте свои.
- **Перенос данных**: импортируйте сборки из Prism Launcher, PolyMC, MultiMC и Modrinth App или файлы официального лаунчера.
- **Обмен и синхронизация**: отправьте друзьям код с вашей точной сборкой или держите сборки одинаковыми на всех своих компьютерах.
- **Помощь при вылетах**: объяснения частых вылетов и диагностика, которая находит виновный мод, отключая их по половинам.
- **Java без хлопот**: подходящая Java для каждой версии Minecraft будет найдена или скачана за вас.
- **Всё вокруг игры**: миры, скриншоты, логи, время в игре, скины и плащи, друзья и чат, а также темы.

## Скриншоты

| Версии | Обзор |
|---|---|
| <img src="../../.github/media/Versions.png" alt="Версии" /> | <img src="../../.github/media/Browse.png" alt="Обзор" /> |
| **Гардероб** | **Настройки** |
| <img src="../../.github/media/Wardrobe.png" alt="Гардероб" /> | <img src="../../.github/media/Settings.png" alt="Настройки" /> |

## Установка

Скачайте OneClient с [нашего сайта](https://polyfrost.org/projects/oneclient) или из [последнего релиза на GitHub](https://github.com/Polyfrost/OneLauncher/releases/latest).

| Система | Архитектура | Загрузки |
|---|---|---|
| Windows | x86_64, ARM64 | Установщик 🔄 |
| macOS | Intel, Apple Silicon | DMG 🔄, App Bundle 🔄 |
| Linux | x86_64 | AppImage 🔄, DEB, RPM, Flatpak, [COPR](https://copr.fedorainfracloud.org/coprs/polyfrost/OneClient/), [AUR](https://aur.archlinux.org/packages/oneclient-bin) |

> 🔄 OneClient обновляется сам. Остальные пакеты для Linux обновляются через менеджер пакетов или установкой нового файла.

<details>
<summary><b>Flatpak</b></summary>

В большинстве окружений достаточно дважды щёлкнуть по файлу `.flatpak`. В терминале, в папке с загрузкой:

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

С помощником AUR, например `yay`:

```sh
yay -S oneclient-bin
```

</details>

## Первый запуск

1. Откройте OneClient и войдите в учётную запись Microsoft, на которой куплен Minecraft: Java Edition.
2. Выберите, где хранить данные игры. Позже это можно изменить в настройках.
3. Отметьте нужные наборы и импортируйте старые файлы Minecraft, если они есть.
4. Выберите версию на главном экране и запустите её. В первый раз игра скачивается, поэтому запуск дольше последующих.

## Командная строка

Всё, что лаунчер делает со сборками, доступно и в терминале. Скачайте файл `oneclient-cli` для своей системы из [последнего релиза](https://github.com/Polyfrost/OneLauncher/releases/latest) и переименуйте его в `oneclient`. В командной строке сборка называется cluster.

```sh
oneclient clusters list
oneclient clusters create "Survival" --version 1.21.1 --loader fabric
oneclient cluster "Survival" package add sodium
oneclient cluster "Survival" launch
oneclient --help
```

## Вопросы

**Нужно ли покупать Minecraft?**

Да. OneClient входит через вашу учётную запись Microsoft, и на ней должен быть Minecraft: Java Edition.

**Нужно ли устанавливать Java?**

Нет. OneClient использует подходящую Java, если она есть, а если нет, скачает её.

**Можно ли оставить текущий лаунчер?**

Да. При импорте сборки копируются, а оригиналы остаются на месте.

**Игра вылетает. Что делать?**

Прочитайте объяснение, которое OneClient показывает после вылета. Если мод в нём не назван, запустите диагностику модов в настройках сборки.

**Где получить помощь или сообщить об ошибке?**

Спросите в [Discord](https://discord.com/invite/polyfrost) или откройте [issue](https://github.com/Polyfrost/OneLauncher/issues), если это ошибка. В обоих случаях поможет вывод команды `oneclient info`.

## Разработка

OneClient полностью написан на Rust и требует Rust 1.97 или новее. Структура проекта, создание пакетов и версионирование описаны в [английском README](../../README.md#development).

```sh
git clone https://github.com/Polyfrost/OneLauncher
cd OneLauncher
cargo run -p oneclient_app
```

Мы рады коду, сообщениям об ошибках и переводам. Сначала прочитайте [руководство для участников](../../CONTRIBUTING.md).

## Подпись кода

Эта программа использует бесплатную подпись кода от [SignPath.io](https://signpath.io?utm_source=foundation&utm_medium=github&utm_campaign=0install) и сертификат от [SignPath Foundation](https://signpath.org?utm_source=foundation&utm_medium=github&utm_campaign=0install). Большое спасибо им за вклад в открытое ПО!

## Лицензия

OneClient распространяется по [GNU General Public License версии 3](../../LICENSE). Для бренда Polyfrost и некоторых включённых файлов действуют свои условия, они перечислены в [ATTRIBUTION.md](../../ATTRIBUTION.md).
