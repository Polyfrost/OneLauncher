#!/usr/bin/env bash
# Usage: sync_emoji.sh [--check] [rev]
# Copies PolyPlus's emoji maps at the rev pinned in POLYPLUS_REV, or re-pins to the given commit SHA.
# --check fails if the committed files differ instead of writing them.
set -euo pipefail

dir="$(git rev-parse --show-toplevel)/packages/oneclient_app/assets/emoji"
check=0
if [ "${1:-}" = "--check" ]; then check=1; shift; fi
rev="${1:-$(tr -d '[:space:]' < "$dir/POLYPLUS_REV")}"
if [ "$check" = 0 ] && [ -n "${1:-}" ] && ! [[ "$rev" =~ ^[0-9a-f]{40}$ ]]; then
  echo "error: pass a full 40-character commit SHA to re-pin, not '$rev'" >&2
  exit 1
fi

for name in unicode shortcodes shortcodes_extra; do
  url="https://raw.githubusercontent.com/Polyfrost/PolyPlus/$rev/src/main/resources/assets/polyplus/emoji/$name.json"
  if [ "$check" = 1 ]; then
    curl -fsSL "$url" | cmp - "$dir/$name.json" || { echo "::error::$name.json differs from PolyPlus@$rev"; exit 1; }
  else
    curl -fsSL "$url" -o "$dir/$name.json"
  fi
done
if [ "$check" = 0 ]; then echo "$rev" > "$dir/POLYPLUS_REV"; fi
