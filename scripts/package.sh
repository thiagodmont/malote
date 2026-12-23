#!/usr/bin/env bash
# Make the release archive for one target, from a finished `cargo build --release --target TARGET` or
# from a FOLDER that holds malote, THIRD-PARTY-LICENSES.txt and, for macOS, touchid. With a FOLDER no cargo is needed, so
# the job that has the signing key runs none of the code we build from.
# macOS binaries are signed with $MACOS_SIGNING_IDENTITY, or ad hoc without it.
set -euo pipefail
cd "$(dirname "$0")/.."

target=${1:?usage: scripts/package.sh TARGET [FOLDER]}
folder=${2:-}
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
name="malote-$version-$target"
# The Keychain knows malote by this name and the signing team. Changing it makes macOS ask
# everybody for access again.
identifier=dev.thiagodmont.malote
if [[ $target == *-apple-darwin ]]; then mac=yes; else mac=; fi

rm -rf "dist/$name"
mkdir -p "dist/$name"
cp README.md LICENSE CHANGELOG.md "dist/$name/"
if [ -n "$folder" ]; then
  cp "$folder/malote" "$folder/THIRD-PARTY-LICENSES.txt" "dist/$name/"
else
  cp "${CARGO_TARGET_DIR:-target}/$target/release/malote" "dist/$name/"
  python3 scripts/licenses.py > "dist/$name/THIRD-PARTY-LICENSES.txt"
fi
if [ -n "$mac" ]; then
  mkdir "dist/$name/libexec"
  if [ -n "$folder" ]; then
    cp "$folder/touchid" "dist/$name/libexec/malote"
  else
    touchid/build.sh "$target" "dist/$name/libexec/malote"
  fi
  chmod 755 "dist/$name/libexec/malote"
fi
chmod 755 "dist/$name/malote" # artifacts lose it

# The hardened runtime (--options runtime) keeps other programs from loading their code into malote,
# which macOS would then let read the vault key from the Keychain.
if [ -n "$mac" ]; then
  sign=(--sign "${MACOS_SIGNING_IDENTITY:-}" --timestamp)
  if [ -z "${MACOS_SIGNING_IDENTITY:-}" ]; then
    echo "No MACOS_SIGNING_IDENTITY: signed ad hoc, not fit for a release" >&2
    sign=(--sign -)
  fi
  codesign --force "${sign[@]}" --identifier "$identifier" --options runtime "dist/$name/malote"
  codesign --force "${sign[@]}" --identifier "$identifier.touchid" --options runtime "dist/$name/libexec/malote"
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
