# Architecture

## One backup, step by step

1. `respaldo now site` takes a lock, so that two backups of the same app never run at once on a machine. It checks the free space.
2. It asks the vault to **begin**. A request that was held up on the way and arrives after a later one is refused. The vault gives the backup its number, which is never used again even if the backup is cut short, and writes a marker that says which machine has a run open and which backups already existed. Every piece it sends and every renewal of the restic lock keeps the run open. After 15 minutes without one, another machine may begin.
3. If a marker was already there, the last run was cut short. The vault first removes the stale lock and runs `restic repair index`, so that everything that already arrived is used.
4. The agent starts restic. Restic talks to a private socket. The agent signs each request and sends it to the vault, again and again if it has to, for up to 20 minutes. If the server is out of space, or has given the turn to another machine, the backup stops at once.
5. The vault checks each piece against its hash, writes it to disk, and only then gives it its name.
6. The agent asks the vault to **finish** and names every part of the backup. The vault confirms that all of them are there and are new, writes the backup in the registry, and removes the marker. Only now does the agent report success.

## A new machine

1. `respaldo link https://backup.example.com` makes a key that never leaves the machine and says hello with it. The vault answers with a code of 8 letters and digits.
2. The owner signs in to the panel and types the code. The panel shows the name of the machine, its address and the fingerprint of its key, which is also on the screen of the machine. A code works once and for 10 minutes, at most 200 machines can wait at the same time, and 5 from one address.
3. The machine, which has asked every 3 seconds, hears its new name and the public key of the server. Everything is in `link.toml`, next to `config.toml`.
4. `respaldo init site` adds an app. The vault makes its password and gives it to the machine, with the public keys of all the machines that ever backed up that app.

For machines that set themselves up, the panel makes a token instead: `RESPALDO_TOKEN=... respaldo link https://backup.example.com`. The option `--token` does the same, but other users of a machine can see it while the command runs. It works once and for one hour.

## Decisions

**Names belong to an account.** On the server a machine is `alex.web-1` and an app is `alex.site`, and the vault never needs to know more about accounts. A machine can only add apps to its own account. On the machine the app is just `site`. An id is part of what a machine signs, so it can never change.

**The vault owns its settings.** `vault.json` holds the machines, the apps and the limits of the accounts, and the passwords of the apps are beside it. The vault makes and changes these files itself, on disk first, while backups go on. Change `vault.json` by hand only while the vault is stopped, because it writes the whole file again with its next change. What the owner decides about one app, such as its retention, is in the registry of that app, so that a cleaning never sees one half of a change. If one of these files is missing while there are backups, the vault does not start.

**Two sockets, no passwords.** The owner of the server has `<data>/admin/socket`. The panel gets one of its own (`--panel`), which can do everything except delete at once. Whoever controls the panel can still let in a machine of their own and so read the backups. They cannot destroy them before the 7 days are over.

**Keeping less takes 7 days.** When a limit or a retention goes down, the trash of that app is not emptied early for 7 days, even if the space runs out. Otherwise somebody who got into the panel could set a low limit and a short retention, and the vault itself would delete the backups within the hour. If the owner is on the server and needs the space now, `POST /<app>/release` ends the wait. An app that is removed is closed to its machines at once, and deleted after the same 7 days.

**The server signs what it answers.** Without this, anybody between the machine and the server could say that a backup has arrived and throw it away. The answer is signed together with the one-time number of the request, so an old answer does not count. Restic checks by itself what it reads, so pieces that are read are not signed. Lists are, because with an old one restic would think that data which was deleted is still there, and not send it.

**Paths stay on the machine.** The panel decides when an app is backed up. What is in the backup can only be changed on the machine, so that somebody who gets into the panel cannot ask for `~/.ssh`. The machine tells the panel what it backs up every time cron starts it, and hears the schedule in the same answer. If the server does not answer, the last schedule goes on. Times in `config.toml` win over those of the panel.

**restic is the engine.** The format is mature and documented, and people can recover their data without Respaldo. We ship the official program inside `respaldo`, so that there is one file to install. It is unpacked into the state folder, and its hash is checked before every use. If no program may run there, it goes beside `respaldo`. `files`, `find` and `diff` also ask restic, so there is no second index that could be wrong.

