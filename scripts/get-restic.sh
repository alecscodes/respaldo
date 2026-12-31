#!/bin/sh
# Unpacks the official restic into .bin/, from a download that is checked against a pinned hash.
set -eu
cd "$(dirname "$0")/.."
version=0.19.1
hash=f415415624dcc452f2a02b8c33641791a8c6d6d3b65bbb3543fcf9a25151585c # linux amd64, .bz2
[ "$(uname -s)-$(uname -m)" = Linux-x86_64 ] || { echo "Only Linux on x86-64 for now." >&2; exit 1; }
mkdir -p .bin
file=".bin/restic_$version.bz2"
[ -f "$file" ] || curl -fsSL -o "$file" "https://github.com/restic/restic/releases/download/v$version/restic_${version}_linux_amd64.bz2"
echo "$hash  $file" | sha256sum -c - >/dev/null || { rm "$file"; echo "The download is damaged. Try again." >&2; exit 1; }
bunzip2 -c "$file" >.bin/restic.new
chmod 755 .bin/restic.new
mv .bin/restic.new .bin/restic
.bin/restic version
