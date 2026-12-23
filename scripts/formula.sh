#!/usr/bin/env bash
# Print the Homebrew formula for this version, with the checksums in dist/.
set -euo pipefail
cd "$(dirname "$0")/.."

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
base="https://github.com/thiagodmont/malote/releases/download/v$version"
download() {
  local file="malote-$version-$1.tar.gz" sum
  sum=$(cut -d' ' -f1 "dist/$file.sha256")
  [[ $sum =~ ^[0-9a-f]{64}$ ]] || { echo "bad checksum for $file" >&2; exit 1; }
  printf '      url "%s/%s"\n      sha256 "%s"\n' "$base" "$file" "$sum"
}
arm_mac=$(download aarch64-apple-darwin)
intel_mac=$(download x86_64-apple-darwin)
arm_linux=$(download aarch64-unknown-linux-gnu)
intel_linux=$(download x86_64-unknown-linux-gnu)

cat << EOF
# Made by malote's release (scripts/formula.sh in thiagodmont/malote). Don't edit: the next release replaces it.
class Malote < Formula
  desc "Back up Gmail to your computer, encrypted, and search it offline"
  homepage "https://github.com/thiagodmont/malote"
  version "$version"
  license "MIT"

  on_macos do
    on_arm do
$arm_mac
    end
    on_intel do
$intel_mac
    end
  end

  on_linux do
    on_arm do
$arm_linux
    end
    on_intel do
$intel_linux
    end
  end

  def install
    bin.install "malote"
    libexec.install "libexec/malote" if OS.mac? # the Touch ID helper
    doc.install "THIRD-PARTY-LICENSES.txt"
  end

  service do
    run [opt_bin/"malote", "sync"]
    run_type :cron
    cron "0 9 * * *"
    run_at_load false
    environment_variables MALOTE_NO_TOUCH_ID: "1"
    log_path var/"log/malote.log"
    error_log_path var/"log/malote.log"
  end

  def caveats
    <<~EOS
      Start with an app password from https://myaccount.google.com/apppasswords
        malote auth login
        malote sync
      On a Mac, to sync every day at 9:00, or when it next wakes up:
        brew services start malote
      Your mail is kept in ~/malote. Uninstalling malote does not remove it.
    EOS
  end

  test do
    assert_equal "malote #{version}", shell_output("#{bin}/malote --version").strip
    ENV["MALOTE_DIR"] = testpath/"mail"
    assert_predicate libexec/"malote", :executable? if OS.mac?
    assert_match "malote auth login", shell_output("#{bin}/malote search invoice 2>&1", 4)
  end
end
EOF
