<div align="center">

<img src="../../.github/media/RepoBanner.png" alt="OneClient" />

# OneClient

Sürümleri, modları ve ayarları tek tıkla hazır olan açık kaynaklı bir Minecraft başlatıcısı.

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
<b>Türkçe</b> ·
<a href="README.uk.md">Українська</a> ·
<a href="README.vi.md">Tiếng Việt</a> ·
<a href="README.zh-CN.md">简体中文</a> ·
<a href="README.zh-TW.md">繁體中文</a>

</div>

> [!NOTE]
> Bu bir çeviridir. Esas alınan metin [İngilizce sürümdür](../../README.md). Hata mı gördünüz? Düzeltmeyle bir pull request açın.

OneClient, [Polyfrost](https://polyfrost.org) tarafından geliştirilen bir Minecraft: Java Edition başlatıcısıdır. Bir Minecraft sürümü seçin; yükleyiciyi, Java’yı ve denenmiş bir mod setini sizin için hazırlasın. Kendi kurulumlarınızı oluşturabilir, mod paketleri yükleyebilir ve başka bir başlatıcıdaki dosyalarınızı taşıyabilirsiniz.

<img src="../../.github/media/Home.png" alt="Ana ekran" />

## Özellikler

- **Oynamaya hazır**: OneClient sürümleri, ayarları yapılmış ve güncel tutulan mod demetleriyle gelir. Ek demetler isteğe bağlıdır.
- **Kendi kurulumlarınız**: Fabric, Forge, NeoForge, Quilt, Ornithe ile veya yükleyici olmadan oluşturun.
- **Modlar, kaynak paketleri ve gölgelendiriciler**: Modrinth ve CurseForge’da başlatıcının içinden arayın, bağımlılıklarıyla yükleyin ve oradan güncelleyin.
- **Mod paketleri**: Modrinth’ten, CurseForge’dan, bir `.mrpack` dosyasından veya CurseForge `.zip` dosyasından yükleyin, kendi paketinizi dışa aktarın.
- **Dosyalarınızı getirin**: Prism Launcher, PolyMC, MultiMC ve Modrinth App kurulumlarını ya da resmî başlatıcıdaki dosyalarınızı içe aktarın.
- **Paylaşım ve eşitleme**: arkadaşlarınıza kurulumunuzun aynısını veren bir kod gönderin veya kurulumları tüm bilgisayarlarınızda aynı tutun.
- **Çökmelerde yardım**: sık görülen çökmeler için açıklamalar ve modları yarı yarıya kapatarak sorunlu olanı bulan bir tanılama.
- **Java sizin için halledilir**: her Minecraft sürümü için doğru Java bulunur veya indirilir.
- **Oyunun çevresindeki her şey**: dünyalar, ekran görüntüleri, günlükler, oynama süresi, görünümler ve pelerinler, arkadaşlar ve sohbet, temalar.

## Ekran görüntüleri

| Sürümler | Göz at |
|---|---|
| <img src="../../.github/media/Versions.png" alt="Sürümler" /> | <img src="../../.github/media/Browse.png" alt="Göz at" /> |
| **Gardırop** | **Ayarlar** |
| <img src="../../.github/media/Wardrobe.png" alt="Gardırop" /> | <img src="../../.github/media/Settings.png" alt="Ayarlar" /> |

## Kurulum

OneClient’ı [web sitemizden](https://polyfrost.org/projects/oneclient) veya [GitHub’daki son sürümden](https://github.com/Polyfrost/OneLauncher/releases/latest) indirin.

| Sistem | Mimari | İndirmeler |
|---|---|---|
| Windows | x86_64, ARM64 | Kurulum programı 🔄 |
| macOS | Intel, Apple Silicon | DMG 🔄, App Bundle 🔄 |
| Linux | x86_64 | AppImage 🔄, DEB, RPM, Flatpak, [COPR](https://copr.fedorainfracloud.org/coprs/polyfrost/OneClient/), [AUR](https://aur.archlinux.org/packages/oneclient-bin) |

> 🔄 OneClient kendini günceller. Diğer Linux paketleri, paket yöneticinizle veya yeni dosya yüklenerek güncellenir.

<details>
<summary><b>Flatpak</b></summary>

Çoğu masaüstünde `.flatpak` dosyasına çift tıklamak yeterlidir. Terminalde, dosyayı indirdiğiniz klasörde:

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

`yay` gibi bir AUR yardımcısıyla:

```sh
yay -S oneclient-bin
```

</details>

## İlk açılış

1. OneClient’ı açın ve Minecraft: Java Edition’a sahip Microsoft hesabıyla giriş yapın.
2. Oyun verilerinin nerede duracağını seçin. Bunu sonra ayarlardan değiştirebilirsiniz.
3. İstediğiniz demetleri seçin ve varsa eski Minecraft dosyalarınızı içe aktarın.
4. Ana ekranda bir sürüm seçip başlatın. İlk seferde oyun indirildiği için sonrakilerden daha uzun sürer.

## Komut satırı

Başlatıcının kurulumlarla yaptığı işler terminalden de yapılabilir. [Son sürümden](https://github.com/Polyfrost/OneLauncher/releases/latest) sisteminize uygun `oneclient-cli` dosyasını indirin ve adını `oneclient` olarak değiştirin. Komut satırında bir kuruluma cluster denir.

```sh
oneclient clusters list
oneclient clusters create "Survival" --version 1.21.1 --loader fabric
oneclient cluster "Survival" package add sodium
oneclient cluster "Survival" launch
oneclient --help
```

## Sorular

**Minecraft’a sahip olmam gerekiyor mu?**

Evet. OneClient, Microsoft hesabınızla giriş yapar ve Minecraft: Java Edition’a sahip olmanızı gerektirir.

**Java kurmam gerekiyor mu?**

Hayır. OneClient uygun bir Java varsa onu kullanır, yoksa indirir.

**Şimdiki başlatıcımı kullanmaya devam edebilir miyim?**

Evet. İçe aktarma kurulumlarınızı kopyalar, asılları yerinde kalır.

**Oyunum çöküyor. Ne yapmalıyım?**

OneClient’ın çökmeden sonra gösterdiği açıklamayı okuyun. Modun adı yazmıyorsa kurulum ayarlarından mod tanılamasını başlatın.

**Nereden yardım alırım veya hata bildiririm?**

[Discord](https://discord.com/invite/polyfrost) üzerinden sorun veya hata için bir [issue](https://github.com/Polyfrost/OneLauncher/issues) açın. `oneclient info` çıktısı ikisinde de işimize yarar.

## Geliştirme

OneClient tamamen Rust ile yazılmıştır ve Rust 1.97 veya üstünü gerektirir. Proje yapısı, paketleme ve sürümleme [İngilizce README](../../README.md#development) içinde anlatılır.

```sh
git clone https://github.com/Polyfrost/OneLauncher
cd OneLauncher
cargo run -p oneclient_app
```

Kod, hata bildirimi ve çeviri katkılarına açığız. Önce [katkı rehberini](../../CONTRIBUTING.md) okuyun.

## Kod imzalama

Bu program [SignPath.io](https://signpath.io?utm_source=foundation&utm_medium=github&utm_campaign=0install) tarafından sağlanan ücretsiz kod imzalamayı ve [SignPath Foundation](https://signpath.org?utm_source=foundation&utm_medium=github&utm_campaign=0install) sertifikasını kullanır. Açık kaynaklı yazılıma katkıları için çok teşekkür ederiz!

## Lisans

OneClient, [GNU Genel Kamu Lisansı sürüm 3](../../LICENSE) ile lisanslanmıştır. Polyfrost markası ve bazı dahil edilen dosyalar için ayrı koşullar geçerlidir, bunlar [ATTRIBUTION.md](../../ATTRIBUTION.md) dosyasında yer alır.
