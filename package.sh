#!/bin/sh
# Makes the file people download, for the system it runs on, in "dist".
set -e
cd "$(dirname "$0")"
if [ "$(uname)" = Darwin ]; then
  ./bundle-mac.sh
  file="byteshell-mac-$(uname -m).zip"
  rm -f "dist/$file"
  # Without the Mac's own notes on files: some programs unpack those as files, which breaks the signature.
  ditto -c -k --norsrc --noextattr --keepParent dist/Byteshell.app "dist/$file"
else
  cargo build --release
  file="byteshell-linux-$(uname -m).tar.gz"
  rm -rf dist/byteshell
  mkdir -p dist/byteshell/assets
  cp target/release/byteshell install-linux.sh README.md LICENSE dist/byteshell/
  cp assets/icon.svg assets/icon-256.png assets/icon-128.png dist/byteshell/assets/
  tar czf "dist/$file" -C dist byteshell
fi
echo "Packed dist/$file"
