# Roadmap

| Step | What | State |
|---|---|---|
| Engine | Signed requests, vault, backup, resume, restore, tight disk mode, registry of confirmed backups, signed backups, retention (7 daily, 4 weekly, 6 monthly), Keep, trash for 7 days, limits and a reserve on the disk, copied-key alarm, MySQL, PostgreSQL and SQLite, schedule through cron, `.respaldoignore`, `status`, `doctor`, linking with a code or a token, signed answers, schedules and settings from outside, file list, search, download, uploads, off-site copy with recovery, daily checks with repair | Works, tested end to end |
| Design | Every screen and element, before any interface code | Chosen, see [design](design) |
| Accounts | Accounts, invitations by link, two-factor sign-in | Works, tested |
| Agent | Setup in the terminal, detection of Laravel, WordPress, Node and cPanel, menu, self-update | Works, tested end to end on Linux |
| Panel | Shelf, apps, machines, schedules, retention, limits, activity, recovery kits, off-site copy | Works, tested |
| Files | File manager, search in all backups, download, manual upload | Works, tested |
| Alarms | Telegram, ntfy and webhooks, missed, damaged and suspicious backups, weekly summary | Works, tested |
| Installation | One command with Docker Compose, HTTPS, signed releases for Linux and macOS, recovery on a new server | Works, tested end to end |
| 1.0 | Tests on a real server, on hosting with cPanel and on a Mac | Next |
| 1.1 | Hourly backups with a shorter history like Time Machine, a security review by somebody else, Windows, restore from the panel, SFTP and FTP for hosts that do not allow programs | |

## Rules that will not change

- Retention never deletes the last 3 good backups or anything marked Keep, not even when a limit is exceeded. Then the vault warns until the owner decides, and new backups go on while the disk has room.
- A failed update of the agent never stops a backup.
- The server notices a missing backup, so it works even when the machine is dead.
- `.gitignore` is not used by default. It usually hides `.env`, uploads and storage, which are exactly what a backup needs.
