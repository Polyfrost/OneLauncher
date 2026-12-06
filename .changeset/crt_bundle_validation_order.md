---
default: patch
---

The Windows CRT bundling script validates Cargo.toml and its patch markers before it clears the old output directory, so a bad input no longer destroys the previous bundle
