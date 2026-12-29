<div align="center">

<img src="../../.github/media/RepoBanner.png" alt="OneClient" />

# OneClient

Launcher Minecraft sumber terbuka dengan versi, mod, dan pengaturan yang siap dalam satu klik.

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
<b>Bahasa Indonesia</b> ·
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
<a href="README.zh-TW.md">繁體中文</a>

</div>

> [!NOTE]
> Ini adalah terjemahan. Acuannya adalah [versi bahasa Inggris](../../README.md). Menemukan kesalahan? Buka pull request berisi perbaikannya.

OneClient adalah launcher Minecraft: Java Edition buatan [Polyfrost](https://polyfrost.org). Pilih versi Minecraft, lalu loader, Java, dan kumpulan mod yang sudah diuji akan disiapkan untukmu. Kamu juga bisa membuat instance sendiri, memasang modpack, dan membawa apa yang sudah kamu punya dari launcher lain.

<img src="../../.github/media/Home.png" alt="Layar beranda" />

## Fitur

- **Siap dimainkan**: versi OneClient berisi bundel mod yang sudah diatur dan terus diperbarui. Bundel tambahan bersifat opsional.
- **Instance milikmu sendiri**: buat dengan Fabric, Forge, NeoForge, Quilt, Ornithe, atau tanpa loader.
- **Mod, paket sumber daya, dan shader**: cari di Modrinth dan CurseForge dari dalam launcher, pasang beserta dependensinya, dan perbarui di tempat yang sama.
- **Modpack**: pasang dari Modrinth, CurseForge, berkas `.mrpack`, atau `.zip` CurseForge, dan ekspor buatanmu sendiri.
- **Bawa barang-barangmu**: impor instance dari Prism Launcher, PolyMC, MultiMC, dan Modrinth App, atau berkasmu dari launcher resmi.
- **Berbagi dan sinkronisasi**: kirim kode berisi pengaturan yang persis sama ke teman, atau samakan instance di semua komputermu.
- **Bantuan saat crash**: penjelasan untuk crash yang umum, serta diagnosis yang menemukan mod penyebabnya dengan mematikan separuh mod setiap kali.
- **Java diurus untukmu**: Java yang tepat untuk setiap versi Minecraft dicari atau diunduh otomatis.
- **Semua hal di sekitar permainan**: dunia, tangkapan layar, log, waktu bermain, skin dan jubah, teman dan obrolan, serta tema.

## Tangkapan layar

| Versi | Jelajahi |
|---|---|
| <img src="../../.github/media/Versions.png" alt="Versi" /> | <img src="../../.github/media/Browse.png" alt="Jelajahi" /> |
| **Lemari pakaian** | **Pengaturan** |
| <img src="../../.github/media/Wardrobe.png" alt="Lemari pakaian" /> | <img src="../../.github/media/Settings.png" alt="Pengaturan" /> |

## Pemasangan

Unduh OneClient dari [situs kami](https://polyfrost.org/projects/oneclient) atau dari [rilis GitHub terbaru](https://github.com/Polyfrost/OneLauncher/releases/latest).

| Sistem | Arsitektur | Unduhan |
|---|---|---|
| Windows | x86_64, ARM64 | Penginstal 🔄 |
| macOS | Intel, Apple Silicon | DMG 🔄, App Bundle 🔄 |
| Linux | x86_64 | AppImage 🔄, DEB, RPM, Flatpak, [COPR](https://copr.fedorainfracloud.org/coprs/polyfrost/OneClient/), [AUR](https://aur.archlinux.org/packages/oneclient-bin) |

> 🔄 OneClient memperbarui dirinya sendiri. Paket Linux lainnya diperbarui lewat manajer paket atau dengan memasang berkas baru.

<details>
<summary><b>Flatpak</b></summary>

Di sebagian besar desktop, cukup klik dua kali berkas `.flatpak`. Dari terminal, di folder unduhan:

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

Dengan alat bantu AUR seperti `yay`:

```sh
yay -S oneclient-bin
```

</details>

## Pertama kali dijalankan

1. Buka OneClient dan masuk dengan akun Microsoft yang memiliki Minecraft: Java Edition.
2. Pilih tempat menyimpan data permainan. Ini bisa diubah nanti di pengaturan.
3. Pilih bundel yang kamu mau dan impor berkas Minecraft lama jika ada.
4. Pilih versi di layar beranda lalu jalankan. Pertama kali permainan akan diunduh, jadi lebih lama dari berikutnya.

## Baris perintah

Yang dilakukan launcher pada instance juga bisa dilakukan dari terminal. Unduh berkas `oneclient-cli` untuk sistemmu dari [rilis terbaru](https://github.com/Polyfrost/OneLauncher/releases/latest) dan ganti namanya menjadi `oneclient`. Di baris perintah, instance disebut cluster.

```sh
oneclient clusters list
oneclient clusters create "Survival" --version 1.21.1 --loader fabric
oneclient cluster "Survival" package add sodium
oneclient cluster "Survival" launch
oneclient --help
```

## Pertanyaan

**Apakah saya harus punya Minecraft?**

Ya. OneClient masuk dengan akun Microsoft kamu dan membutuhkan Minecraft: Java Edition.

**Apakah saya harus memasang Java?**

Tidak. OneClient memakai Java yang cocok jika ada dan mengunduhnya jika tidak ada.

**Bolehkah saya tetap memakai launcher yang sekarang?**

Boleh. Impor menyalin instance kamu dan yang asli tetap di tempatnya.

**Permainan saya crash. Bagaimana?**

Baca penjelasan yang ditampilkan OneClient setelah crash. Jika nama modnya tidak disebut, mulai diagnosis mod di pengaturan instance.

**Di mana saya bisa minta bantuan atau melaporkan bug?**

Tanya di [Discord](https://discord.com/invite/polyfrost) atau buka [issue](https://github.com/Polyfrost/OneLauncher/issues) untuk bug. Keluaran `oneclient info` membantu kami untuk keduanya.

## Pengembangan

OneClient sepenuhnya ditulis dalam Rust dan membutuhkan Rust 1.97 atau lebih baru. Struktur proyek, pemaketan, dan pengaturan versi dijelaskan di [README bahasa Inggris](../../README.md#development).

```sh
git clone https://github.com/Polyfrost/OneLauncher
cd OneLauncher
cargo run -p oneclient_app
```

Kode, laporan bug, dan terjemahan kami sambut dengan senang hati. Baca dulu [panduan kontribusi](../../CONTRIBUTING.md).

## Penandatanganan kode

Program ini memakai penandatanganan kode gratis dari [SignPath.io](https://signpath.io?utm_source=foundation&utm_medium=github&utm_campaign=0install) dan sertifikat dari [SignPath Foundation](https://signpath.org?utm_source=foundation&utm_medium=github&utm_campaign=0install). Terima kasih banyak atas kontribusi mereka untuk perangkat lunak sumber terbuka!

## Lisensi

OneClient dilisensikan di bawah [GNU General Public License versi 3](../../LICENSE). Merek Polyfrost dan beberapa berkas yang disertakan memiliki ketentuan sendiri, tercantum di [ATTRIBUTION.md](../../ATTRIBUTION.md).
