#!/bin/sh
# Unpacks the official restic for this computer, or for the given platform, from a download that is checked against a
# pinned hash: .bin/restic, or for others such as linux_arm64 .bin/restic-linux_arm64.
set -eu
cd "$(dirname "$0")/.."
version=0.19.1
platform=${1:-$(uname -sm | tr 'A-Z ' 'a-z_' | sed 's/x86_64/amd64/; s/aarch64/arm64/')}
case $platform in # of the .bz2
    linux_amd64) hash=f415415624dcc452f2a02b8c33641791a8c6d6d3b65bbb3543fcf9a25151585c ;;
    linux_arm64) hash=a5f64aaab53d51e311fa3829124c5b703f2d14cf187d8640b6be3b2b49376465 ;;
    darwin_amd64) hash=c38d579622cf602f665234c5a8c315030b6cf70656028fe6dc29a786b60e5f35 ;;
    darwin_arm64) hash=7be0a144ccc377880f294204aa271d76e4b79554b42a751151d425ce6ebac143 ;;
    *) echo "There is no restic for $platform here." >&2; exit 1 ;;
esac
mkdir -p .bin
file=".bin/restic_${version}_$platform.bz2"
program=.bin/restic${1:+-$1}
[ -f "$file" ] || curl -fsSL -o "$file" "https://github.com/restic/restic/releases/download/v$version/restic_${version}_$platform.bz2"
echo "$hash  $file" | sha256sum -c - >/dev/null || { rm "$file"; echo "The download is damaged. Try again." >&2; exit 1; }
bunzip2 -c "$file" >"$program.new"
chmod 755 "$program.new"
mv "$program.new" "$program"
