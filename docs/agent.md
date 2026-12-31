# The program on a machine

```toml
server = "https://backup.example.com"
machine = "web-1"

[apps.site]
paths = ["/home/me/site"]
exclude = ["/home/me/site/node_modules"]
password_file = "password"
at = ["03:00", "15:00"]
```

| Command | What it does |
|---|---|
| `respaldo now site` | Backs up now. `respaldo now site && ./deploy.sh` stops the deploy if the backup fails |
| `respaldo status` | The last and the next backup of every app. Exit code 1 if one is missing, late, failed or incomplete |
| `respaldo list site` | All backups of an app |
| `respaldo keep site 12` | Never delete this backup automatically |
| `respaldo restore site 12 --target back` | Copies a backup into a new folder. Without a number, the latest one |
| `respaldo doctor` | Tries everything that a backup needs, and says how to repair it |

`--json` works with `now`, `list` and `status`.

## Schedule

`at` is a list of times of the day in the time zone of the machine. Without it, an app is only backed up by hand. `respaldo doctor` prints the line for `crontab -e`. It is needed once per machine, not per app. In cPanel, use **Cron Jobs**.

- A backup starts up to 10 minutes after its time. The first one starts right away.
- If the machine was off, the backup is made when it is back.
- If a backup fails, it is tried again after 15 minutes, after 1 hour, and then every 3 hours.
- Apps are backed up one after the other.
- `cron.log`, next to `respaldo.log`, is empty unless the last start by cron failed.
- What happened is in `respaldo.log` in the state folder, `~/.local/state/respaldo` by default.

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
