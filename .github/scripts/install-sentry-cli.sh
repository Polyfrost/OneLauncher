#!/usr/bin/env bash
# Downloads a pinned sentry-cli, checks its digest and prints the folder it is in.
set -euo pipefail

exe=""
case "${RUNNER_OS}" in
  Linux)   asset='sentry-cli-Linux-x86_64'; sum='c958865f9d4000183509ea21b1f04925d5390de6d8d87386b9e69f2b305070c3' ;;
  macOS)   asset='sentry-cli-Darwin-universal'; sum='2d1b118fa46960ba5e8e0cca9a6e197366905776a0ddc5a89c7d05a3908b77db' ;;
  Windows) asset='sentry-cli-Windows-x86_64.exe'; sum='50009f23c49d6e9ff7624204c7035855303b49c5e326708ee783c1fdf783ac83'; exe='.exe' ;;
  *) echo "no pinned sentry-cli build for ${RUNNER_OS}" >&2; exit 1 ;;
esac
tool_dir="$(mktemp -d)"
cd "$tool_dir"
curl -fsSL -o "sentry-cli$exe" \
  "https://github.com/getsentry/sentry-cli/releases/download/3.8.2/${asset}"
if command -v sha256sum > /dev/null 2>&1; then
  printf '%s  %s\n' "$sum" "sentry-cli$exe" | sha256sum -c - >&2
else
  printf '%s  %s\n' "$sum" "sentry-cli$exe" | shasum -a 256 -c - >&2
fi
chmod +x "sentry-cli$exe"
echo "$tool_dir"
