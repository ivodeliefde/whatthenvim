#!/usr/bin/env bash
# Install the whatthe backend: prebuilt release binary first, cargo build as fallback.
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
dest="$root/backend/target/release"
mkdir -p "$dest"

case "$(uname -s)/$(uname -m)" in
  Linux/x86_64) asset=whatthe-linux-x86_64.tar.gz ;;
  Darwin/arm64) asset=whatthe-macos-aarch64.tar.gz ;;
  Darwin/x86_64) asset=whatthe-macos-x86_64.tar.gz ;;
  *) asset= ;;
esac

if [ -n "$asset" ] && command -v curl >/dev/null 2>&1; then
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  url="https://github.com/ivodeliefde/whatthenvim/releases/latest/download/$asset"
  if curl -fsSL "$url" -o "$tmp/whatthe.tar.gz" &&
    tar xzf "$tmp/whatthe.tar.gz" -C "$tmp" &&
    [ -x "$tmp/whatthe" ]; then
    cp "$tmp/whatthe" "$dest/whatthe"
    echo "whatthe: installed prebuilt binary ($asset)"
    exit 0
  fi
  echo "whatthe: download failed, trying cargo build" >&2
fi

if command -v cargo >/dev/null 2>&1; then
  cargo build --release --locked --manifest-path "$root/backend/Cargo.toml"
  echo "whatthe: built from source with cargo"
  exit 0
fi

echo "whatthe: no prebuilt binary for $(uname -s)/$(uname -m) and no cargo; see README" >&2
exit 1
