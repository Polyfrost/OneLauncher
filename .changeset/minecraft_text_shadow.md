---
default: patch
---

# Text shadow option for themes

Themes can now declare `text_shadow: true` to cast the game's classic pixel shadow (black, offset one pixel, no blur) behind every label, styled at the window root so all text inherits it. The two built-in Minecraft themes turn it on, matching how Minecraft renders its own font; regular themes are unchanged.
