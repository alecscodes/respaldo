# When the server is lost

You need the address of the off-site copy and the recovery password. Both are in the recovery kit, a text file from the page Server of the panel, which asks you to keep it somewhere else on the day you set up the copy.

## A new server

Start the vault once with `--recover` and empty folders:

```bash
RESPALDO_RECOVERY_PASSWORD=... AWS_ACCESS_KEY_ID=... AWS_SECRET_ACCESS_KEY=... respaldo-vault --accept-terms --data /srv/respaldo --config /etc/respaldo/vault.json --panel-data /srv/respaldo-panel --recover s3:https://s3.example.com/bucket
```

If the panel was in the copy, it finds its users and settings in that last folder when it [starts without a database](../panel/README.md#the-copy-of-the-panel). If you gave a region for S3, set `AWS_DEFAULT_REGION` too.

For an SFTP server, put a private key that it knows beside the settings first, as `/etc/respaldo/offsite.key`.

It gets the newest copy of everything, checks it, and stops. What the newest copy does not have, because the old disk had lost it, comes from an older one. If something is in no copy, all the rest still comes back, and the vault says at the end what is missing. If the recovery is interrupted, start it again with the same command: until it has ended, the vault does not start without `--recover`.

Then start the vault as always. Do not start the old server again, because both would use the same copy. The machines go on by themselves when the new server has the old address: they know its key, which was in the copy. The numbers of new backups jump by 1000, so that none is used twice.

A backup that was made in the last minutes before the loss may not be in the copy. The next backup of each machine sends what is missing.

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
