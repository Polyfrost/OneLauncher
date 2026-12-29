<div align="center">

<img src="../../.github/media/RepoBanner.png" alt="OneClient" />

# OneClient

Um launcher de Minecraft de código aberto com versões, mods e configurações prontos em um clique.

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
<b>Português (Brasil)</b> ·
<a href="README.ru.md">Русский</a> ·
<a href="README.sv.md">Svenska</a> ·
<a href="README.tr.md">Türkçe</a> ·
<a href="README.uk.md">Українська</a> ·
<a href="README.vi.md">Tiếng Việt</a> ·
<a href="README.zh-CN.md">简体中文</a> ·
<a href="README.zh-TW.md">繁體中文</a>

</div>

> [!NOTE]
> Esta é uma tradução. A [versão em inglês](../../README.md) é a referência. Encontrou um erro? Abra um pull request com a correção.

OneClient é um launcher de Minecraft: Java Edition feito pela [Polyfrost](https://polyfrost.org). Escolha uma versão do Minecraft e ele prepara o loader, o Java e um conjunto de mods já testado. Você também pode criar suas próprias instâncias, instalar modpacks e trazer o que já tem em outro launcher.

<img src="../../.github/media/Home.png" alt="A tela inicial" />

## Recursos

- **Pronto para jogar**: as versões do OneClient vêm com pacotes de mods já configurados e sempre atualizados. Os pacotes extras são opcionais.
- **Suas próprias instâncias**: crie com Fabric, Forge, NeoForge, Quilt, Ornithe ou sem loader.
- **Mods, pacotes de recursos e shaders**: pesquise no Modrinth e no CurseForge dentro do launcher, instale com as dependências e atualize por lá mesmo.
- **Modpacks**: instale do Modrinth, do CurseForge, de um `.mrpack` ou de um `.zip` do CurseForge, e exporte os seus.
- **Traga suas coisas**: importe instâncias do Prism Launcher, PolyMC, MultiMC e Modrinth App, ou os arquivos do launcher oficial.
- **Compartilhamento e sincronização**: envie aos amigos um código com a sua configuração exata ou mantenha as instâncias iguais em todos os seus computadores.
- **Ajuda com crashes**: explicações para os crashes mais comuns e um diagnóstico que encontra o mod com problema desligando metade deles por vez.
- **Java sem complicação**: o Java certo para cada versão do Minecraft é encontrado ou baixado para você.
- **Tudo em volta do jogo**: mundos, capturas de tela, logs, tempo de jogo, skins e capas, amigos e chat, e temas.

## Capturas de tela

| Versões | Explorar |
|---|---|
| <img src="../../.github/media/Versions.png" alt="Versões" /> | <img src="../../.github/media/Browse.png" alt="Explorar" /> |
| **Guarda-roupa** | **Configurações** |
| <img src="../../.github/media/Wardrobe.png" alt="Guarda-roupa" /> | <img src="../../.github/media/Settings.png" alt="Configurações" /> |

## Instalação

Baixe o OneClient no [nosso site](https://polyfrost.org/projects/oneclient) ou na [versão mais recente no GitHub](https://github.com/Polyfrost/OneLauncher/releases/latest).

| Sistema | Arquitetura | Downloads |
|---|---|---|
| Windows | x86_64, ARM64 | Instalador 🔄 |
| macOS | Intel, Apple Silicon | DMG 🔄, App Bundle 🔄 |
| Linux | x86_64 | AppImage 🔄, DEB, RPM, Flatpak, [COPR](https://copr.fedorainfracloud.org/coprs/polyfrost/OneClient/), [AUR](https://aur.archlinux.org/packages/oneclient-bin) |

> 🔄 O OneClient se atualiza sozinho. Os outros pacotes de Linux são atualizados pelo gerenciador de pacotes ou instalando o arquivo novo.

<details>
<summary><b>Flatpak</b></summary>

Na maioria dos ambientes gráficos basta dar dois cliques no arquivo `.flatpak`. Pelo terminal, na pasta do download:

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

Com um assistente do AUR, como o `yay`:

```sh
yay -S oneclient-bin
```

</details>

## Primeira execução

1. Abra o OneClient e entre com a conta Microsoft que possui o Minecraft: Java Edition.
2. Escolha onde os dados do jogo vão ficar. Dá para mudar depois nas configurações.
3. Selecione os pacotes que quer e importe seus arquivos antigos do Minecraft, se tiver.
4. Escolha uma versão na tela inicial e inicie. A primeira vez baixa o jogo, por isso demora mais que as seguintes.

## Linha de comando

O que o launcher faz com instâncias também funciona pelo terminal. Baixe o arquivo `oneclient-cli` do seu sistema na [versão mais recente](https://github.com/Polyfrost/OneLauncher/releases/latest) e renomeie para `oneclient`. Na linha de comando, uma instância se chama cluster.

```sh
oneclient clusters list
oneclient clusters create "Survival" --version 1.21.1 --loader fabric
oneclient cluster "Survival" package add sodium
oneclient cluster "Survival" launch
oneclient --help
```

## Perguntas

**Preciso ter o Minecraft?**

Sim. O OneClient entra com a sua conta Microsoft e exige uma cópia do Minecraft: Java Edition.

**Preciso instalar o Java?**

Não. O OneClient usa um Java adequado, se você tiver, e baixa um se não tiver.

**Posso continuar com meu launcher atual?**

Sim. A importação copia suas instâncias e as originais ficam onde estão.

**Meu jogo fecha sozinho. E agora?**

Leia a explicação que o OneClient mostra depois do crash. Se ela não disser qual é o mod, inicie o diagnóstico de mods nas configurações da instância.

**Onde consigo ajuda ou relato um bug?**

Pergunte no [Discord](https://discord.com/invite/polyfrost) ou abra uma [issue](https://github.com/Polyfrost/OneLauncher/issues) para um bug. O resultado de `oneclient info` ajuda nos dois casos.

## Desenvolvimento

O OneClient é escrito só em Rust e precisa do Rust 1.97 ou mais novo. A estrutura do projeto, o empacotamento e o versionamento estão no [README em inglês](../../README.md#development).

```sh
git clone https://github.com/Polyfrost/OneLauncher
cd OneLauncher
cargo run -p oneclient_app
```

Código, relatos de bugs e traduções são bem-vindos. Leia antes o [guia de contribuição](../../CONTRIBUTING.md).

## Assinatura de código

Este programa usa a assinatura de código gratuita da [SignPath.io](https://signpath.io?utm_source=foundation&utm_medium=github&utm_campaign=0install) e um certificado da [SignPath Foundation](https://signpath.org?utm_source=foundation&utm_medium=github&utm_campaign=0install). Agradecemos muito pela contribuição deles ao software de código aberto!

## Licença

O OneClient usa a [GNU General Public License, versão 3](../../LICENSE). A marca Polyfrost e alguns arquivos incluídos têm termos próprios, listados em [ATTRIBUTION.md](../../ATTRIBUTION.md).
