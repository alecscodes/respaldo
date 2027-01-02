# Security

## Report a problem

Please do not open a public issue for a security problem. Use **Security → Report a vulnerability** on GitHub. There is no guaranteed response time: see the [disclaimer](DISCLAIMER.md).

## What is protected today

- **Every request is signed** (Ed25519) over the method, address, machine, time, a one-time number and the hash of the content. Copied, old, changed or unsigned requests are refused. The one-time numbers are kept in memory, so there is one gap: after a restart of the server, a request from a machine whose clock runs ahead is accepted a second time until its time has passed. It would first have to be copied out of the encrypted connection.
- **A machine reaches only its own apps.** It can add backups and mark them Keep. It cannot delete or replace them, add keys, or see other apps.
- **Data and locks change only during a backup that is open,** and only by the machine that opened it. The server decides that a backup succeeded, not the machine.
- **Each backup is signed by the machine that made it.** `restore` refuses one that was changed, moved from another app or dated anew on the server. The public keys come from the server once, when `respaldo init` gives the machine an app, and stay in `link.toml`. If you do not trust the server at that moment, for example after a break-in, compare them with your own notes, or put the right ones in the `[trust]` part of `config.toml`. `--unverified` restores anyway.
- **A new machine is let in by a person,** who types the code that the machine shows and compares the fingerprint of its key. Codes and tokens work once and for a short time.
- **The machine knows the server** by its key. It believes no other one, also when its address or certificate is taken over.
- **Less is kept only after 7 days.** A lower limit, a shorter retention or the removal of an app deletes nothing early, so there is time to notice and to undo it.
- **A copied key gives an alarm** when a backup was made with it: at once if the copy does not know the last backup, and otherwise when the real machine makes its next one. A copy that only reads cannot be noticed, and one that begins backups can disturb those of the real machine, which then fail and say so.
- **Content is checked on arrival** against its hash, and gets its final name only when it is complete and on disk.
- **Backups are encrypted on the machine** by restic, before they are sent.
- **Secrets stay private.** The agent refuses keys and passwords that other users of the machine can read, and never puts them on a command line. It only talks to the server over HTTPS, unless the server is on the same machine.

The `attack` scenario in [tests/e2e/run.py](tests/e2e/run.py) tries to break these rules on every change.

## What is not protected

- **Someone who controls a machine** can read its files, use its key, and add useless backups to its own apps and mark them Keep. They cannot delete the earlier ones: retention keeps one for each earlier day, and what it removes stays in the trash for 7 days, or less when the space runs out. They can also fill the disk of the server up to its reserve, and then no machine can back up until you act. The vault warns before that, and `limit_mb` makes it warn earlier for one app.
- **Someone who controls the server** can read, hide and delete the backups. They cannot change one without `restore` noticing. They can read them because the vault holds their passwords. It needs them to repair, and to show files in the panel.
- **Someone who controls the panel** can let in a machine of their own, and with it read and download the backups. They cannot delete them within the 7 days.
- **Someone who gets the password and the second factor of an account** can do what its owner can, but backups that they delete stay in the trash for 7 days, and the activity list and a message about each new machine show what happened. Passkeys are not supported.

Nobody outside the project has audited this code.
