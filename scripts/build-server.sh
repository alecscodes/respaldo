#!/bin/sh
# Runs in the Dockerfile. Builds the programs of the server into /out/bin, and what it offers to machines into /out.
set -eu
cd "$(dirname "$0")/.."
mkdir -p /out/bin
cargo build --release --locked --package respaldo-vault
cargo build --release --locked --manifest-path panel/Cargo.toml --target-dir target/panel
cp target/release/respaldo-vault target/panel/release/respaldo-panel .bin/restic /out/bin

if [ -d release ]; then # signed by .github/workflows/release.yml
    cp -r release/. /out
    exit
fi
key=/run/secrets/release_key
RESPALDO_RELEASE_KEY=$(scripts/sign-release.sh $key)
export RESPALDO_RELEASE_KEY RESPALDO_RESTIC="$PWD/.bin/restic"
cargo build --release --locked --package respaldo --features embedded-restic
mkdir programs
cp target/release/respaldo "programs/respaldo-linux-$(uname -m)"
scripts/sign-release.sh $key programs /out
