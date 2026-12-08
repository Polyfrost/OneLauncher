---
default: patch
---

# Toasts fade out instead of vanishing

Everything in the launcher fades in - toasts included - but a toast that expired or was dismissed disappeared in a single frame, which read as a glitch next to its smooth entrance. A dismissed toast now stays mounted briefly and plays its entrance backwards (slide out plus fade) before unmounting, so it leaves the way it arrived.
