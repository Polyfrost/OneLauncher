---
default: patch
---

Dev and release builds for Intel macOS no longer fail at the icon step: runners older than the macOS 26 SDK cannot compile the Icon Composer catalog at all, so they now ship the prebuilt icns instead (macOS 26 only runs on Apple silicon, so the Intel bundles never read the catalog).
