# When the server is lost

You need the address of the off-site copy and the recovery password. Both are in the recovery kit, a text file from the page Server of the panel, which asks you to keep it somewhere else on the day you set up the copy.

## A new server

Do not start the old server again, because both would use the same copy. Let its address lead to the new one, and follow the kit. For an S3 storage it says:

```bash
git clone https://github.com/alecscodes/respaldo.git && cd respaldo
```

```bash
export RESPALDO_RECOVERY_PASSWORD=... AWS_ACCESS_KEY_ID=... AWS_SECRET_ACCESS_KEY=...
```

```bash
./setup.sh https://backup.example.com --recover s3:https://s3.example.com/bucket
```

The new server starts with the settings of a first installation. So write again what you had changed on the old one, before you run `setup.sh`: the lines of your own in `.env`, such as `RESPALDO_DATA`, and `compose.override.yaml`. If the copy is on another disk, the vault only sees it with that file, see [Install](install.md#the-off-site-copy). Keep a copy of both files with the recovery kit.

- If you gave a region for S3, set `AWS_DEFAULT_REGION` too. B2 has `B2_ACCOUNT_ID` and `B2_ACCOUNT_KEY`.
- For an SFTP server, put a private key that it knows into the folder `respaldo` first, as `offsite.key`.
- If you built the old server yourself, put its `release.pem` there too. If that is lost, make a new one with `openssl genpkey -algorithm ed25519 -out release.pem`. The machines then go on with their backups, but take no updates from the new server until you install the program there again.

It gets the newest copy of everything, checks it, and starts the server. What the newest copy does not have, because the old disk had lost it, comes from an older one. If something is in no copy, all the rest still comes back, and the last line of the recovery says that not everything is there. If the recovery is interrupted, start it again with the same command: until it has ended, the server does not start without `--recover`.

The machines go on by themselves when the new server has the old address: they know its key, which was in the copy. The numbers of new backups jump by 1000, so that none is used twice. If the panel was in the copy, everybody signs in as before.

A backup that was made in the last minutes before the loss may not be in the copy. The next backup of each machine sends what is missing.

Without Docker, start the vault once with `--recover <address>`, empty folders and the same variables, and then as always. The private key for SFTP is the file `offsite.key` beside `vault.json`:

```bash
respaldo-vault --accept-terms --data /srv/respaldo --config /etc/respaldo/vault.json --panel-data /srv/respaldo-panel --recover s3:https://s3.example.com/bucket
```

## Without Respaldo

Everything is in the format of [restic](https://restic.net). Get one app out of the copy:

```bash
RESTIC_PASSWORD=<recovery password> restic -r <address> restore latest --tag alex.site --target copy
```

```bash
RESTIC_PASSWORD=<recovery password> restic -r <address> restore latest --tag server --target server
```

Then open its own repository with the password that was in the copy:

```bash
restic -r copy/apps/alex.site --password-file server/passwords/alex.site snapshots
```
