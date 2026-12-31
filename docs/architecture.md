# Architecture

## One backup, step by step

1. `respaldo now site` takes a lock, so that two backups of the same app never run at once on a machine. It checks the free space.
2. It asks the vault to **begin**. A request that was held up on the way and arrives after a later one is refused. The vault gives the backup its number, which is never used again even if the backup is cut short, and writes a marker that says which machine has a run open and which backups already existed. Every piece it sends and every renewal of the restic lock keeps the run open. After 15 minutes without one, another machine may begin.
3. If a marker was already there, the last run was cut short. The vault first removes the stale lock and runs `restic repair index`, so that everything that already arrived is used.
4. The agent starts restic. Restic talks to a private socket. The agent signs each request and sends it to the vault, again and again if it has to, for up to 20 minutes. If the server is out of space, or has given the turn to another machine, the backup stops at once.
5. The vault checks each piece against its hash, writes it to disk, and only then gives it its name.
6. The agent asks the vault to **finish** and names every part of the backup. The vault confirms that all of them are there and are new, writes the backup in the registry, and removes the marker. Only now does the agent report success.

## Decisions

**restic is the engine.** The format is mature and documented, and people can recover their data without Respaldo. We ship the official program and check its hash.

**Restic never sees the server.** It has no way to sign requests, so the agent does it. This also lets the agent retry with a new signature after a restart of the server.

**The agent gives up before restic does.** Restic stops by itself when it cannot renew its lock for about 22 minutes. The agent stops after 20, so that the reason it gives is the real one. The time allowed for one piece grows with its size, so a connection of 32 KB/s is enough, also when restic sends five at once.

**Creating an app is claimed.** Two machines that create the same app at once would each write a key, and the repository could then not be opened. The first one gets 15 minutes to finish. The other one is refused.

**One vault per folder.** The vault locks its folder while it runs, and passes the lock on to every restic it starts. A second vault would remove the uploads of the first, and after a sudden stop a new one waits until the restic of the old one has ended.

**Databases are parts of the same backup.** Restic runs the dump program itself and reads its output, so nothing is written to the disk of the machine. If the program fails, even with its last line, there is no snapshot, and then no backup at all. Databases go first, so that every file they mention is already there when the files are read. SQLite has no dump program that could be expected on every machine, so the agent contains SQLite and reads the database page by page in one read transaction. The copy is a normal database file, and a small change in the database is a small change in the backup.

**Cron starts, the agent decides.** Cron runs `respaldo tick` every 5 minutes, and the agent looks at the times in its configuration. This way it can make up for a backup that was missed while the machine was off, try again after a failure, and never start twice, which cron alone cannot do. Each app starts up to 10 minutes after its time, always the same number, so that many machines do not start in the same second.

**The registry decides what is a backup.** `state/<app>.json` lists the confirmed backups, and `list` and `restore` read only from it. A snapshot whose run was cut short is in the repository, but it is not a backup. A backup is added with all its parts at once or not at all, and a machine that did not hear the answer can ask again, also after a restart of the vault. The registry keeps the request of the machine as it was signed.

**A restore does not trust the server.** Each backup carries the request that completed it, signed by its machine. `restore` checks that signature before it writes anything. The name of a restic snapshot is the hash of its content, and it names the hashes of everything below it, which restic checks while it reads. So the signature covers every file, and nobody can change a backup, move it to another app or offer an old one as new. The number of the backup is signed too, because the vault gives it at the beginning. The public key comes from the configuration of the machine and never from the server. The server can still hide backups: `list` then shows fewer of them.

**Old backups are thinned out by the vault alone.** By default the last backup of each of the last 7 days, 4 weeks and 6 months that have one stays (`retention` in the configuration, for all apps or for one). Days, weeks and months are in UTC. The last 3 backups without warnings, the newest one and those marked Keep always stay. Each machine that uses an app has its own history. The rule compares backups with each other and never with the current time, so a wrong clock or a machine that was off for a year cannot make good backups look old.

