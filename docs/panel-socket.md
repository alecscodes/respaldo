# The socket for the panel

`respaldo-vault --panel <path>` opens a Unix socket with plain HTTP and JSON. Whoever can open the socket is the owner of the server, so the panel checks who may do what. The socket `<data>/admin/socket` answers the same requests, and has two more for somebody on the server itself.

A good answer is `200`. Any other one has a sentence in English as its body, which can be shown as it is.

| Request | Body | What it does |
|---|---|---|
| `GET /overview?account=alex` | | Everything that changes by itself, from memory. Without `account`: the whole server |
| `PUT /accounts/alex` | `50000` or `null` | How many MB the apps of an account may use together. Above it, new backups are refused |
| `GET /links/BCDF2345` | | The machine that shows this code: `name`, `system`, `address`, `fingerprint`. `404` if the code is wrong or older than 10 minutes |
| `POST /links/BCDF2345` | `{"machine": "alex.web-1", "apps": ["alex.site"]}` | Lets it in. A machine that already has this name gets the new key, and its old one stops working |
| `POST /tokens` | the same | Answers with a `token` for `respaldo link --token`. It works once, for an hour |
| `PUT /machines/alex.web-1` | `["alex.site"]` | The apps that a machine may use |
| `DELETE /machines/alex.web-1` | | It can do nothing any more. Its backups stay |
| `GET /alex.site` | | All its backups, oldest first |
| `PUT /alex.site` | `{"retention": {"daily": 7, "weekly": 4, "monthly": 6}, "limit_mb": 20000, "at": ["03:00"]}` | What the owner decides. `null` for the retention or the limit means that of the server. If less is kept than before, nothing is deleted early for 7 days |
| `DELETE /alex.site` | | Closes the app to its machines. It is deleted after 7 days |
| `POST /alex.site/back` | | Brings it back before that |
| `POST /alex.site/now` | | Its machines make a backup the next time cron starts them, within 5 minutes |
| `GET /alex.site/space` | | What is used, and what deleting each backup would free. Restic counts, so this can take a while |
| `POST /alex.site/12/keep` | | Also `unkeep`, `trash` and `untrash` |
| `POST /alex.site/trust/alex.web-1` | | The owner has looked at the alarm about a copied key |

Files of the backups. The vault keeps a list of them, which is ready a few minutes after a backup. Lists come in pages of 1000, and `skip` asks for the next one. `part` is `files` or the name of a database. Without it, a request is about all parts. Until the first list is ready the answer is `404`.

| Request | Body | What it does |
|---|---|---|
| `GET /alex.site/12/files?path=/home/alex` | | What is in a folder: `part`, `folder`, `name`, `kind` (`dir`, `file`, `symlink`...), `size`, `mode`, `time_ms`, and the `first` and `last` backup that has the same version. The top folder is `/` |
| `GET /alex.site/find?text=invoice` | | Searches the names in all backups, or whole paths if there is a slash in the text. Adds the `machine` and the number of `versions`, and shows the newest |
| `GET /alex.site/versions?machine=alex.web-1&path=/a.txt` | | Every version of one file, oldest first |
| `GET /alex.site/12/compare/14` | | What is different between two backups of one machine: `change` is `added`, `removed` or `changed`, with the size `before` and `after` |
| `POST /alex.site/12/ticket` | `{"format": "zip", "places": [{"part": "files", "path": "/home/alex/www"}]}` | Answers with a `ticket`. The browser downloads from `/-/files/<ticket>/<any name>` on the public address of the vault, until a day after its last request. An account can have 4 downloads at the same time and the server 8, more get `503`. The format is `zip`, `tar`, `file` for one file, or `view` to show one of at most 10 MB. A view is never run as a program: only common pictures are pictures, everything else is text. A name that is no text can only be downloaded with the folder that has it. In a ZIP its bytes are written like `%E9`, and `\` is `%5C` |

The answer of `GET /overview`, with times in milliseconds since 1970 and sizes in bytes:

- `version`, `server` (its public key), `started_ms`, `disk` with `free`, `total` and `reserve`, the `retention` of the server and the limits of the `accounts` in MB
- `apps`, each with:
  - `id` and `running`, the machine that makes a backup now
  - `space` with `used` and `limit`, or `null` while it was not measured yet
  - `notices`: what the owner should know, as `kind` (`disk-full`, `over-limit`, `near-limit`, `disk-low`, `copied-key`) and `text`. The kind stays the same while the text may change
  - `backups` with the `count` and the `last` of those that are not in the trash, the `choice` of the owner, the machines that were `asked` for a backup, and `removed_ms`, how long ago the app was removed
- `machines`, each with `id`, `apps`, `revoked`, `public`, `fingerprint`, `seen_ms` (`null` when it was not heard since `started_ms`) and `report`, what it last said about itself:
  - `version`, `system`, and for each of its `apps` the `paths`, `exclude`, `databases`, the times `at`, `local` when they are set on the machine, `next`, `late` and `failures`. `next` is in seconds. A machine writes this itself, so the panel shows it as text and believes nothing in it

Only on the socket of the owner:

| Request | What it does |
|---|---|
| `POST /alex.site/12/delete` | Deletes a backup that is in the trash now, and not after 7 days |
| `POST /alex.site/release` | Lets the vault empty the trash early again, when less is kept and the disk is full |
