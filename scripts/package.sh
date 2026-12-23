#!/usr/bin/env bash
# Make the release archive for one target from a finished `cargo build --release --target TARGET`.
# macOS binaries are signed with $MACOS_SIGNING_IDENTITY, or ad hoc without it.
set -euo pipefail
cd "$(dirname "$0")/.."

target=${1:?usage: scripts/package.sh TARGET}
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
name="malote-$version-$target"
# The Keychain knows malote by this name and the signing team. Changing it makes macOS ask
# everybody for access again.
identifier=dev.thiagodmont.malote

rm -rf "dist/$name"
mkdir -p "dist/$name"
cp "${CARGO_TARGET_DIR:-target}/$target/release/malote" README.md LICENSE CHANGELOG.md "dist/$name/"
python3 scripts/licenses.py > "dist/$name/THIRD-PARTY-LICENSES.txt"

if [[ $target == *-apple-darwin ]]; then
  if [ -n "${MACOS_SIGNING_IDENTITY:-}" ]; then
    codesign --force --sign "$MACOS_SIGNING_IDENTITY" --identifier "$identifier" --timestamp "dist/$name/malote"
  else
    echo "No MACOS_SIGNING_IDENTITY: signed ad hoc, not fit for a release" >&2
    codesign --force --sign - --identifier "$identifier" "dist/$name/malote"
  fi
fi

# Not with tar: on macOS it adds hidden files, and it records the name of whoever built this.
python3 - "$name" << 'EOF'
import sys, tarfile
def plain(m):
    m.uid = m.gid = 0
    m.uname = m.gname = ""
    return m
name = sys.argv[1]
with tarfile.open(f"dist/{name}.tar.gz", "w:gz") as t:
    t.add(f"dist/{name}", name, filter=plain)
EOF
(cd dist && shasum -a 256 "$name.tar.gz" > "$name.tar.gz.sha256")
rm -rf "dist/$name"
echo "dist/$name.tar.gz"
