//! Databases go straight from their own dump program into restic: no temporary file, and no password
//! on a command line, which other users of the machine can see.

use crate::{config::PROGRAM, cron::quoted};
use anyhow::{Context, Result, ensure};
use respaldo_protocol::exactly;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::process::Command;

/// The name of the hidden command that prints an SQLite database.
pub const DUMP_SQLITE: &str = "dump-sqlite";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub enum Database {
    /// MySQL and MariaDB.
    Mysql {
        database: String,
        /// With the user and the password. Without it, the programs look in `~/.my.cnf`.
        options_file: Option<PathBuf>,
    },
    Postgres {
        database: String,
        host: Option<String>,
        port: Option<u16>,
        user: Option<String>,
        /// In the format of `~/.pgpass`, which is used without it.
        password_file: Option<PathBuf>,
    },
    Sqlite {
        path: PathBuf,
    },
}

impl Database {
    pub fn secret(&self) -> Option<&PathBuf> {
        match self {
            Self::Mysql { options_file, .. } => options_file.as_ref(),
            Self::Postgres { password_file, .. } => password_file.as_ref(),
            Self::Sqlite { .. } => None,
        }
    }

    pub fn secret_mut(&mut self) -> Option<&mut Option<PathBuf>> {
        match self {
            Self::Mysql { options_file: file, .. } | Self::Postgres { password_file: file, .. } => Some(file),
            Self::Sqlite { .. } => None,
        }
    }

    /// The name of its file in a backup.
    pub fn file_name(&self, name: &str) -> String {
        format!("{name}.{}", if matches!(self, Self::Sqlite { .. }) { "sqlite" } else { "sql" })
    }

    /// The commands that put a dump into a new database, so that the one in use stays as it is.
    pub fn import(&self, dump: &Path) -> String {
        let dump = quoted(&dump.to_string_lossy());
        match self {
            Self::Mysql { database, options_file } => {
                let login = options_file.as_ref().map(|file| option("--defaults-file", file));
                let mysql = words("mysql", login);
                let create = quoted(&format!("CREATE DATABASE `{database}_restored`"));
                format!("{mysql} --execute {create}\n{mysql} {} < {dump}", quoted(&format!("{database}_restored")))
            }
            Self::Postgres { database, host, port, user, password_file } => {
                let password = password_file.as_ref().map(|file| option("PGPASSFILE", file));
                let login = words("", login_options(host, port, user));
                let (env, new) = (words("env", password), quoted(&format!("{database}_restored")));
                format!("{env} createdb{login} {new}\n{env} psql{login} --dbname {new} --file {dump}")
            }
            Self::Sqlite { path } => format!("cp {dump} {}", quoted(&format!("{}.restored", path.display()))),
        }
    }

    /// Reads everything but the data, to see that a dump would work.
    pub async fn check(&self) -> Result<()> {
        if let Self::Sqlite { path } = self {
            let (database, number) = (open_sqlite(path)?, |row: &rusqlite::Row| row.get::<_, i64>(0));
            database.query_row("SELECT count(*) FROM sqlite_schema", [], number)?;
            return not_empty(path, database.query_row("PRAGMA page_count", [], number)?);
        }
        let mut dump = Command::new("env"); // runs the program that `dump` adds
        self.dump(&mut dump, true)?;
        let output = dump.stdin(Stdio::null()).output().await?;
        ensure!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr).trim());
        Ok(())
    }

    /// Adds the program that restic runs. If it fails, restic makes no snapshot.
    pub fn dump(&self, command: &mut Command, only_schema: bool) -> Result<()> {
        match self {
            Self::Mysql { database, options_file } => {
                command.arg(find("mysqldump").or_else(|_| find("mariadb-dump"))?);
                if let Some(file) = options_file {
                    command.arg(option("--defaults-file", file)); // has to be the first one
                }
                // One transaction, so that the site can go on writing. No tablespaces, because they need an
                // administrator.
                command
                    .args(["--single-transaction", "--quick", "--no-tablespaces", "--hex-blob"])
                    .args(["--default-character-set=utf8mb4", "--routines", "--events", "--triggers"])
                    .args(only_schema.then_some("--no-data"))
                    .args(["--", database]);
            }
            Self::Postgres { database, host, port, user, password_file } => {
                command.arg(find("pg_dump")?).arg("--no-password").arg(option("--dbname", database));
                command.args(login_options(host, port, user));
                command.args(only_schema.then_some("--schema-only"));
                if let Some(file) = password_file {
                    command.env("PGPASSFILE", file);
                }
            }
            Self::Sqlite { path } => {
                command.arg(&*PROGRAM).args([DUMP_SQLITE, "--"]).arg(path);
            }
        }
        Ok(())
    }

    /// Patterns for the files of this database, because a copy made while the site writes can be damaged. As restic
    /// sees them from these paths, because links can lead to the same file in more than one way.
    pub fn excludes(&self, paths: &[PathBuf]) -> Vec<String> {
        let Self::Sqlite { path } = self else { return vec![] };
        let Ok(file) = path.canonicalize() else { return vec![] }; // then its dump fails too
        let seen = |path: &PathBuf| Some(exactly(&path.join(file.strip_prefix(path.canonicalize().ok()?).ok()?)));
        let files = paths.iter().filter_map(seen);
        files.flat_map(|file| ["", "-wal", "-shm", "-journal"].map(|end| format!("{file}{end}"))).collect()
    }
}

fn login_options(host: &Option<String>, port: &Option<u16>, user: &Option<String>) -> Vec<OsString> {
    let host = host.iter().map(|host| option("--host", host));
    let port = port.iter().map(|port| option("--port", port.to_string()));
    host.chain(port).chain(user.iter().map(|user| option("--username", user))).collect()
}

/// A command line for a shell.
fn words(program: &str, options: impl IntoIterator<Item = OsString>) -> String {
    options.into_iter().fold(program.into(), |line, option| format!("{line} {}", quoted(&option.to_string_lossy())))
}

fn option(name: &str, value: impl AsRef<std::ffi::OsStr>) -> OsString {
    let mut option = OsString::from(format!("{name}="));
    option.push(value);
    option
}

/// With its full path, because restic would only say that the command failed.
pub fn find(program: &str) -> Result<PathBuf> {
    let folders = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&folders)
        .map(|folder| folder.join(program))
        .find(|path| path.is_file())
        .with_context(|| format!("{program} is not installed, or not in PATH"))
}

fn open_sqlite(path: &Path) -> Result<Connection> {
    let database = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| format!("cannot open {}", path.display()))?;
    database.busy_timeout(Duration::from_secs(60))?;
    Ok(database)
}

/// Writes a database page by page, as it was at one moment, while other programs go on using it.
pub fn dump_sqlite(path: &Path, output: impl Write) -> Result<()> {
    let database = open_sqlite(path)?;
    let mut output = BufWriter::new(output);
    // One statement is one read transaction, so all pages are of the same moment.
    let mut pages = database.prepare("SELECT data FROM sqlite_dbpage ORDER BY pgno")?;
    let (mut rows, mut count) = (pages.query([])?, 0);
    while let Some(row) = rows.next().with_context(|| format!("cannot read {}", path.display()))? {
        output.write_all(row.get_ref(0)?.as_blob()?)?;
        count += 1;
    }
    not_empty(path, count)?;
    Ok(output.flush()?)
}

/// SQLite takes an empty file for a new database, but here it is one that got lost.
fn not_empty(path: &Path, pages: i64) -> Result<()> {
    ensure!(pages > 0, "{} is empty", path.display());
    Ok(())
}
