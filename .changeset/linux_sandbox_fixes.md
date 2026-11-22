---
default: patch
---

# Stopping a sandboxed game on Linux now really stops it

Before, the stop button on Linux only closed the sandbox around the game, and the game kept running. Sandboxed games also can no longer see the other programs you run or their command lines. On systems where /etc/resolv.conf points outside /etc and /run, such as WSL, they can now go online. Under WSL, sandboxed games no longer crash on start because they couldn't find the display, and they can use the GPU and the sound server. Minecraft 1.8.9 to 1.20.4, which can only draw through X11, now open in the sandbox under WSL too. On Wayland desktops with Linux 6.12 or later, newer versions can no longer reach other X11 apps through XWayland, and the protection badge says when an older kernel or the Minecraft version leaves that open. Your saved login is no longer kept whole in the desktop keyring, so a game can't read it even on systems where bubblewrap is blocked, such as Ubuntu 24.04. The protection badge now says when your system blocks bubblewrap instead of telling you to install it.
