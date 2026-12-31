#!/bin/sh
# The programs for the end-to-end scenarios: with restic inside, as in a release, but with a release key that everybody
# knows, because the private half is in run.py. Never give this build to anybody.
set -eu
cd "$(dirname "$0")/../.."
[ -x .bin/restic ] || scripts/get-restic.sh
export RESPALDO_RESTIC="$PWD/.bin/restic"
export RESPALDO_RELEASE_KEY=8a88e3dd7409f195fd52db2d3cba5d72ca6709bf1d94121bf3748801b40f6f5c
cargo build --release --locked --target x86_64-unknown-linux-musl --features respaldo/embedded-restic