**The menu runs the commands.** It only shows and asks, and then starts the same program with the arguments that a person would type. So there is one way to do each thing, and the menu cannot do what a command would refuse.

**The program never writes `config.toml`.** It belongs to a person, with their order and comments. `respaldo add` writes one file per app.

**Going back in place loses nothing.** Restic does a dry run, the person sees what would be overwritten, and a backup of how it is now is made first. A second dry run proves that this backup has every one of those files. If not, nothing is written.

**The server offers updates, the release key allows them.** The key of the official releases is not on any server, so somebody who breaks into one cannot give the machines another program, or an older one with a known mistake. They can only hide a new one. Who builds the image on the server has a key of their own there, `release.pem`, and is only protected like this when they move it somewhere else between two updates. A new version is on trial until its first good backup: if that fails, or the program dies before its end, the old one takes its place and makes the backup. An app that already failed before says nothing about the new version. Everything that goes wrong in an update is a line in the log, never the end of a backup.

**Restic never sees the server.** It has no way to sign requests, so the agent does it. This also lets the agent retry with a new signature after a restart of the server.

**The agent gives up before restic does.** Restic stops by itself when it cannot renew its lock for about 22 minutes. The agent stops after 20, so that the reason it gives is the real one. The time allowed for one piece grows with its size, so a connection of 32 KB/s is enough, also when restic sends five at once.

**Creating an app is claimed.** Two machines that create the same app at once would each write a key, and the repository could then not be opened. The first one gets 15 minutes to finish. The other one is refused.

**One vault per folder.** The vault locks its folder while it runs, and passes the lock on to every restic it starts. A second vault would remove the uploads of the first, and after a sudden stop a new one waits until the restic of the old one has ended.

**Databases are parts of the same backup.** Restic runs the dump program itself and reads its output, so nothing is written to the disk of the machine. If the program fails, even with its last line, there is no snapshot, and then no backup at all. Databases go first, so that every file they mention is already there when the files are read. SQLite has no dump program that could be expected on every machine, so the agent contains SQLite and reads the database page by page in one read transaction. The copy is a normal database file, and a small change in the database is a small change in the backup.

**Cron starts, the agent decides.** Cron runs `respaldo tick` every 5 minutes, and the agent looks at the times that the owner chose. This way it can make up for a backup that was missed while the machine was off, try again after a failure, and never start twice, which cron alone cannot do. Each app starts up to 10 minutes after its time, always the same number, so that many machines do not start in the same second.

**The registry decides what is a backup.** `state/<app>.json` lists the confirmed backups, and `list` and `restore` read only from it. A snapshot whose run was cut short is in the repository, but it is not a backup. A backup is added with all its parts at once or not at all, and a machine that did not hear the answer can ask again, also after a restart of the vault. The registry keeps the request of the machine as it was signed.

**A restore does not trust the server.** Each backup carries the request that completed it, signed by its machine. `restore` checks that signature before it writes anything. The name of a restic snapshot is the hash of its content, and it names the hashes of everything below it, which restic checks while it reads. So the signature covers every file, and nobody can change a backup, move it to another app or offer an old one as new. The number of the backup is signed too, because the vault gives it at the beginning. The public keys were written down when the machine got the app, so a server that somebody breaks into later cannot give another one. The server can still hide backups: `list` then shows fewer of them.

**Old backups are thinned out by the vault alone.** By default the last backup of each of the last 7 days, 4 weeks and 6 months that have one stays (`retention` in `vault.json` for all apps, or for one app from the panel). Days, weeks and months are in UTC. The last 3 backups without warnings, the newest one and those marked Keep always stay. Each machine that uses an app has its own history, and so have the backups of what a restore was about to overwrite. The rule compares backups with each other and never with the current time, so a wrong clock or a machine that was off for a year cannot make good backups look old.

