<div align="center">

<img src="../../.github/media/RepoBanner.png" alt="OneClient" />

# OneClient

Лаунчер Minecraft з відкритим кодом, де версії, моди й налаштування готові в один клік.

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
<b>Українська</b> ·
<a href="README.vi.md">Tiếng Việt</a> ·
<a href="README.zh-CN.md">简体中文</a> ·
<a href="README.zh-TW.md">繁體中文</a>

</div>

> [!NOTE]
> Це переклад. Основною є [англійська версія](../../README.md). Помітили помилку? Відкрийте pull request із виправленням.

OneClient — це лаунчер Minecraft: Java Edition від [Polyfrost](https://polyfrost.org). Виберіть версію Minecraft, і він сам підготує завантажувач, Java та перевірений набір модів. Також можна створювати власні збірки, встановлювати модпаки й переносити те, що вже є в іншому лаунчері.

<img src="../../.github/media/Home.png" alt="Головний екран" />

## Можливості

- **Одразу до гри**: версії OneClient містять набори вже налаштованих модів, які оновлюються. Додаткові набори необов’язкові.
- **Власні збірки**: створюйте їх з Fabric, Forge, NeoForge, Quilt, Ornithe або зовсім без завантажувача.
- **Моди, набори ресурсів і шейдери**: шукайте на Modrinth і CurseForge просто в лаунчері, встановлюйте разом із залежностями й оновлюйте там само.
- **Модпаки**: встановлюйте з Modrinth, CurseForge, із файлу `.mrpack` або `.zip` від CurseForge та експортуйте власні.
- **Перенесення даних**: імпортуйте збірки з Prism Launcher, PolyMC, MultiMC і Modrinth App або файли офіційного лаунчера.
- **Обмін і синхронізація**: надішліть друзям код вашої точної збірки або тримайте збірки однаковими на всіх своїх комп’ютерах.
- **Допомога зі збоями**: пояснення поширених збоїв і діагностика, яка знаходить винний мод, вимикаючи їх по половині.
- **Java без клопоту**: відповідну Java для кожної версії Minecraft буде знайдено або завантажено за вас.
- **Усе навколо гри**: світи, знімки екрана, журнали, час у грі, скіни й плащі, друзі та чат, а також теми.

## Знімки екрана

| Версії | Огляд |
|---|---|
| <img src="../../.github/media/Versions.png" alt="Версії" /> | <img src="../../.github/media/Browse.png" alt="Огляд" /> |
| **Гардероб** | **Налаштування** |
| <img src="../../.github/media/Wardrobe.png" alt="Гардероб" /> | <img src="../../.github/media/Settings.png" alt="Налаштування" /> |

## Встановлення

Завантажте OneClient з [нашого сайту](https://polyfrost.org/projects/oneclient) або з [останнього релізу на GitHub](https://github.com/Polyfrost/OneLauncher/releases/latest).

| Система | Архітектура | Завантаження |
|---|---|---|
| Windows | x86_64, ARM64 | Інсталятор 🔄 |
| macOS | Intel, Apple Silicon | DMG 🔄, App Bundle 🔄 |
| Linux | x86_64 | AppImage 🔄, DEB, RPM, Flatpak, [COPR](https://copr.fedorainfracloud.org/coprs/polyfrost/OneClient/), [AUR](https://aur.archlinux.org/packages/oneclient-bin) |

> 🔄 OneClient оновлюється сам. Решта пакетів для Linux оновлюються через менеджер пакетів або встановленням нового файлу.

<details>
<summary><b>Flatpak</b></summary>

У більшості середовищ досить двічі клацнути файл `.flatpak`. У терміналі, у теці із завантаженням:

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

З помічником AUR, наприклад `yay`:

```sh
yay -S oneclient-bin
```

</details>

## Перший запуск

1. Відкрийте OneClient і ввійдіть в обліковий запис Microsoft, на якому є Minecraft: Java Edition.
2. Виберіть, де зберігати дані гри. Пізніше це можна змінити в налаштуваннях.
3. Позначте потрібні набори й імпортуйте старі файли Minecraft, якщо вони є.
4. Виберіть версію на головному екрані й запустіть її. Першого разу гра завантажується, тому це довше, ніж потім.

## Командний рядок

Усе, що лаунчер робить зі збірками, доступне й у терміналі. Завантажте файл `oneclient-cli` для своєї системи з [останнього релізу](https://github.com/Polyfrost/OneLauncher/releases/latest) і перейменуйте його на `oneclient`. У командному рядку збірка називається cluster.

```sh
oneclient clusters list
oneclient clusters create "Survival" --version 1.21.1 --loader fabric
oneclient cluster "Survival" package add sodium
oneclient cluster "Survival" launch
oneclient --help
```

## Запитання

**Чи потрібно мати Minecraft?**

Так. OneClient входить через ваш обліковий запис Microsoft, і на ньому має бути Minecraft: Java Edition.

**Чи потрібно встановлювати Java?**

Ні. OneClient використає відповідну Java, якщо вона є, а якщо немає, завантажить її.

**Чи можна залишити поточний лаунчер?**

Так. Під час імпорту збірки копіюються, а оригінали лишаються на місці.

**Гра вилітає. Що робити?**

Прочитайте пояснення, яке OneClient показує після збою. Якщо мод у ньому не названо, запустіть діагностику модів у налаштуваннях збірки.

**Де отримати допомогу чи повідомити про помилку?**

Запитайте в [Discord](https://discord.com/invite/polyfrost) або відкрийте [issue](https://github.com/Polyfrost/OneLauncher/issues), якщо це помилка. В обох випадках допоможе вивід команди `oneclient info`.

## Розробка

OneClient повністю написаний мовою Rust і потребує Rust 1.97 або новішої версії. Структуру проєкту, створення пакетів і версіонування описано в [англійському README](../../README.md#development).

```sh
git clone https://github.com/Polyfrost/OneLauncher
cd OneLauncher
cargo run -p oneclient_app
```

Ми раді коду, повідомленням про помилки й перекладам. Спершу прочитайте [настанови для учасників](../../CONTRIBUTING.md).

## Підпис коду

Ця програма використовує безкоштовний підпис коду від [SignPath.io](https://signpath.io?utm_source=foundation&utm_medium=github&utm_campaign=0install) і сертифікат від [SignPath Foundation](https://signpath.org?utm_source=foundation&utm_medium=github&utm_campaign=0install). Щиро дякуємо їм за внесок у відкрите ПЗ!

## Ліцензія

OneClient поширюється за [GNU General Public License версії 3](../../LICENSE). Для бренду Polyfrost і деяких доданих файлів діють власні умови, їх наведено в [ATTRIBUTION.md](../../ATTRIBUTION.md).
