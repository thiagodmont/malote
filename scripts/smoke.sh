#!/usr/bin/env bash
# Check a release archive the way a user gets it: unpack it and run the binary, offline.
# With DEVELOPER_ID set, a macOS binary must be signed with one.
set -euo pipefail
cd "$(dirname "$0")/.."

target=${1:?usage: scripts/smoke.sh TARGET}
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
name="malote-$version-$target"
fail() { echo "FAILED: $*" >&2; exit 1; }

(cd dist && shasum -a 256 -c "$name.tar.gz.sha256")
files=$(python3 -c 'import sys,tarfile; print(*sorted(m.name.split("/", 1)[-1] for m in tarfile.open(sys.argv[1]) if m.isfile()))' "dist/$name.tar.gz")
[ "$files" = "CHANGELOG.md LICENSE README.md THIRD-PARTY-LICENSES.txt malote" ] || fail "unexpected files: $files"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
tar -C "$tmp" -xzf "dist/$name.tar.gz"
cd "$tmp/$name"
for f in README.md LICENSE CHANGELOG.md; do [ -s "$f" ] || fail "$f is missing"; done
for word in SQLCipher OpenSSL "Argon2" rustls; do
  grep -qi "$word" THIRD-PARTY-LICENSES.txt || fail "no licence for $word"
done

run=(env -i "HOME=$tmp" "PATH=/usr/bin:/bin" ./malote)
if [ "$target" = x86_64-apple-darwin ] && [ "$(uname -m)" = arm64 ]; then run=(arch -x86_64 "${run[@]}"); fi
[ "$("${run[@]}" --version)" = "malote $version" ] || fail "--version is not $version"
"${run[@]}" help --json | python3 -c 'import json,sys; assert len(json.load(sys.stdin)["commands"]) > 15'
[ "$("${run[@]}" search 'from:amazon invoice' --explain)" = '(from contains "amazon" AND anywhere "invoice")' ] || fail "search --explain"
code=0
"${run[@]}" search x 2> /dev/null || code=$?
[ "$code" = 4 ] || fail "search without a vault gave exit code $code, not 4"
[ ! -e "$tmp/malote" ] || fail "a failed search left files behind"
if LC_ALL=C grep -q MALOTE_TEST malote; then fail "test hooks are in the release build"; fi

case $target in
  *-apple-darwin)
    codesign --verify --strict malote
    info=$(codesign -dv --verbose=2 malote 2>&1)
    grep -qx "Identifier=dev.thiagodmont.malote" <<< "$info" || fail "wrong identifier"
    grep -qE '^CodeDirectory .*flags=0x[0-9a-f]+\([a-z,-]*runtime' <<< "$info" || fail "no hardened runtime"
    entitlements=$(codesign -d --entitlements - malote 2> /dev/null)
    [ -z "$entitlements" ] || fail "it has entitlements, which can weaken the hardened runtime"
    if [ -n "${DEVELOPER_ID:-}" ]; then
      grep -q "^Authority=Developer ID Application: " <<< "$info" || fail "not signed with a Developer ID"
      grep -q "^Timestamp=" <<< "$info" || fail "the signature has no timestamp"
    fi
    if otool -L malote | tail -n +2 | grep -vE '^\s+(/usr/lib/|/System/)'; then fail "needs the libraries above"; fi
    ;;
  *-linux-gnu)
    libs=$(ldd malote)
    if grep -E 'libssl|libcrypto|not found' <<< "$libs"; then fail "needs the libraries above"; fi
    newest=$(grep -aoE 'GLIBC_[0-9]+\.[0-9]+' malote | sort -uV | tail -1)
    [ "$(printf '%s\nGLIBC_2.35\n' "$newest" | sort -V | tail -1)" = GLIBC_2.35 ] || fail "needs $newest"
    ;;
esac
echo "$name is fine"
