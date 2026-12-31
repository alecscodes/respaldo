#!/bin/sh
# Downloads the official restic into .bin/ and checks it against a pinned hash.
set -eu
cd "$(dirname "$0")/.."
version=0.19.1
hash=f415415624dcc452f2a02b8c33641791a8c6d6d3b65bbb3543fcf9a25151585c # linux amd64, .bz2
[ -x .bin/restic ] && .bin/restic version | grep -q "restic $version " && exit 0
[ "$(uname -s)-$(uname -m)" = Linux-x86_64 ] || { echo "Only Linux on x86-64 for now." >&2; exit 1; }
mkdir -p .bin
curl -fsSL -o .bin/restic.bz2 "https://github.com/restic/restic/releases/download/v$version/restic_${version}_linux_amd64.bz2"
echo "$hash  .bin/restic.bz2" | sha256sum -c - >/dev/null
bunzip2 -f .bin/restic.bz2
chmod 755 .bin/restic
.bin/restic version
