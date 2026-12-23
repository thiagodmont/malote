#!/usr/bin/env python3
"""Print the licences of everything compiled into malote, for the release archives.

Many of them ask for their text to travel with the binary. The list comes from Cargo.lock, for the
platforms we release, so it cannot go out of date.
"""
import json
import re
import subprocess
from pathlib import Path

TARGETS = ["aarch64-apple-darwin", "x86_64-apple-darwin", "aarch64-unknown-linux-gnu", "x86_64-unknown-linux-gnu"]
# C code that some packages carry in a subfolder, with a licence of its own.
C_CODE = {"sqlcipher-src": "sqlcipher", "openssl-src": "openssl", "aws-lc-sys": "aws-lc"}
NAME = re.compile(r"^(licen[cs]e|copying|notice|unlicense)", re.I)

packages = {}
for target in TARGETS:
    out = subprocess.run(["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target],
                         check=True, capture_output=True, text=True).stdout
    meta = json.loads(out)
    used = {n["id"] for n in meta["resolve"]["nodes"]}
    packages.update({p["id"]: p for p in meta["packages"] if p["id"] in used and p["name"] != "malote"})

missing = set(C_CODE) - {p["name"] for p in packages.values()}
assert not missing, f"no longer used, update C_CODE: {missing}"

texts = {}  # licence text -> packages that have it
without = []
for p in sorted(packages.values(), key=lambda p: (p["name"], p["version"])):
    root = Path(p["manifest_path"]).parent
    folders = [root, root / "LICENSES"] + ([root / C_CODE[p["name"]]] if p["name"] in C_CODE else [])
    label = f"{p['name']} {p['version']} ({p['license'] or 'see text'})"
    files = [f for d in folders if d.is_dir() for f in sorted(d.iterdir())
             if f.is_file() and (NAME.match(f.name) or d.name == "LICENSES")]
    if p["name"] in C_CODE:
        assert any(f.parent.name == C_CODE[p["name"]] for f in files), f"no licence for the C code of {p['name']}"
    for f in files:
        text = f.read_text("utf-8", "replace").replace("\r\n", "\n").strip()
        owners = texts.setdefault(text, [])
        if label not in owners:
            owners.append(label)
    if not files:
        without.append(f"{label}, {', '.join(p['authors']) or 'authors not named'}, {p['repository'] or ''}")

print("malote is made with the open source software below. Some of it is only in the Linux builds.")
for text, owners in texts.items():
    print("\n" + "=" * 80)
    print("\n".join(owners))
    print("=" * 80 + "\n")
    print(text)
if without:
    print("\n" + "=" * 80 + "\nThese packages name their licence but do not include its text:\n" + "\n".join(without))
