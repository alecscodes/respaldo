# Architecture

## One backup, step by step

1. `respaldo now site` takes a lock, so that two backups of the same app never run at once on a machine. It checks the free space.
2. It asks the vault to **begin**. A request that was held up on the way and arrives after a later one is refused. The vault writes a marker that says which machine has a run open and which backups already existed. Every piece it sends and every renewal of the restic lock keeps the run open. After 15 minutes without one, another machine may begin.
3. If a marker was already there, the last run was cut short. The vault first removes the stale lock and runs `restic repair index`, so that everything that already arrived is used.
4. The agent starts restic. Restic talks to a private socket. The agent signs each request and sends it to the vault, again and again if it has to, for up to 20 minutes. If the server is out of space, or has given the turn to another machine, the backup stops at once.
5. The vault checks each piece against its hash, writes it to disk, and only then gives it its name.
6. The agent asks the vault to **finish**. The vault confirms that the backup is there and is new, and removes the marker. Only now does the agent report success.

## Decisions

**restic is the engine.** The format is mature and documented, and people can recover their data without Respaldo. We ship the official program and check its hash.

**Restic never sees the server.** It has no way to sign requests, so the agent does it. This also lets the agent retry with a new signature after a restart of the server.

**The agent gives up before restic does.** Restic stops by itself when it cannot renew its lock for about 22 minutes. The agent stops after 20, so that the reason it gives is the real one. The time allowed for one piece grows with its size, so a connection of 32 KB/s is enough, also when restic sends five at once.

**Creating an app is claimed.** Two machines that create the same app at once would each write a key, and the repository could then not be opened. The first one gets 15 minutes to finish. The other one is refused.

**One vault per folder.** The vault locks its folder while it runs, and passes the lock on to every restic it starts. A second vault would remove the uploads of the first, and after a sudden stop a new one waits until the restic of the old one has ended.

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
