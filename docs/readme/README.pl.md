<div align="center">

<img src="../../.github/media/RepoBanner.png" alt="OneClient" />

# OneClient

Launcher Minecrafta o otwartym kodzie źródłowym, w którym wersje, mody i ustawienia są gotowe jednym kliknięciem.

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
<b>Polski</b> ·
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
> To jest tłumaczenie. Wersją wzorcową jest [wersja angielska](../../README.md). Widzisz błąd? Otwórz pull request z poprawką.

OneClient to launcher Minecraft: Java Edition tworzony przez [Polyfrost](https://polyfrost.org). Wybierasz wersję Minecrafta, a on przygotowuje loader, Javę i sprawdzony zestaw modów. Możesz też tworzyć własne instancje, instalować paczki modów i przenieść to, co masz już w innym launcherze.

<img src="../../.github/media/Home.png" alt="Ekran główny" />

## Funkcje

- **Gotowe do gry**: wersje OneClient zawierają zestawy skonfigurowanych modów, które są na bieżąco aktualizowane. Dodatkowe zestawy są opcjonalne.
- **Własne instancje**: twórz je z Fabric, Forge, NeoForge, Quilt, Ornithe albo bez loadera.
- **Mody, paczki zasobów i shadery**: przeszukuj Modrinth i CurseForge w launcherze, instaluj razem z zależnościami i aktualizuj na miejscu.
- **Paczki modów**: instaluj je z Modrinth, CurseForge, pliku `.mrpack` lub pliku `.zip` z CurseForge i eksportuj własne.
- **Zabierz swoje rzeczy**: importuj instancje z Prism Launchera, PolyMC, MultiMC i Modrinth App albo pliki z oficjalnego launchera.
- **Udostępnianie i synchronizacja**: wyślij znajomym kod z dokładnie twoją konfiguracją albo utrzymuj te same instancje na wszystkich komputerach.
- **Pomoc przy awariach**: wyjaśnienia typowych awarii oraz diagnostyka, która znajduje winnego moda, wyłączając za każdym razem połowę z nich.
- **Java bez kłopotów**: właściwa Java dla każdej wersji Minecrafta jest wyszukiwana lub pobierana za ciebie.
- **Wszystko wokół gry**: światy, zrzuty ekranu, logi, czas gry, skiny i peleryny, znajomi i czat oraz motywy.

## Zrzuty ekranu

| Wersje | Przeglądaj |
|---|---|
| <img src="../../.github/media/Versions.png" alt="Wersje" /> | <img src="../../.github/media/Browse.png" alt="Przeglądaj" /> |
| **Garderoba** | **Ustawienia** |
| <img src="../../.github/media/Wardrobe.png" alt="Garderoba" /> | <img src="../../.github/media/Settings.png" alt="Ustawienia" /> |

## Instalacja

Pobierz OneClient z [naszej strony](https://polyfrost.org/projects/oneclient) albo z [najnowszego wydania na GitHubie](https://github.com/Polyfrost/OneLauncher/releases/latest).

| System | Architektura | Pliki do pobrania |
|---|---|---|
| Windows | x86_64, ARM64 | Instalator 🔄 |
| macOS | Intel, Apple Silicon | DMG 🔄, App Bundle 🔄 |
| Linux | x86_64 | AppImage 🔄, DEB, RPM, Flatpak, [COPR](https://copr.fedorainfracloud.org/coprs/polyfrost/OneClient/), [AUR](https://aur.archlinux.org/packages/oneclient-bin) |

> 🔄 OneClient aktualizuje się sam. Pozostałe pakiety dla Linuksa aktualizuje menedżer pakietów albo instalacja nowego pliku.

<details>
<summary><b>Flatpak</b></summary>

W większości środowisk graficznych wystarczy dwukrotnie kliknąć plik `.flatpak`. W terminalu, w folderze z pobranym plikiem:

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

Za pomocą narzędzia AUR, na przykład `yay`:

```sh
yay -S oneclient-bin
```

</details>

## Pierwsze uruchomienie

1. Otwórz OneClient i zaloguj się na konto Microsoft, do którego przypisany jest Minecraft: Java Edition.
2. Wybierz miejsce na dane gry. Możesz je później zmienić w ustawieniach.
3. Zaznacz zestawy, które chcesz mieć, i zaimportuj stare pliki Minecrafta, jeśli je masz.
4. Wybierz wersję na ekranie głównym i ją uruchom. Za pierwszym razem gra jest pobierana, więc trwa to dłużej niż później.

## Wiersz poleceń

To, co launcher robi z instancjami, jest też dostępne w terminalu. Pobierz plik `oneclient-cli` dla swojego systemu z [najnowszego wydania](https://github.com/Polyfrost/OneLauncher/releases/latest) i zmień jego nazwę na `oneclient`. W wierszu poleceń instancja nazywa się cluster.

```sh
oneclient clusters list
oneclient clusters create "Survival" --version 1.21.1 --loader fabric
oneclient cluster "Survival" package add sodium
oneclient cluster "Survival" launch
oneclient --help
```

## Pytania

**Czy muszę mieć Minecrafta?**

Tak. OneClient loguje się na twoje konto Microsoft i wymaga posiadania Minecraft: Java Edition.

**Czy muszę instalować Javę?**

Nie. OneClient użyje odpowiedniej Javy, jeśli ją masz, a jeśli nie, pobierze ją.

**Czy mogę zachować obecny launcher?**

Tak. Import kopiuje instancje, a oryginały zostają na swoim miejscu.

**Gra się wyłącza. Co teraz?**

Przeczytaj wyjaśnienie, które OneClient pokazuje po awarii. Jeśli nie wskazuje moda, uruchom diagnostykę modów w ustawieniach instancji.

**Gdzie szukać pomocy lub zgłosić błąd?**

Zapytaj na [Discordzie](https://discord.com/invite/polyfrost) albo otwórz [zgłoszenie](https://github.com/Polyfrost/OneLauncher/issues), jeśli to błąd. W obu przypadkach pomaga nam wynik polecenia `oneclient info`.

## Rozwój

OneClient jest w całości napisany w Ruście i wymaga Rusta 1.97 lub nowszego. Strukturę projektu, tworzenie pakietów i wersjonowanie opisuje [angielskie README](../../README.md#development).

```sh
git clone https://github.com/Polyfrost/OneLauncher
cd OneLauncher
cargo run -p oneclient_app
```

Kod, zgłoszenia błędów i tłumaczenia są mile widziane. Najpierw przeczytaj [zasady współtworzenia](../../CONTRIBUTING.md).

## Podpis kodu

Ten program korzysta z darmowego podpisywania kodu od [SignPath.io](https://signpath.io?utm_source=foundation&utm_medium=github&utm_campaign=0install) oraz certyfikatu od [SignPath Foundation](https://signpath.org?utm_source=foundation&utm_medium=github&utm_campaign=0install). Bardzo dziękujemy za ich wkład w otwarte oprogramowanie!

## Licencja

OneClient jest objęty [Powszechną Licencją Publiczną GNU, wersja 3](../../LICENSE). Marka Polyfrost i część dołączonych plików mają własne warunki, wymienione w [ATTRIBUTION.md](../../ATTRIBUTION.md).
