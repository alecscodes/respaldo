# Roadmap

| Step | What | State |
|---|---|---|
| Engine | Signed requests, vault, backup, resume, restore, tight disk mode, registry of confirmed backups, signed backups | Works, tested end to end |
| Design | Every screen and element, before any interface code | In progress, see [design](design) |
| Accounts | Accounts, invitations by link, two-factor sign-in, linking a machine with a code, copied-key detection | Next |
| Rules | Schedules, retention (7 daily, 4 weekly, 6 monthly), Keep, limits per app and account, trash for 7 days | |
| Agent | Setup in the terminal, detection of Laravel, WordPress, Node and cPanel, MySQL, PostgreSQL and SQLite, `.respaldoignore`, self-update | |
| Panel | File manager, search in all backups, download, manual upload, activity | |
| Care | Telegram, ntfy and webhook alerts, missed-backup alarm, off-site copy, automatic checks and restore tests | |
| 1.0 | macOS, a Time Machine-like mode, documentation, installation with Docker Compose, security review | |
| 1.1 | Windows, restore from the panel, SFTP and FTP for hosts that do not allow programs | |

## Rules that will not change

- Retention never deletes the last 3 good backups or anything marked Keep, not even when a limit is exceeded.
- A failed update of the agent never stops a backup.
- The server notices a missing backup, so it works even when the machine is dead.
- `.gitignore` is not used by default. It usually hides `.env`, uploads and storage, which are exactly what a backup needs.
