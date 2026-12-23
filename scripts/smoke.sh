#!/usr/bin/env bash
# Check a release archive the way a user gets it: unpack it and run the binary, offline.
# With DEVELOPER_ID set, a macOS binary must be signed with one.
set -euo pipefail
cd "$(dirname "$0")/.."
repo=$PWD

target=${1:?usage: scripts/smoke.sh TARGET}
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
name="malote-$version-$target"
fail() { echo "FAILED: $*" >&2; exit 1; }

(cd dist && shasum -a 256 -c "$name.tar.gz.sha256")
files=$(python3 -c 'import sys,tarfile; print(*sorted(m.name.split("/", 1)[-1] for m in tarfile.open(sys.argv[1]) if m.isfile()))' "dist/$name.tar.gz")
want="CHANGELOG.md LICENSE README.md THIRD-PARTY-LICENSES.txt malote"
if [[ $target == *-apple-darwin ]]; then want="CHANGELOG.md LICENSE README.md THIRD-PARTY-LICENSES.txt libexec/malote malote"; fi
[ "$files" = "$want" ] || fail "unexpected files: $files"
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
    for program in malote:dev.thiagodmont.malote libexec/malote:dev.thiagodmont.malote.touchid; do
      file=${program%%:*}
      codesign --verify --strict "$file"
      info=$(codesign -dv --verbose=2 "$file" 2>&1)
      grep -qx "Identifier=${program#*:}" <<< "$info" || fail "$file has the wrong identifier"
      grep -qE '^CodeDirectory .*flags=0x[0-9a-f]+\([a-z,-]*runtime' <<< "$info" || fail "$file has no hardened runtime"
      entitlements=$(codesign -d --entitlements - "$file" 2> /dev/null)
      [ -z "$entitlements" ] || fail "$file has entitlements, which can weaken the hardened runtime"
      if [ -n "${DEVELOPER_ID:-}" ]; then
        grep -q "^Authority=Developer ID Application: " <<< "$info" || fail "$file is not signed with a Developer ID"
        grep -q "^Timestamp=" <<< "$info" || fail "the signature of $file has no timestamp"
      fi
      if otool -L "$file" | tail -n +2 | grep -vE '^\s+(/usr/lib/|/System/)'; then fail "$file needs the libraries above"; fi
      [ "$(lipo -archs "$file")" = "$(lipo -archs malote)" ] || fail "$file is for another processor"
    done
    # malote gives the key only to a helper with its own Developer ID. The mail is made up.
    cp -R "$repo/tests/vault-0.1.0" "$tmp/vault"
    said=$(MALOTE_VAULT_PASSWORD="correct horse battery" MALOTE_NO_TOUCH_ID=1 ./malote --vault "$tmp/vault" vault touch-id on 2>&1) \
      && fail "Touch ID was turned on without a touch"
    if [ -n "${DEVELOPER_ID:-}" ]; then
      if grep -q "signature" <<< "$said"; then fail "the signed helper was refused: $said"; fi
      codesign --force --sign - --identifier dev.thiagodmont.malote.touchid libexec/malote 2> /dev/null
      said=$(MALOTE_VAULT_PASSWORD="correct horse battery" MALOTE_NO_TOUCH_ID=1 ./malote --vault "$tmp/vault" vault touch-id on 2>&1) || true
    fi
    grep -q "does not have malote's signature" <<< "$said" || fail "a helper with another signature was accepted: $said"
    # The helper starts and answers. Whether there is a Touch ID to use depends on the Mac.
    code=0
    ./libexec/malote available 2> /dev/null || code=$?
    [ "$code" -le 1 ] || fail "the Touch ID helper gave exit code $code"
    ;;
  *-linux-gnu)
    libs=$(ldd malote)
    if grep -E 'libssl|libcrypto|not found' <<< "$libs"; then fail "needs the libraries above"; fi
    newest=$(grep -aoE 'GLIBC_[0-9]+\.[0-9]+' malote | sort -uV | tail -1)
    [ "$(printf '%s\nGLIBC_2.35\n' "$newest" | sort -V | tail -1)" = GLIBC_2.35 ] || fail "needs $newest"
    ;;
esac
echo "$name is fine"
