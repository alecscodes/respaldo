# Respaldo

Self-hosted backups for sites, servers and folders. One server that you own, and one small program on every machine, **without root**, even on shared hosting.

> [!WARNING]
> **Early development. Do not use it for real data yet.** The backup engine works and is tested end to end. There is no web panel or release yet, so the installer has nothing to download. See the [roadmap](docs/roadmap.md).

## What works today

- **Only what changed is sent.** Data goes out in pieces of about 16 MB, straight to the server. There is no temporary archive, so a 60 GB folder does not need 60 GB of free space.
- **It survives interruptions.** If the machine, the network or the server goes down, the next backup continues without sending everything again, and a half-finished backup never counts as a good one.
- **Databases are included.** MySQL, MariaDB, PostgreSQL and SQLite go straight to the server while they are in use, without a temporary file. See [Databases](docs/databases.md).
- **It is easy to set up.** `respaldo add` finds your Laravel, WordPress, Node and other sites with their databases, and `respaldo` alone opens a menu, also over SSH. See [the program](docs/agent.md).
- **You find what you need.** Look into any backup, search a file in all of them, compare two, and put files back where they were without losing the ones that are there.
- **You can save something once.** `respaldo upload photos` keeps files or folders on the server, without adding an app. Nothing deletes them automatically.
- **It runs by itself.** One line in the crontab, without root. See [Schedule](docs/agent.md#schedule).
- **It works on a full disk.** With little free space it switches to a mode that needs about 52 MB. With less than 70 MB free it stops and says why.
- **Machines cannot destroy backups.** Every request is signed with a key that never leaves the machine. A machine can only add to its own apps. It cannot delete, replace or read anything else.
- **Your data is not locked in.** Backups are standard [restic](https://restic.net) repositories. You can open them with restic alone.

## Try it

You need Linux on x86-64, [Rust](https://rustup.rs) and `musl-tools`.

```bash
rustup target add x86_64-unknown-linux-musl
```

```bash
tests/e2e/build.sh
```

This build is only for trying: its release key is public. For your own machines, make a key as in [Releases](docs/releases.md).

The [end-to-end tests](tests/e2e/run.py) show a complete setup: the configuration of a machine, the configuration of the vault, and every command. `respaldo --help` lists the commands.

```bash
sudo tests/e2e/run.py
```

## How it fits together

| Part | What it does |
|---|---|
| [`crates/agent`](crates/agent) | `respaldo`, the program on your machines |
| [`crates/vault`](crates/vault) | Receives, checks, stores and serves backups. It has no way for a machine to delete data |
| [`crates/protocol`](crates/protocol) | What a machine signs, shared by both |
| `panel/` | The web panel. Not started. Its [design](docs/design) is chosen |

[Architecture](docs/architecture.md) explains the decisions, and [the socket for the panel](docs/panel-socket.md) what can be changed from outside. [SECURITY.md](SECURITY.md) explains what is protected and what is not.

## License

Anyone may use, change and share this project free of charge, at home or at work. **Nobody may sell it** or charge money for it, including paid hosting or support: [MIT License with the Commons Clause](LICENSE).

## Disclaimer

Respaldo is provided **"as is"**, without warranty of any kind. You use it at your own risk, and the authors are not liable for any loss or damage, to the maximum extent permitted by law. Never let it hold your only copy.

By installing or running it, you confirm that you have read and accept the [disclaimer](DISCLAIMER.md) and the license, and that you have checked the code yourself. If you do not agree, do not use it. Both programs ask you to accept these terms before they do anything.