**Nothing is deleted at once.** A backup that is no longer needed goes to the trash and can still be restored for 7 days. The days are counted while the vault runs, not by the date. If the policy changes, or the owner deletes others, what is needed again comes out of the trash. Then the vault forgets its snapshots and removes the data that no other backup needs. A snapshot that belongs to no backup waits the same 7 days, because the next backup can use its data. Deleting waits until no machine has an open run or has read anything for 15 minutes, and machines wait while it goes on. It is written down first, so after a sudden stop it starts again. If a machine has sent something that restic cannot read, the snapshots that belong to no backup go at once, and the index is made again from the data.

**When space runs out, the owner decides.** The vault cleans up after every backup and every hour. An app can have a limit (`limit_mb` in the configuration, for all apps or for one), and the vault keeps a part of the disk for itself (`reserve_mb`, by default 5% of it and at most 5 GB), because deleting needs some space too.

| State | What happens |
|---|---|
| 80% or 90% of the limit or of the disk | A warning in the log of the vault, and in the output of every backup |
| Over the limit, or in the reserve | What retention put in the trash is deleted at once, and what a backup that was cut short has sent, once its machine is silent for 15 minutes. What the owner put there still waits its 7 days |
| Still over the limit | An alarm every hour and in every backup, until the owner raises the limit or deletes something. **New backups go on**, because a missing backup is worse than a limit that was passed |
| Still in the reserve | The same alarm, and new backups are refused at once |

The vault never deletes by itself what retention or Keep protects. It shows what deleting each backup would free, the most first. Backups share data, so that is less than what is in them:

```bash
curl --unix-socket <data>/admin/socket http://vault/site/space
```

**Machines may protect, only the owner may delete.** A machine can mark a backup Keep. Removing Keep and using the trash is for the owner of the server, through a private socket until there is a panel:

```bash
curl -X POST --unix-socket <data>/admin/socket http://vault/site/12/trash
```

The actions are `keep`, `unkeep`, `trash`, `untrash` and `delete`, which empties the trash of that one backup now instead of after 7 days. What comes back from the trash is marked Keep, because the policy would move it there again.

**A copied key gives an alarm, not a refusal.** At the beginning a machine says which backup was its last. If the vault knows a later one, someone else used the key, or the machine was reinstalled. The backup goes on, because otherwise a thief could stop the backups of the owner. The alarm is in the log of the vault every hour and in the output of every backup, until the owner answers it:

```bash
curl -X POST --unix-socket <data>/admin/socket http://vault/site/trust/web-1
```

**A damaged or missing registry stops the vault.** Starting with an empty one would look as if there were no backups. The same goes for an app whose folder is not there. If the whole disk is not mounted, the vault starts, and answers that the app is not set up, never that there are no backups. When the disk is mounted later, the vault notices and stops, so that its supervisor starts it again with the right data.

**The vault repairs the index after an interruption.** Restic saves its index every few minutes. When it is killed, the data of the last minutes is on the server, but restic does not know. In our measurements a backup killed at 10, 50 and 90% sent 2.9 GB for 1.5 GB of data. With the repair it sent 1.5 GB.

**A tight mode for full disks.** With its defaults restic needed 121 MB of temporary space. With one connection and one file at a time it needed 52 MB. The agent chooses by free space: normal from 512 MB, tight from 70 MB, and below that it refuses.

**One repository per app.** Isolation, clear limits and clean deletion. The price: identical files in two apps are stored twice.

**The panel is separate from the vault.** The panel will use [Laravel for Rust](https://laravel.com/rust), which brings accounts, two-factor sign-in, queues and schedules, but is still in beta. The vault is plain axum. A problem in the panel cannot touch the backups, and the vault enforces the trash even if the panel is broken into.

**No email.** Notifications will use Telegram, ntfy and webhooks. This leaves out mail servers, their passwords and their failures.

## Exit codes of the agent

| Code | Meaning |
|---|---|
| 0 | Done |
| 1 | Failed. Nothing counts as saved |
| 3 | Done, but some files could not be read |
