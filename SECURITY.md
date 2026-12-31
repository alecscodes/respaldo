# Security

## Report a problem

Please do not open a public issue for a security problem. Use **Security → Report a vulnerability** on GitHub. There is no guaranteed response time: see the [disclaimer](DISCLAIMER.md).

## What is protected today

- **Every request is signed** (Ed25519) over the method, address, machine, time, a one-time number and the hash of the content. Copied, old, changed or unsigned requests are refused. The one-time numbers are kept in memory, so there is one gap: after a restart of the server, a request from a machine whose clock runs ahead is accepted a second time until its time has passed. It would first have to be copied out of the encrypted connection.
- **A machine reaches only its own apps.** It can add backups. It cannot delete or replace them, add keys, or see other apps.
- **Data and locks change only during a backup that is open,** and only by the machine that opened it. The server decides that a backup succeeded, not the machine.
- **Content is checked on arrival** against its hash, and gets its final name only when it is complete and on disk.
- **Backups are encrypted on the machine** by restic, before they are sent.
- **Secrets stay private.** The agent refuses keys and passwords that other users of the machine can read, and never puts them on a command line. It only talks to the server over HTTPS, unless the server is on the same machine.

The `attack` scenario in [tests/e2e/run.py](tests/e2e/run.py) tries to break these rules on every change.

## What is not protected

- **Someone who controls a machine** can read its files, use its key and add useless backups to its own apps. They cannot delete the earlier ones.
- **Someone who controls the server** can read the backups, because the vault holds their passwords. It needs them to repair and, later, to show files in the panel.
- **Not built yet:** linking a machine with a code, two-factor sign-in, signed backups, detecting a copied key, the trash, and the off-site copy. They are in the [roadmap](docs/roadmap.md).

Nobody outside the project has audited this code.
