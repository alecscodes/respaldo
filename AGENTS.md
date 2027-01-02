# Working on Respaldo

Self-hosted backups: `crates/agent` (the `respaldo` command), `crates/vault` (storage), `crates/protocol` (shared, signed requests). The web panel is a project of its own in `panel/`, with its own [rules](panel/AGENTS.md), and only uses the [socket of the vault](docs/panel-socket.md). `compose.yaml`, `Dockerfile` and `deploy/` make a server of them. Read `docs/architecture.md` before you change how the parts talk to each other.

## Rules

- Follow the [code quality standards](docs/code-quality-standards.md). Where they differ from this file, this file wins.
- Every change is a draft pull request that explains all the code added, changed and deleted. Only the owner merges.
- **Never lose or falsely report a backup.** If a change trades safety for speed or convenience, keep safety.
- Machines never get a way to delete or replace data. Deleting belongs to the vault alone.
- The vault trusts nothing it is told: it checks signatures, hashes, names and whose run is open.
- No secrets on command lines, in logs or in error messages.
- restic is the only program that writes, prunes and checks repositories. Do not write another engine.
- The agent runs without root, on old and shared machines: a static binary, little memory, little disk space.
- Everything a user can see is in simple English. No email notifications: that was decided.
- The interface follows the approved design in `docs/design`. A new kind of element needs the approval of the owner first.
- The terms (`LICENSE`, `DISCLAIMER.md`) have to be accepted before anything runs. New terms never stop a scheduled backup.
- Comments say why, not what. Prefer the shortest code that is still clear.

## Checks

```bash
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
```

The end-to-end scenarios need root for the test bench only, a static build and restic:

```bash
tests/e2e/build.sh && sudo tests/e2e/run.py
```

The whole installation, with Docker and the ports 80 and 443:

```bash
tests/e2e/server.sh
```

`sudo tests/e2e/run.py attack` runs one scenario. A change to the protocol, the vault or the agent needs a scenario that fails without it.
