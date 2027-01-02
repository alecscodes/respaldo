# The web panel

[Laravel for Rust](https://laravel.com/rust) 0.7 with Inertia, React, TypeScript, Tailwind and SQLite. The rules of the [repository](../AGENTS.md) and its [standards](../docs/code-quality-standards.md) come first.

## Where things are

- `src/app.rs`: how the application is put together. `src/routes/web.rs`: every address, and which ones ask for the password again.
- `src/http/handlers/`: one file per resource, with `index`, `show`, `create`, `store`, `update` and `destroy`.
- `src/services/vault.rs`: the only code that speaks to the vault. `src/services/messenger.rs`: the only code that sends messages.
- `src/problems.rs`: the rules for problems, without the database or the vault. `src/actions/check_problems.rs` runs every 5 minutes.
- `src/storage.rs`: runs before everything else, and puts the database and the application key in place. `src/actions/copy_panel.rs` makes their copy every hour.
- `src/models/`: a model with its policy and factory in one file.
- `resources/js/pages/`: one page per `inertia::render`. `resources/css/app.css`: the colours and shapes of the [design](../docs/design).
- `tests/feature/`: with a vault that only answers. `tests/browser/`: with the real vault, agent and restic.

## Rules of the panel

- Never guess an API from Laravel for PHP. Read `~/.cargo/registry/src/*/laravel-rust-0.7.0/docs/*.md` and the skill in `.agents/skills/` for the area you change.
- Every id for the vault is made in `vault.account(&user)`, from the name of the signed-in user. A whole id never comes from the browser.
- What belongs to somebody else answers 404, never 403.
- An action that can lose something goes in `dangerous` in `src/routes/web.rs`, and its button is a `ConfirmedAction`.
- Every change writes an `AuditEntry`, after it worked.
- The panel holds no copy of what the vault knows. It asks every time.
- If the socket of the vault cannot do something, change the vault, not the panel.
- Page and button texts are in simple English, a state is always a sign and a word, and no information is only a colour.

## Checks

```bash
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
```

```bash
npm run types:check && npm run build && npm audit
```

```bash
node tests/browser/run.cjs
```

The last one needs Playwright, and the programs named at the top of `tests/browser/bench.cjs`.