**Nothing is deleted at once.** A backup that is no longer needed goes to the trash and can still be restored for 7 days. The days are counted while the vault runs, not by the date. If the policy changes, or the owner deletes others, what is needed again comes out of the trash. Then the vault forgets its snapshots and removes the data that no other backup needs. A snapshot that belongs to no backup waits the same 7 days, because the next backup can use its data. Deleting waits until no machine has an open run or has read anything for 15 minutes, and machines wait while it goes on. It is written down first, so after a sudden stop it starts again. If a machine has sent something that restic cannot read, the snapshots that belong to no backup go at once, and the index is made again from the data.

**When space runs out, the owner decides.** The vault cleans up after every backup and every hour. An app can have a limit (`limit_mb` in `vault.json` for all apps, or for one app from the panel), and the vault keeps a part of the disk for itself (`reserve_mb`, by default 5% of it and at most 5 GB), because deleting needs some space too.

| State | What happens |
|---|---|
| 80% or 90% of the limit or of the disk | A warning in the log of the vault, and in the output of every backup |
| Over the limit, or in the reserve | What retention put in the trash is deleted at once, and what a backup that was cut short has sent, once its machine is silent for 15 minutes. What the owner put there still waits its 7 days |
| Still over the limit | An alarm every hour and in every backup, until the owner raises the limit or deletes something. **New backups go on**, because a missing backup is worse than a limit that was passed |
| The apps of an account are over its limit | Its new backups are refused, so that one account cannot stop the others |
| Still in the reserve | The same alarm, and new backups are refused at once |

The vault never deletes by itself what retention or Keep protects. It shows what deleting each backup would free, the most first. Backups share data, so that is less than what is in them:

```bash
curl --unix-socket <data>/admin/socket http://vault/alex.site/space
```

**Machines may protect, only the owner may delete.** A machine can mark a backup Keep. Removing Keep and using the trash is for the owner of the server, in the panel or through a private socket:

```bash
curl -X POST --unix-socket <data>/admin/socket http://vault/alex.site/12/trash
```

The actions are `keep`, `unkeep`, `trash`, `untrash` and `delete`, which empties the trash of that one backup now instead of after 7 days. What comes back from the trash is marked Keep, because the policy would move it there again.

**A copied key gives an alarm, not a refusal.** At the beginning a machine says which backup was its last. If the vault knows a later one, someone else used the key, or the machine was reinstalled. The backup goes on, because otherwise a thief could stop the backups of the owner. The alarm is in the log of the vault every hour and in the output of every backup, until the owner answers it:

```bash
curl -X POST --unix-socket <data>/admin/socket http://vault/alex.site/trust/alex.web-1
```

**A damaged or missing registry stops the vault.** Starting with an empty one would look as if there were no backups. The same goes for an app whose folder is not there. If the whole disk is not mounted, the vault starts, and answers that the app is not set up, never that there are no backups. When the disk is mounted later, the vault notices and stops, so that its supervisor starts it again with the right data.

**The vault repairs the index after an interruption.** Restic saves its index every few minutes. When it is killed, the data of the last minutes is on the server, but restic does not know. In our measurements a backup killed at 10, 50 and 90% sent 2.9 GB for 1.5 GB of data. With the repair it sent 1.5 GB.

**A tight mode for full disks.** With its defaults restic needed 121 MB of temporary space. With one connection and one file at a time it needed 52 MB. The agent chooses by free space: normal from 512 MB, tight from 70 MB, and below that it refuses.

**The vault keeps a list of the files.** Asking restic for every folder that somebody opens would take seconds each time, and searching through all backups would take minutes. After each backup the vault reads the names, sizes and times once and keeps them in one SQLite file per app, in the `catalogue` folder beside the passwords, because names of files can be private too. A version of a file that is in 100 backups is one line in it. The list can always be made again from the backups, so a damaged one is thrown away.

**Downloads do not go through the panel.** The panel reads whole answers into memory and gives up after 30 seconds, which is not enough for a large file. It gets a ticket from the vault instead, and the browser fetches the files from the vault with it. The vault makes the archive while it sends it, so nothing is written to the disk. Nothing is deleted from an app while somebody downloads from it, so a browser that takes almost nothing is cut off. A download that fails breaks off, so that it never looks complete. What is shown in the browser runs in a sandbox without scripts, and pages and drawings are shown as text.

