# The program on a machine

Install it without root, and link the machine to your account. It shows a code, and you type that code in the panel:

```bash
curl -fsSL https://backup.example.com/install | sh
```

Then say what to back up:

```bash
respaldo add
```

It shows the Laravel, WordPress, Node and other sites of this user, cPanel accounts and Docker volumes, with their databases. Choose one, change what it proposes, and it tries everything and makes the first backup. **`.env`, uploads and storage are included.** Caches are left out, and `node_modules` and `vendor` only if there is a lock file to make them again. `.env` and `wp-config.php` are read as text and never run.

After that, `respaldo` alone opens a menu for all of this. `NO_COLOR=1` turns off its colours.

| Command | What it does |
|---|---|
| `respaldo add` | Asks what to back up. In a script: `respaldo add site --path /home/me/site --at 03:00` |
| `respaldo edit site` | Changes it, with the same questions or options |
| `respaldo remove site` | Stops backing it up on this machine. Its backups stay on the server |
| `respaldo now site` | Backs up now. `respaldo now site && ./deploy.sh` stops the deploy if the backup fails |
| `respaldo upload photos video.mp4` | Saves files or folders once. See [Save something once](#save-something-once) |
| `respaldo schedule site 03:00 15:00` | When it is backed up by itself. The panel shows and changes the same times |
| `respaldo status` | The last and the next backup of every app. Exit code 1 if one is missing, late, failed or incomplete |
| `respaldo list site` | All backups of an app |
| `respaldo files site 12 public` | What is in a backup, or in one folder of it. Without a number, the latest one |
| `respaldo find site photo.jpg` | Every version of a file, in all backups. Patterns such as `'*.php'` work too |
| `respaldo diff site 11 12` | What changed from one backup to another |
| `respaldo keep site 12` | Never delete this backup automatically |
| `respaldo restore site` | Gets files and databases back. See [Restore](#restore) |
| `respaldo doctor` | Tries everything that a backup needs, and says how to repair it |
| `respaldo update` | Installs the newest version now. See [Updates](#updates) |
| `respaldo uninstall` | Removes the program and what starts it. `--everything` also removes the configuration **with the passwords**. Files that Respaldo did not make stay |

`--json` works with every command that shows something. Exit codes: 0 done, 1 failed, 3 done but some files could not be read.

## Save something once

`respaldo upload` saves files or folders without adding an app. It makes a normal, signed backup in the app `archives` of the account, which does not have to be in the configuration, and sets Keep, so that nothing deletes it automatically. Its name is that of the first path, or what you write after `--label`. If it is interrupted, run it again: what has arrived is not sent twice.

`respaldo list archives`, `files`, `find` and `restore` work as for any app, also with what was uploaded in the browser. No machine has signed that, so `files` and `restore` need `--unverified`, and it has no original place, so `--in-place` refuses it. If another machine or the browser made `archives`, allow this machine to use it in the panel, and run `respaldo init archives`.

## Restore

`respaldo restore site` asks which backup, which files and where to. In a script, say it:

| Options | What they do |
|---|---|
| `--target back` | Copies everything into a new folder |
| `--in-place` | Puts the files back where they were |
| `--only /home/me/site/.env` | Only this file or folder. Can be repeated. Without a slash at the start it is a pattern, for example `'*.php'`. If nothing fits, the restore fails |
| `--yes` | Does not ask before `--in-place` overwrites files. It still refuses folders that another machine backed up and this app does not have here |
| `--unverified` | Also if it cannot be proven which machine made the backup |

`--in-place` first shows what would be overwritten, and makes a backup of how it is now. That backup has the label `before a restore`, and the restore prints the command that brings it back. It takes the place of no other backup in the retention. Without a number, `restore` never takes such a backup, so the same command can be run again. Files that are not in the backup stay.

Nothing is restored with `--in-place` if

- a file would be lost, because the backup of how it is now does not have it,
- there is a folder now where the backup has a file, or
- the name of a file is not UTF-8, because then nobody can see what would be overwritten.

`--target` works in all these cases. **Databases in use are never changed**: they come back as files, with the command that imports them into a new database.

## Schedule

The times are in the time zone of the machine. Without any, an app is only backed up by hand, or when you ask for it in the panel. `at = ["03:00", "15:00"]` in the configuration of an app wins over the panel. `respaldo add` puts the line that starts the backups into your crontab, once per machine, and changes nothing else there. Without a crontab it uses a timer of systemd, and on macOS launchd. With `--no-cron` it only prints the line. In cPanel you can also paste it in **Cron Jobs**.

- A backup starts up to 10 minutes after its time. The first one starts right away.
- If the machine was off, the backup is made when it is back.
- If a backup fails, it is tried again after 15 minutes, after 1 hour, and then every 3 hours.
- Apps are backed up one after the other.
- `cron.log`, next to `respaldo.log`, is empty unless the last start by cron had a problem. That can also be only that the server did not answer, while no backup was due. On macOS earlier problems stay in it, and a timer of systemd writes to the journal instead: `journalctl --user -u respaldo`.
- A backup that has not ended after a day is stopped and counts as failed. The next one goes on with what has arrived.
- What happened is in `respaldo.log` in the state folder, `~/.local/state/respaldo` by default.

## Files

| In `~/.config/respaldo` | What it is |
|---|---|
| `apps/` | A file for each app, written by `respaldo add` |
| `config.toml` | Yours, and never changed by the program. What is in `apps/site.toml` can also be here, below `[apps.site]`, but not in both |
| `databases/` | The passwords of the databases that `respaldo add` found, readable only by you |
| `link.toml` | Written by `respaldo link`: the server, the name of this machine, and the keys of the machines whose backups it trusts |
| `machine.key` | The key of this machine. It is worth as much as a password |
| `passwords/` | Opens the backups. Keep a copy somewhere else, or download it in the panel |

After a reinstall, link the machine again with the same name. It gets a new key, and `respaldo add` with the same name gives it back the password of the app and the keys to check its old backups. For an app in `config.toml`, `respaldo init site` does it.

## Updates

Once a day, before a backup and never during one, the program asks the server for a new version. It is only installed if the **release key** signed it, it is not older, its hash is right, and it runs on this machine. The version before stays as `respaldo.old`. If the first backup with the new version fails, the old one comes back and makes the backup. The next day it tries the new version once more, because it can also have been the machine, and after that never again.

An update that fails never stops a backup. It only leaves a line in `respaldo.log`. A build without a release key does not update itself, and `respaldo update` says so.

## Links

If a path of an app is a link, such as `/var/www/site/current`, each backup follows it at that moment and saves the folder it leads to, under the name of that folder. What you leave out below the name of the link is left out there too. If the link leads nowhere, the backup fails. `restore --in-place` puts the files into the folder that the link led to then, and not into the release in use.

Links **inside** a folder are saved as links, without what they lead to. To back that up too, add it with another `--path`.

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
