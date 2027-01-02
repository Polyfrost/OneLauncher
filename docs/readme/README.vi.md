<div align="center">

<img src="../../.github/media/RepoBanner.png" alt="OneClient" />

# OneClient

Launcher Minecraft mã nguồn mở với phiên bản, mod và cài đặt sẵn sàng chỉ sau một cú nhấp.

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
<b>Tiếng Việt</b> ·
<a href="README.zh-CN.md">简体中文</a> ·
<a href="README.zh-TW.md">繁體中文</a>

</div>

> [!NOTE]
> Đây là bản dịch. [Bản tiếng Anh](../../README.md) là bản tham chiếu. Bạn thấy lỗi? Hãy mở pull request kèm phần sửa.

OneClient là launcher cho Minecraft: Java Edition do [Polyfrost](https://polyfrost.org) phát triển. Bạn chọn phiên bản Minecraft, còn loader, Java và bộ mod đã được kiểm tra sẽ được chuẩn bị sẵn. Bạn cũng có thể tạo instance riêng, cài modpack và mang theo những gì đã có ở launcher khác.

<img src="../../.github/media/Home.png" alt="Màn hình chính" />

## Tính năng

- **Sẵn sàng để chơi**: các phiên bản OneClient có sẵn những gói mod đã được thiết lập và luôn được cập nhật. Các gói bổ sung là tùy chọn.
- **Instance của riêng bạn**: tạo với Fabric, Forge, NeoForge, Quilt, Ornithe hoặc không dùng loader.
- **Mod, gói tài nguyên và shader**: tìm trên Modrinth và CurseForge ngay trong launcher, cài kèm các phần phụ thuộc và cập nhật tại chỗ.
- **Modpack**: cài từ Modrinth, CurseForge, tệp `.mrpack` hoặc tệp `.zip` của CurseForge, và xuất modpack của bạn.
- **Mang theo đồ của bạn**: nhập instance từ Prism Launcher, PolyMC, MultiMC và Modrinth App, hoặc các tệp từ launcher chính thức.
- **Chia sẻ và đồng bộ**: gửi bạn bè một mã để có đúng thiết lập của bạn, hoặc giữ các instance giống nhau trên mọi máy tính.
- **Hỗ trợ khi game bị crash**: giải thích các lỗi crash thường gặp và chẩn đoán tìm ra mod gây lỗi bằng cách tắt mỗi lần một nửa số mod.
- **Không phải lo về Java**: Java phù hợp với từng phiên bản Minecraft được tự tìm hoặc tải về.
- **Mọi thứ xoay quanh trò chơi**: thế giới, ảnh chụp màn hình, nhật ký, thời gian chơi, skin và áo choàng, bạn bè và trò chuyện, cùng giao diện.

## Ảnh chụp màn hình

| Phiên bản | Duyệt |
|---|---|
| <img src="../../.github/media/Versions.png" alt="Phiên bản" /> | <img src="../../.github/media/Browse.png" alt="Duyệt" /> |
| **Tủ đồ** | **Cài đặt** |
| <img src="../../.github/media/Wardrobe.png" alt="Tủ đồ" /> | <img src="../../.github/media/Settings.png" alt="Cài đặt" /> |

## Cài đặt OneClient

Tải OneClient từ [trang web của chúng tôi](https://polyfrost.org/projects/oneclient) hoặc từ [bản phát hành mới nhất trên GitHub](https://github.com/Polyfrost/OneLauncher/releases/latest).

| Hệ điều hành | Kiến trúc | Tải xuống |
|---|---|---|
| Windows | x86_64, ARM64 | Trình cài đặt 🔄 |
| macOS | Intel, Apple Silicon | DMG 🔄, App Bundle 🔄 |
| Linux | x86_64 | AppImage 🔄, DEB, RPM, Flatpak, [COPR](https://copr.fedorainfracloud.org/coprs/polyfrost/OneClient/), [AUR](https://aur.archlinux.org/packages/oneclient-bin) |

> 🔄 OneClient tự cập nhật. Các gói Linux còn lại được cập nhật bằng trình quản lý gói hoặc bằng cách cài tệp mới.

<details>
<summary><b>Flatpak</b></summary>

Trên hầu hết môi trường desktop, chỉ cần nhấp đúp vào tệp `.flatpak`. Trong terminal, tại thư mục đã tải về:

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

Với công cụ hỗ trợ AUR như `yay`:

```sh
yay -S oneclient-bin
```

</details>

## Lần chạy đầu tiên

1. Mở OneClient và đăng nhập bằng tài khoản Microsoft có Minecraft: Java Edition.
2. Chọn nơi lưu dữ liệu trò chơi. Bạn có thể đổi sau trong phần cài đặt.
3. Chọn các gói bạn muốn và nhập các tệp Minecraft cũ nếu có.
4. Chọn một phiên bản ở màn hình chính rồi khởi chạy. Lần đầu trò chơi phải được tải về nên lâu hơn những lần sau.

## Dòng lệnh

Những gì launcher làm với instance cũng có thể làm từ terminal. Tải tệp `oneclient-cli` cho hệ điều hành của bạn từ [bản phát hành mới nhất](https://github.com/Polyfrost/OneLauncher/releases/latest) và đổi tên thành `oneclient`. Trên dòng lệnh, instance được gọi là cluster.

```sh
oneclient clusters list
oneclient clusters create "Survival" --version 1.21.1 --loader fabric
oneclient cluster "Survival" package add sodium
oneclient cluster "Survival" launch
oneclient --help
```

## Câu hỏi

**Tôi có cần sở hữu Minecraft không?**

Có. OneClient đăng nhập bằng tài khoản Microsoft của bạn và cần có Minecraft: Java Edition.

**Tôi có cần cài Java không?**

Không. OneClient dùng Java phù hợp nếu bạn đã có và tự tải về nếu chưa.

**Tôi có thể giữ launcher hiện tại không?**

Có. Khi nhập, các instance được sao chép và bản gốc vẫn ở nguyên chỗ cũ.

**Trò chơi của tôi bị crash. Phải làm gì?**

Đọc phần giải thích OneClient hiển thị sau khi crash. Nếu không thấy tên mod, hãy bắt đầu chẩn đoán mod trong cài đặt của instance.

**Tôi tìm trợ giúp hoặc báo lỗi ở đâu?**

Hỏi trên [Discord](https://discord.com/invite/polyfrost), hoặc mở [issue](https://github.com/Polyfrost/OneLauncher/issues) nếu đó là lỗi. Kết quả của `oneclient info` giúp ích trong cả hai trường hợp.

## Phát triển

OneClient được viết hoàn toàn bằng Rust và cần Rust 1.97 trở lên. Cấu trúc dự án, cách đóng gói và đánh số phiên bản có trong [README tiếng Anh](../../README.md#development).

```sh
git clone https://github.com/Polyfrost/OneLauncher
cd OneLauncher
cargo run -p oneclient_app
```

Chúng tôi hoan nghênh mã nguồn, báo lỗi và bản dịch. Vui lòng đọc [hướng dẫn đóng góp](../../CONTRIBUTING.md) trước.

## Ký mã

Chương trình này dùng dịch vụ ký mã miễn phí của [SignPath.io](https://signpath.io?utm_source=foundation&utm_medium=github&utm_campaign=0install) và chứng chỉ của [SignPath Foundation](https://signpath.org?utm_source=foundation&utm_medium=github&utm_campaign=0install). Xin chân thành cảm ơn những đóng góp của họ cho phần mềm mã nguồn mở!

## Giấy phép

OneClient được phát hành theo [Giấy phép Công cộng GNU, phiên bản 3](../../LICENSE). Thương hiệu Polyfrost và một số tệp đi kèm có điều khoản riêng, được liệt kê trong [ATTRIBUTION.md](../../ATTRIBUTION.md).
