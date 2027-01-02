#!/usr/bin/env python3

import sys
import tomllib  # requires 3.11+
from datetime import UTC, datetime
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent  # script is located in scripts/
CARGO_FILE = ROOT / "Cargo.toml"
INPUT_FILE = ROOT / "meta/org.polyfrost.OneClient.metainfo.xml.in"
# todo: make sure this is .gitignore'd!!!!
OUTPUT_DIR = ROOT / "gen"

print("working")


def read_ver():
    with CARGO_FILE.open("rb") as file:
        cargo = tomllib.load(file)
    return cargo.get("workspace", {}).get("package", {}).get("version")


def main():
    version = read_ver()
    if not version:
        sys.exit(f"err: no version found in {CARGO_FILE}")
    date = datetime.now(UTC).strftime("%Y-%m-%d")

    text = INPUT_FILE.read_text(encoding="utf-8")
    text = text.replace("@VERSION@", version).replace("@DATE@", date)

    OUTPUT_DIR.mkdir(parents=True, exist_ok=True)

    output = OUTPUT_DIR / "org.polyfrost.OneClient.metainfo.xml"

    output.write_text(text, encoding="utf-8")

    print(f"printed: version {version}, date {date} in {output}")


main()
