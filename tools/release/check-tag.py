"""Require a Docker-compatible v-prefixed Cargo version, without build metadata."""
import re
import sys
import tomllib
from pathlib import Path

manifest = Path(__file__).resolve().parents[2] / "Cargo.toml"
version = tomllib.loads(manifest.read_text())["package"]["version"]
tag = "v" + version
number = r"(?:0|[1-9][0-9]*)"
identifier = rf"(?:{number}|[0-9]*[A-Za-z-][A-Za-z0-9-]*)"
pattern = rf"v{number}\.{number}\.{number}(?:-{identifier}(?:\.{identifier})*)?"
if len(tag) > 128 or not re.fullmatch(pattern, tag):
    sys.exit("Cargo version is not a supported release tag")
if len(sys.argv) > 1 and sys.argv[1:] != [tag]:
    sys.exit(f"Release tag must match Cargo.toml ({tag})")
print(tag)
