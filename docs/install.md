# Install

You need a server with [Docker](https://docs.docker.com/engine/install/) and Compose: a VPS or a NAS with a 64-bit processor (x86 or ARM), 1 GB of memory, and disk space for the backups. Shared hosting is fine for the machines that you back up, but not for the server.

| Where | What it needs | Who says what is missing |
|---|---|---|
| The server | Docker with Compose 2.17 or newer, and the ports 80 and 443 free, or a proxy of your own (see `.env.example`) | `./setup.sh`, before it changes anything |
| The server, only when it builds the image | 4 GB of memory, 10 GB of disk, `openssl` 1.1.1 or newer | `./setup.sh`, before it builds |
| A machine | Linux or macOS, and `curl` or `wget`. No root, and nothing else: restic is inside | the installation |
| A machine with a MySQL or PostgreSQL database | `mysqldump`, `mariadb-dump` or `pg_dump`. SQLite needs nothing | `respaldo add` and `respaldo doctor` |
| A machine with a schedule | cron, systemd or launchd | `respaldo add` and `respaldo doctor` |

Nothing is installed without you: you only read what is missing and where to find it.

## 1. The address

Machines and browsers find the server under one address with HTTPS. Point a name to it, such as `backup.example.com`, and let the ports 80 and 443 through. The certificate comes by itself.

Without a name of your own, use the public IP address with dashes, such as `https://203-0-113-7.sslip.io`.

## 2. Start

```bash
git clone https://github.com/alecscodes/respaldo.git && cd respaldo
```

```bash
./setup.sh https://backup.example.com
```

It shows the license and the disclaimer, asks for your agreement, and starts the server. If there is no ready image, it builds one, which needs 4 GB of memory, 10 GB of disk and up to half an hour.

At the end it shows a code. Open `https://backup.example.com/setup`, use the code to make the first account, and turn on two-factor sign-in there. Everybody else needs an invitation from you.

## 3. The first machine

In the panel, **Machines → Add a machine** shows the command. It needs no root:

```bash
curl -fsSL https://backup.example.com/install | sh
```

Type the code that the machine shows into the panel, and compare the fingerprint. Then say what to back up:

```bash
respaldo add
```

More about the program: [docs/agent.md](agent.md).

## 4. Before you rely on it

1. Set up the [off-site copy](#the-off-site-copy). Without it, everything is lost with the disk of the server.
2. Keep the recovery kit that the panel shows somewhere else, such as in a password manager.
3. Restore something. A backup that was never restored is only a hope.
4. Let another service look at `https://backup.example.com/health` from outside. It answers `ok`, or an error when something is wrong. The server cannot tell you itself that it is off.

## Settings

They are in `.env`. [`.env.example`](../.env.example) explains each one. Apply a change with:

```bash
docker compose up --detach
```

- **Backups on another disk:** `RESPALDO_DATA=/mnt/backups`. The folder has to belong to the user 10001. Choose it before the first backup.
- **Behind a proxy that you already have:** the three lines about it in `.env.example`. The proxy has to let through requests of 50 MB and answers that take an hour, and must not change the header `Host`.

The server limits how often somebody can try a password. Docker shows it all visitors with IPv6 as one, so they share that limit, unless your own proxy says who they are. If a stranger uses it up, sign in over IPv4. The backups go on.

## The off-site copy

**Server → Off-site copy** in the panel. Everything the server has goes to S3, B2, another server with SFTP, or another disk, encrypted, after every backup. That includes the accounts, machines and settings.

For another disk, make it visible to the vault first, in a file `compose.override.yaml` beside `compose.yaml`. The folder has to belong to the user 10001:

```yaml
services:
  vault:
    volumes: ["/mnt/usb:/copy"]
```

Then use `/copy/respaldo` as the place.

## Update

```bash
git pull && ./setup.sh
```

This goes to the newest state of the project. To stay with releases, take the newest one instead:

```bash
git fetch --tags && git checkout "$(git tag --list 'v*' --sort=-version:refname | head -n 1)" && ./setup.sh
```

If the image was built here, `setup.sh` made a file `release.pem`: the key that signs the programs for your machines. Keep a copy of it with the recovery kit. Machines take no update that is signed with another one.

The programs on your machines update themselves within a day, after they checked the signature. Data stays as it is. Go back to an earlier version with `RESPALDO_VERSION=1.2.3` in `.env`.

## When something is wrong

| What | Command |
|---|---|
| What the server says | `docker compose logs --tail 100` |
| The code for the first account again | `docker compose exec panel respaldo-panel setup:code` |
| You forgot your password or lost your second factor | `docker compose exec panel respaldo-panel user:reset <name>` |
| Delete a backup at once, and not after 7 days | `docker compose exec vault owner POST alex.site/12/trash`, and then the same with `/delete` |
| Check the connection of a machine | `respaldo doctor` on that machine |

What else the owner can do on the server is in [the socket for the panel](panel-socket.md).

## The server is lost

Follow [When the server is lost](recovery.md). You need the recovery kit.

## Remove it

This deletes all backups on this server:

```bash
docker compose down --volumes
```

If you chose a folder with `RESPALDO_DATA`, Docker leaves it alone, so delete that yourself.
