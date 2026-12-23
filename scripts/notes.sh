#!/usr/bin/env bash
# Print this version's section of CHANGELOG.md, for the release page. Fails if there is none.
set -euo pipefail
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
notes=$(awk -v v="$version" '/^## /{on = ($2 == v); next} on' CHANGELOG.md)
[ -n "${notes//[[:space:]]/}" ] || { echo "CHANGELOG.md has no notes for $version" >&2; exit 1; }
printf '%s\n' "$notes"
