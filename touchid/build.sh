#!/usr/bin/env bash
# Build the Touch ID helper for one macOS target: touchid/build.sh aarch64-apple-darwin OUTPUT
set -euo pipefail
cd "$(dirname "$0")"
case ${1:?target} in
  aarch64-apple-darwin) arch=arm64 ;;
  x86_64-apple-darwin) arch=x86_64 ;;
  *) echo "Touch ID exists only on macOS" >&2; exit 1 ;;
esac
swiftc -O -warnings-as-errors -target "$arch-apple-macos11" -o "${2:?output}" main.swift
