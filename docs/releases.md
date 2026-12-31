# Releases

The programs on the machines only install what the release key signed. Make the key once, on a computer that is not the server, and keep it there:

```bash
openssl genpkey -algorithm ed25519 -out release.pem
```

Its public half goes into every build, as 64 characters:

```bash
export RESPALDO_RELEASE_KEY=$(openssl pkey -in release.pem -pubout -outform DER | tail -c 32 | od -An -tx1 | tr -d ' \n')
```

Build one program for each platform, with restic inside:

```bash
scripts/get-restic.sh linux_arm64
RESPALDO_RESTIC=$PWD/.bin/restic-linux_arm64 cargo build --release --locked --package respaldo --features embedded-restic --target aarch64-unknown-linux-musl
```

Without `RESPALDO_RELEASE_KEY` a build does not update itself. Without the feature it looks for restic beside itself and in `PATH`, which is quicker for development.

## What the server offers

| Address | What it is |
|---|---|
| `/download/manifest.json` | The newest version, with the hash and size of each file |
| `/download/manifest.sig` | The signature of that file: 64 bytes |
| `/download/<version>/respaldo-<platform>` | The programs. Platforms are `linux-x86_64`, `linux-aarch64`, `macos-x86_64` and `macos-aarch64` |
| `/install` | [`scripts/install.sh`](../scripts/install.sh), with `{{SERVER}}` and `{{RELEASE_KEY}}` filled in |

```json
{"version": "1.2.3", "files": {"linux-x86_64": {"sha256": "...", "size": 40748864}}}
```

```bash
openssl pkeyutl -sign -inkey release.pem -rawin -in manifest.json -out manifest.sig
```

The version is the one in `Cargo.toml`, as three numbers. A version that machines refused is not tried again, so repair it under a new number.
