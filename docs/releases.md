# Releases

The programs on the machines only install what the release key signed.

- **You run the official image:** the project signs, no server ever sees the key, and there is nothing to do.
- **You build the image yourself:** `setup.sh` makes a key of your own, `release.pem`. Keep a copy of it: machines that were installed with it accept nothing else. If it is lost, install the program again on each machine. Whoever gets it and your server can give your machines any program, so you can also keep it only somewhere else, and put it back before you run `setup.sh`.

## Make an official release

Once, on a computer that is not the server:

```bash
openssl genpkey -algorithm ed25519 -out release.pem
```

```bash
scripts/sign-release.sh release.pem
```

The second command prints the public half. On GitHub, under **Settings → Environments**, make the environment `release`, let only tags `v*` use it, ask for your own review, and add the content of `release.pem` as the secret `RELEASE_KEY`. Under **Secrets and variables → Actions → Variables**, add the public half as `RESPALDO_RELEASE_KEY`. Under **Settings → Rules**, let nobody else make, move or delete tags `v*`. Keep `release.pem` offline: without it no machine can be updated any more.

For each release, raise `version` in `Cargo.toml`, run `cargo check` so that `Cargo.lock` has it too, and merge that. Then push a tag with the same number on `main`:

```bash
git switch main && git pull && git tag v1.2.3 && git push origin v1.2.3
```

[`release.yml`](../.github/workflows/release.yml) builds the programs for every platform, signs them in a job of its own, and makes the image for x86 and ARM and the release on GitHub.

After the first release, before you tell anybody:

1. Make the package `respaldo` public in its settings on GitHub.
2. See that somebody without an account gets it: `docker logout ghcr.io && docker pull ghcr.io/alecscodes/respaldo:1.0.0`
3. Run `./setup.sh` on a server that never had Respaldo. It has to start within minutes, and not build anything.

A version that machines refused is not tried again, so repair it under a new number.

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

An image that you build yourself only has the program for the kind of processor that built it.

## Build one program by hand

```bash
scripts/get-restic.sh linux_arm64
```

```bash
RESPALDO_RELEASE_KEY=$(scripts/sign-release.sh release.pem) RESPALDO_RESTIC=$PWD/.bin/restic-linux_arm64 cargo build --release --locked --package respaldo --features embedded-restic --target aarch64-unknown-linux-musl
```

Without `RESPALDO_RELEASE_KEY` a build does not update itself. Without the feature it looks for restic beside itself and in `PATH`, which is quicker for development.