**Uploads become ordinary backups.** The owner can upload files in the browser into the app `archives` of the account. The files are cut into pieces of 32 MB, which can be sent again after a lost connection or a closed browser. A file of 100 GB must not need 100 GB of free space for its pieces, so every 256 MB go into the repository at once, and the pieces are deleted. When a large file is complete, restic reads its parts and saves them as one file. It already has the data, so that needs time and almost no space. The vault takes pieces for at most 4 of these steps ahead, and the browser waits. In the end the upload is a backup with a name, which can be searched, downloaded and restored like the others. No machine signed it, so `restore` asks for `--unverified`. A machine that uses `respaldo upload` shares this app, and can read all of it, also what was uploaded in the browser. The page Archives says which machines those are. Retention never deletes uploads, because the next upload does not replace the last one. An upload that nobody goes on with is given up after 7 days.

**The off-site copy is one restic repository with everything in it.** It can be on S3, B2, an SFTP server or another disk. It holds the repositories of the apps as they are, already encrypted, with their books, the settings and passwords of the vault, and a copy of the data of the panel. So on a new server the backups are byte for byte the same, and the signatures of the machines still count. After each backup the vault copies the app, and once a day everything. The book is read first and nothing is deleted from the app meanwhile, so each backup in the copied book is complete. What is deleted on the server stays in the copy for 30 more days. The copy has a password of its own, the recovery password. The owner has to keep it somewhere else, because without it nobody can read the copy.

Somebody who controls the whole server also has the keys of the other place and could delete the copy. Use a bucket with object lock, or keys that cannot delete, if you want to be safe from that too.

**A disk that lies is found within 30 days.** Every day the vault checks the structure of each repository, its keys and lists, and reads a thirtieth of its data. What is damaged or gone comes back from the off-site copy, and because the name of each file is the hash of its content, a wrong one is never accepted. If the other place does not answer, nothing is given up, and the vault asks again every hour. Only when no copy has the file, it is taken out. Then restic on the machine sees that the data is missing, and sends it again with the next backup. Until all is right, or the owner accepts the loss, nothing is deleted from that app. What is lost after that has to be accepted again. Restic frees no space while a backup is there that needs lost data. The owner hears which backups may miss files. The damaged files stay in the folder `damaged` until somebody deletes them.

**The copy is checked too.** Once a week the vault checks the structure of the off-site copy. When something is missing or damaged there, the owner sees it, and the next copy sends again what is still on this server. After that the older copies go on without the rest.

**Many changes at once stop the cleaning.** Somebody who gets into a machine cannot delete backups, but could wait until retention replaces the good ones with encrypted files. When a backup has lost at least 100 files and half of all there were, or they have another size, the vault keeps everything until the owner has looked at it.

**One image, four services.** The vault, the panel, its search for problems and the web server are the same image with other commands, so that they always fit together. None of them runs as root or can change its own files, and none has a right that Docker gives by default. The panel cannot reach the folder of the backups, only the socket. The web server, Caddy, is the only one with open ports. It gets the certificate, sends what machines sign and what tickets allow to the vault, and everything else to the panel.

**The program believes the certificates of its machine too.** Besides the usual public authorities, it takes those that the administrator of the machine has added, so a server in a private network can have its own.

**One repository per app.** Isolation, clear limits and clean deletion. The price: identical files in two apps are stored twice.

**The panel is separate from the vault.** The panel uses [Laravel for Rust](https://laravel.com/rust), which brings accounts, two-factor sign-in, queues and schedules, but is still in beta. The vault is plain axum. A problem in the panel cannot touch the backups, and the vault enforces the trash even if the panel is broken into.

**No email.** Notifications use Telegram, ntfy and webhooks. This leaves out mail servers, their passwords and their failures.

## Exit codes of the agent

| Code | Meaning |
|---|---|
| 0 | Done |
| 1 | Failed. Nothing counts as saved |
| 3 | Done, but some files could not be read |
