# The program on a machine

Give the machine to your account. It shows a code, and you type that code in the panel:

```bash
respaldo link https://backup.example.com
```

Say what to back up in `~/.config/respaldo/config.toml`:

```toml
[apps.site]
paths = ["/home/me/site"]
exclude = ["/home/me/site/node_modules"]
```

Then add the app to the server and make the first backup:

```bash
respaldo init site && respaldo now site
```

| Command | What it does |
|---|---|
| `respaldo now site` | Backs up now. `respaldo now site && ./deploy.sh` stops the deploy if the backup fails |
| `respaldo schedule site 03:00 15:00` | When it is backed up by itself. The panel shows and changes the same times |
| `respaldo status` | The last and the next backup of every app. Exit code 1 if one is missing, late, failed or incomplete |
| `respaldo list site` | All backups of an app |
| `respaldo keep site 12` | Never delete this backup automatically |
| `respaldo restore site 12 --target back` | Copies a backup into a new folder. Without a number, the latest one |
| `respaldo doctor` | Tries everything that a backup needs, and says how to repair it |

`--json` works with `now`, `list` and `status`.

## Schedule

The times are in the time zone of the machine. Without any, an app is only backed up by hand, or when you ask for it in the panel. `at = ["03:00", "15:00"]` in the configuration of an app wins over the panel. `respaldo doctor` prints the line for `crontab -e`. It is needed once per machine, not per app. In cPanel, use **Cron Jobs**.

- A backup starts up to 10 minutes after its time. The first one starts right away.
- If the machine was off, the backup is made when it is back.
- If a backup fails, it is tried again after 15 minutes, after 1 hour, and then every 3 hours.
- Apps are backed up one after the other.
- `cron.log`, next to `respaldo.log`, is empty unless the last start by cron had a problem. That can also be only that the server did not answer, while no backup was due.
- What happened is in `respaldo.log` in the state folder, `~/.local/state/respaldo` by default.

## Files

| In `~/.config/respaldo` | What it is |
|---|---|
| `config.toml` | Yours: what to back up |
| `link.toml` | Written by `respaldo link`: the server, the name of this machine, and the keys of the machines whose backups it trusts |
| `machine.key` | The key of this machine. It is worth as much as a password |
| `passwords/` | Opens the backups. Keep a copy somewhere else, or download it in the panel |

After a reinstall, link the machine again with the same name. It gets a new key, and `respaldo init site` gives it back its password and the keys to check its old backups.

## Leave files out

Put a `.respaldoignore` at the top of a folder in `paths`. The rules are those of `.gitignore`:

```gitignore
/cache/
node_modules
*.log
!important.log
storage/framework
```

- Only the file at the top of each folder in `paths` is read, not those further down.
- A rule that ends with a slash also matches a file with that name.
- `.gitignore` itself is not used. It usually hides `.env`, uploads and storage, which are exactly what a backup needs.

`exclude` in the configuration does the same with [patterns of restic](https://restic.readthedocs.io/en/stable/040_backup.html#excluding-files).
