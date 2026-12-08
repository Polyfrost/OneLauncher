---
default: patch
---

# Korean text support in the launcher

The bundled fonts (Poppins, JetBrains Mono, Minecraft) carry no Hangul glyphs, so Korean text fell back to whatever thin system font the renderer could find and often looked broken next to the Latin text. The launcher now ships Noto Sans KR (OFL, variable weight), which the renderer falls back to for Korean in every theme, including the Minecraft ones. UI language strings, account names and chat messages render with a properly weight-matched Korean font now.
