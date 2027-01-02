<div align="center">

<img src="../../.github/media/RepoBanner.png" alt="OneClient" />

# OneClient

Un launcher de Minecraft de código abierto con versiones, mods y ajustes listos en un clic.

[![Release](https://img.shields.io/github/v/release/Polyfrost/OneLauncher?label=release)](https://github.com/Polyfrost/OneLauncher/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/Polyfrost/OneLauncher/total)](https://github.com/Polyfrost/OneLauncher/releases)
[![License](https://img.shields.io/github/license/Polyfrost/OneLauncher)](../../LICENSE)
[![Discord](https://img.shields.io/badge/Discord-Polyfrost-5865F2?logo=discord&logoColor=white)](https://discord.com/invite/polyfrost)

<a href="../../README.md">English</a> ·
<a href="README.ar.md">العربية</a> ·
<a href="README.de.md">Deutsch</a> ·
<b>Español</b> ·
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
<a href="README.zh-TW.md">繁體中文</a>

</div>

> [!NOTE]
> Esta es una traducción. La [versión en inglés](../../README.md) es la referencia. ¿Has visto un error? Abre un pull request con la corrección.

OneClient es un launcher de Minecraft: Java Edition creado por [Polyfrost](https://polyfrost.org). Elige una versión de Minecraft y él prepara el loader, Java y un conjunto de mods ya probado. También puedes crear tus propias instancias, instalar modpacks y traer lo que ya tienes en otro launcher.

<img src="../../.github/media/Home.png" alt="La pantalla de inicio" />

## Funciones

- **Listo para jugar**: las versiones de OneClient traen paquetes de mods ya configurados que se mantienen al día. Los paquetes extra son opcionales.
- **Tus propias instancias**: créalas con Fabric, Forge, NeoForge, Quilt, Ornithe o sin loader.
- **Mods, paquetes de recursos y shaders**: busca en Modrinth y CurseForge desde el launcher, instala con sus dependencias y actualiza ahí mismo.
- **Modpacks**: instálalos desde Modrinth, CurseForge, un `.mrpack` o un `.zip` de CurseForge, y exporta los tuyos.
- **Trae tus cosas**: importa instancias de Prism Launcher, PolyMC, MultiMC y Modrinth App, o tus archivos del launcher oficial.
- **Compartir y sincronizar**: envía a tus amigos un código con tu configuración exacta o mantén las instancias iguales en todos tus ordenadores.
- **Ayuda con los cierres inesperados**: explicaciones para los fallos más comunes y un diagnóstico que encuentra el mod culpable desactivándolos por mitades.
- **Java sin complicaciones**: se busca o se descarga el Java adecuado para cada versión de Minecraft.
- **Todo lo que rodea al juego**: mundos, capturas, registros, tiempo de juego, skins y capas, amigos y chat, y temas.

## Capturas de pantalla

| Versiones | Explorar |
|---|---|
| <img src="../../.github/media/Versions.png" alt="Versiones" /> | <img src="../../.github/media/Browse.png" alt="Explorar" /> |
| **Vestuario** | **Ajustes** |
| <img src="../../.github/media/Wardrobe.png" alt="Vestuario" /> | <img src="../../.github/media/Settings.png" alt="Ajustes" /> |

## Instalación

Descarga OneClient desde [nuestra web](https://polyfrost.org/projects/oneclient) o desde la [última versión en GitHub](https://github.com/Polyfrost/OneLauncher/releases/latest).

| Sistema | Arquitectura | Descargas |
|---|---|---|
| Windows | x86_64, ARM64 | Instalador 🔄 |
| macOS | Intel, Apple Silicon | DMG 🔄, App Bundle 🔄 |
| Linux | x86_64 | AppImage 🔄, DEB, RPM, Flatpak, [COPR](https://copr.fedorainfracloud.org/coprs/polyfrost/OneClient/), [AUR](https://aur.archlinux.org/packages/oneclient-bin) |

> 🔄 OneClient se actualiza solo. Los demás paquetes de Linux se actualizan con tu gestor de paquetes o instalando el archivo nuevo.

<details>
<summary><b>Flatpak</b></summary>

En la mayoría de los escritorios basta con hacer doble clic en el archivo `.flatpak`. Desde una terminal, en la carpeta de la descarga:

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

Con un asistente de AUR como `yay`:

```sh
yay -S oneclient-bin
```

</details>

## Primer inicio

1. Abre OneClient e inicia sesión con la cuenta de Microsoft que tiene Minecraft: Java Edition.
2. Elige dónde se guardan los datos del juego. Puedes cambiarlo después en los ajustes.
3. Selecciona los paquetes que quieras e importa tus archivos antiguos de Minecraft si los tienes.
4. Elige una versión en la pantalla de inicio e inicia el juego. La primera vez se descarga, así que tarda más que las siguientes.

## Línea de comandos

Lo que el launcher hace con las instancias también está disponible en la terminal. Descarga el archivo `oneclient-cli` de tu sistema desde la [última versión](https://github.com/Polyfrost/OneLauncher/releases/latest) y cámbiale el nombre a `oneclient`. En la línea de comandos, una instancia se llama cluster.

```sh
oneclient clusters list
oneclient clusters create "Survival" --version 1.21.1 --loader fabric
oneclient cluster "Survival" package add sodium
oneclient cluster "Survival" launch
oneclient --help
```

## Preguntas

**¿Necesito tener Minecraft?**

Sí. OneClient inicia sesión con tu cuenta de Microsoft y necesita una copia de Minecraft: Java Edition.

**¿Necesito instalar Java?**

No. OneClient usa un Java adecuado si lo tienes y lo descarga si no.

**¿Puedo conservar mi launcher actual?**

Sí. Al importar se copian tus instancias y las originales se quedan donde están.

**El juego se cierra solo. ¿Qué hago?**

Lee la explicación que muestra OneClient después del fallo. Si no indica el mod, inicia el diagnóstico de mods en los ajustes de la instancia.

**¿Dónde pido ayuda o informo de un error?**

Pregunta en [Discord](https://discord.com/invite/polyfrost) o abre una [issue](https://github.com/Polyfrost/OneLauncher/issues) si es un error. La salida de `oneclient info` ayuda en ambos casos.

## Desarrollo

OneClient está escrito solo en Rust y necesita Rust 1.97 o posterior. La estructura del proyecto, el empaquetado y el versionado se explican en el [README en inglés](../../README.md#development).

```sh
git clone https://github.com/Polyfrost/OneLauncher
cd OneLauncher
cargo run -p oneclient_app
```

El código, los informes de errores y las traducciones son bienvenidos. Lee antes la [guía de contribución](../../CONTRIBUTING.md).

## Firma de código

Este programa usa la firma de código gratuita de [SignPath.io](https://signpath.io?utm_source=foundation&utm_medium=github&utm_campaign=0install) y un certificado de la [SignPath Foundation](https://signpath.org?utm_source=foundation&utm_medium=github&utm_campaign=0install). ¡Les agradecemos mucho su contribución al software de código abierto!

## Licencia

OneClient se distribuye bajo la [GNU General Public License, versión 3](../../LICENSE). La marca Polyfrost y algunos archivos incluidos tienen sus propios términos, que figuran en [ATTRIBUTION.md](../../ATTRIBUTION.md).
