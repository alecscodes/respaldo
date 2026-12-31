#!/bin/sh
# sign-release.sh <private key>: prints the public half, which goes into every program as RESPALDO_RELEASE_KEY
# sign-release.sh <private key> <folder with respaldo-linux-x86_64 and others> <new folder>: puts everything that the
# server offers to machines into the new folder
set -eu
key=$1
public=$(openssl pkey -in "$key" -pubout -outform DER | tail -c 32 | od -An -tx1 | tr -d ' \n')
if [ $# = 1 ]; then
    echo "$public"
    exit
fi
programs=$2 out=$3
scripts=$(dirname "$0")
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$scripts/../Cargo.toml")
mkdir -p "$out/download/$version"
separator=
{
    printf '{"version": "%s", "files": {' "$version"
    for program in "$programs"/respaldo-*; do
        install -m 755 "$program" "$out/download/$version/"
        printf '%s"%s": {"sha256": "%s", "size": %d}' "$separator" "${program##*/respaldo-}" \
            "$(sha256sum "$program" | cut -c 1-64)" "$(wc -c <"$program")"
        separator=', '
    done
    echo '}}'
} >"$out/download/manifest.json"
openssl pkeyutl -sign -inkey "$key" -rawin -in "$out/download/manifest.json" -out "$out/download/manifest.sig"
# Caddy fills in the address when somebody asks for the script.
sed "s/{{RELEASE_KEY}}/$public/; s/{{SERVER}}/{{env \"RESPALDO_URL\"}}/" "$scripts/install.sh" >"$out/install"
