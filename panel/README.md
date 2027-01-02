# The web panel

Shows what the vault has, and lets people with an account change it: apps, machines, schedules, retention, limits, files, uploads, notifications and the off-site copy. It only speaks to the vault, through [its socket](../docs/panel-socket.md).

[Install](../docs/install.md) sets it up together with everything else. This page is for running it without Docker, and for working on it.

## Run it

You need [Rust](https://rustup.rs), Node 22 or later, and a vault that runs with `--panel /run/respaldo/panel.sock --panel-data /srv/respaldo-panel`. Run the panel as the same user as the vault, because only that user can open the socket.

```bash
npm ci && npm run build && cargo build --release
```

Copy `.env.example` to `.env` and set the addresses in it. Then start the two programs. The second one looks for problems every 5 minutes, sends the messages, and copies the data of the panel every hour.

```bash
target/release/respaldo-panel migrate --force && target/release/respaldo-panel serve
```

```bash
target/release/respaldo-panel schedule:work
```

On another computer the panel needs only the program and the folder `public/`, in the folder where it is started. It writes nothing but the database and the file `key` beside it, and its copy.

## The proxy in front

Browsers and machines use one address, with HTTPS. What the machines ask, and the files under `/-/`, go to the vault, and the rest to the panel. For Caddy:

```
backup.example.com {
	@machine header x-respaldo-signature *
	reverse_proxy /-/* 127.0.0.1:7443
	reverse_proxy @machine 127.0.0.1:7443
	reverse_proxy 127.0.0.1:8000
}
```

Name the address of the proxy in `RESPALDO_TRUSTED_PROXIES`, so that the panel knows who the visitor is.

## The first account

This command prints a code. Open `/setup` and use it to create the administrator. When there is one, it prints nothing.

```bash
target/release/respaldo-panel setup:code
```

Everybody else needs an invitation, from the page Server or from the terminal. The name is only for the list of activity:

```bash
target/release/respaldo-panel user:invite maria
```

## The copy of the panel

With `RESPALDO_COPY_FOLDER`, the folder that the vault has as `--panel-data`, the database and the application key are copied there every hour, and the vault takes them along to the off-site copy. The first copy can also be made at once:

```bash
target/release/respaldo-panel panel:copy
```

On a new server, start the panel with that folder and without a database. It puts the copy in place, and everybody signs in as before. A database that is there is never replaced, and the copy of another panel is never overwritten. The page Server says when the last copy of the panel is older than a day.

Keep the file `key` together with the database. Without it the panel does not start, because nobody could sign in.

## If somebody is locked out

This command gives them a new password, ends their sessions, and lets them set up two-factor again:

```bash
target/release/respaldo-panel user:reset alex
```

## Is it running?

`/health` answers `ok` when the vault answers and the search for problems ran in the last 15 minutes. Let a monitor on another machine ask it, because a server that is off cannot say so itself. After the very first start it takes up to 5 minutes until it is `ok`.
