# Databases

A database is backed up together with the files of its app, as one backup. If one part fails, the whole backup fails and says why.

```toml
[apps.site]
paths = ["/home/me/site"]
password_file = "password"

[apps.site.databases.main]
type = "mysql"
database = "shop"
options_file = "mysql.cnf"

[apps.site.databases.stats]
type = "postgres"
database = "stats"
host = "localhost"
user = "me"
password_file = "pgpass"

[apps.site.databases.local]
type = "sqlite"
path = "/home/me/site/database.sqlite"
```

`main`, `stats` and `local` are names that you choose. An app can also have only databases, without `paths`. Files with passwords are read from the folder of the configuration. Only you may be able to read them (`chmod 600`).

## MySQL and MariaDB

The machine needs `mysqldump` or `mariadb-dump`. `options_file` has the format of `~/.my.cnf`, which is used without it:

```ini
[client]
user = me
password = "..."
host = localhost
```

- The site can go on writing. InnoDB tables are saved as they were at one moment. The older MyISAM tables do not support that.
- Procedures and events are included, so the user has to be allowed to read them. If the backup fails with "insufficient privileges", use the user that created them. In cPanel that is usually your main user.
- More options for the program can go under `[mysqldump]` in the same file. For example, a user without administrator rights on a server with GTID may need `set-gtid-purged = OFF`.

## PostgreSQL

The machine needs `pg_dump`, at least as new as the server. `host`, `port`, `user` and `password_file` can be left out, and then PostgreSQL uses its defaults. `password_file` has the format of `~/.pgpass`, one line:

```text
localhost:5432:stats:me:<password>
```

## SQLite

Nothing has to be installed. The copy is of one moment, also while the site writes. In WAL mode, which Laravel recommends, the site notices nothing. In the older rollback mode it cannot write while the copy is made, so set a `busy_timeout`.

The database file and its `-wal`, `-shm` and `-journal` files are left out of `paths`, because copies of files in use can be damaged.

## Restore

`respaldo restore site --target back` puts the databases in `back/respaldo-databases`: `main.sql`, `stats.sql` and `local.sqlite`. Respaldo never changes a running database. It prints the command to import each of them into a new, empty one. Look at that one before you use it:

```bash
mysql new_shop < back/respaldo-databases/main.sql
```

```bash
psql --dbname new_stats --file back/respaldo-databases/stats.sql
```
