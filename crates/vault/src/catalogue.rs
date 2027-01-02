//! Which files are in which backup, so that the panel can show and search them at once. Each app has a small
//! SQLite database beside the settings, because names of files say a lot. Everything in it comes from the backups,
//! so it can always be made again.

use crate::{
    Fail, Res, Vault, archives,
    download::Running,
    registry::{Book, Held, sure},
    runs,
};
use anyhow::{Context, anyhow, ensure};
use axum::http::StatusCode;
use respaldo_protocol::warn;
use rusqlite::{Connection, ErrorCode, OpenFlags, Row, Transaction, named_params, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap},
    io::{BufRead, BufReader},
    iter,
    path::PathBuf,
    process::Stdio,
    sync::Arc,
};

/// A row is one version of a file. The backups of one machine from `first` on have it, until `gone`. A file that
/// never changes is one row, whatever the number of backups.
const TABLES: &str = "
    BEGIN;
    CREATE TABLE recording (number INTEGER PRIMARY KEY, machine TEXT NOT NULL, upheaval TEXT, size INTEGER NOT NULL,
        added INTEGER NOT NULL);
    CREATE TABLE folder (id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE);
    CREATE TABLE file (
        machine TEXT NOT NULL, part TEXT NOT NULL, folder INTEGER NOT NULL, name TEXT NOT NULL,
        kind TEXT NOT NULL, size INTEGER NOT NULL, mode INTEGER NOT NULL, time_ms INTEGER NOT NULL,
        changed_ms INTEGER NOT NULL, first INTEGER NOT NULL, gone INTEGER
    );
    CREATE INDEX place ON file (folder, name);
    PRAGMA user_version = 1;
    COMMIT;
";
/// The version in the backup that is asked for.
const IN: &str = "machine = :machine AND first <= :number AND (gone IS NULL OR gone > :number)";
/// How many rows are sent at once.
pub const PAGE: usize = 1000;

/// A machine can send folders that hold each other, and then a few MB are a list without an end.
const MOST_FILES: usize = if cfg!(test) { 1000 } else { 20_000_000 };

/// A line of `restic ls`.
#[derive(Deserialize)]
struct Node {
    path: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    mode: i64,
    #[serde(default)]
    mtime: String,
    #[serde(default)]
    ctime: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Entry {
    pub part: String,
    pub folder: String,
    pub name: String,
    /// `dir`, `file`, `symlink` or something special.
    pub kind: String,
    pub size: u64,
    pub mode: u32,
    pub time_ms: i64,
    /// The first and the last backup that have this version and are still there.
    pub first: u64,
    pub last: u64,
}

impl Entry {
    const COLUMNS: &str = "part, (SELECT path FROM folder WHERE id = folder), name, kind, size, mode, time_ms,
        (SELECT min(number) FROM recording r WHERE r.machine = file.machine AND number >= first
            AND (gone IS NULL OR number < gone)),
        (SELECT max(number) FROM recording r WHERE r.machine = file.machine AND number >= first
            AND (gone IS NULL OR number < gone))";

    fn read(row: &Row) -> rusqlite::Result<Self> {
        Ok(Self {
            part: row.get(0)?,
            folder: row.get(1)?,
            name: row.get(2)?,
            kind: row.get(3)?,
            size: row.get(4)?,
            mode: row.get(5)?,
            time_ms: row.get(6)?,
            first: row.get(7)?,
            last: row.get(8)?,
        })
    }
}

/// A file that a search found.
#[derive(Serialize)]
pub struct Found {
    machine: String,
    /// How many versions there are.
    versions: u64,
    #[serde(flatten)]
    newest: Entry,
}

/// How a file differs between two backups.
#[derive(Debug, PartialEq, Serialize)]
pub struct Change {
    part: String,
    folder: String,
    name: String,
    /// `added`, `removed` or `changed`.
    change: String,
    before: Option<u64>,
    after: Option<u64>,
}

/// The folder and the name in a path. The top folder is `/`.
fn split(path: &str) -> (&str, &str) {
    match path.rsplit_once('/') {
        Some(("", name)) => ("/", name),
        Some(both) => both,
        None => ("/", path),
    }
}

pub fn path(vault: &Vault, app: &str) -> PathBuf {
    vault.settings.path("catalogue".as_ref()).join(app)
}

fn open(path: &std::path::Path) -> rusqlite::Result<Connection> {
    let db = Connection::open(path)?;
    // Questions are answered while a new backup is written. After a power cut the last one is read again.
    db.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
    if !is_made(&db)? {
        db.execute_batch(TABLES)?;
    }
    Ok(db)
}

fn is_made(db: &Connection) -> rusqlite::Result<bool> {
    db.query_row("PRAGMA user_version", [], |row| Ok(row.get::<_, u32>(0)? > 0))
}

/// Removes the catalogue of an app. SQLite keeps two more files beside it while it is open.
pub fn remove(path: &std::path::Path) -> std::io::Result<()> {
    for end in ["", "-wal", "-shm"] {
        let mut file = path.as_os_str().to_owned();
        file.push(end);
        match std::fs::remove_file(file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

/// Reads the backups that are new and forgets those that are gone. Nobody waits for this.
pub async fn update(vault: &Arc<Vault>, app: &str) {
    let (Ok(held), Ok(reading)) = (vault.registry.held(app).await, vault.read(app)) else { return };
    let Ok(unlisted) = vault.registry.read(app, |book| book.unlisted.clone()).await else { return };
    let (work, id) = (vault.clone(), app.to_string());
    let done = tokio::task::spawn_blocking(move || {
        let _reading = reading;
        let path = path(&work, &id);
        std::fs::create_dir_all(path.parent().expect("a folder"))?;
        let list = |snapshot: &str| list(&work, &id, snapshot);
        match catch_up(&path, &held, &unlisted, list) {
            Err(e) if damaged(&e) => {
                remove(&path)?;
                catch_up(&path, &held, &unlisted, list)
            }
            done => done,
        }
    });
    let warn = |e: &anyhow::Error| {
        warn(format!("{app}: cannot list the files of every backup, trying again in an hour: {e:#}"));
    };
    let failed = done.await.expect("the task does not panic").unwrap_or_else(|e| {
        warn(&e);
        vec![]
    });
    for (backup, e) in &failed {
        warn(&anyhow!("backup {}: {e:#}", backup.number));
    }
    let all = |db: &Connection| {
        let mut query = db.prepare("SELECT machine, number, upheaval FROM recording ORDER BY number")?;
        query
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<Result<Vec<(String, u64, Option<String>)>, _>>()
    };
    let Ok(all) = ask(vault, app, all).await else { return };
    // When the list is made again, some backups in between are gone, and those that are left differ more.
    let note = |book: &mut Book| {
        for (machine, number, upheaval) in all {
            // One upload has nothing to do with the one before it.
            book.was_compared(machine, number, upheaval.filter(|_| !archives::is_archive(app)));
        }
        // When the disk of the server is full, it is not because of the backup.
        for (backup, _) in failed.into_iter().filter(|(_, e)| !e.is::<rusqlite::Error>()) {
            book.was_not_listed(backup.machine, backup.number);
        }
    };
    let _ = vault.registry.change(vault, app, sure(note)).await;
}

/// Not when the disk is full. Without the list of before nothing could be found until there is space again.
fn damaged(error: &anyhow::Error) -> bool {
    let code = error.downcast_ref::<rusqlite::Error>().and_then(|error| error.sqlite_error_code());
    matches!(code, Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase))
}

type Nodes = Box<dyn Iterator<Item = anyhow::Result<Node>>>;

/// How large a snapshot is, and how much of that was new. Restic writes this into the snapshot.
#[derive(Default, Deserialize)]
struct Summary {
    total_bytes_processed: u64,
    data_added_packed: u64,
}

#[derive(Deserialize)]
struct Snapshot {
    #[serde(default)]
    summary: Summary,
}

/// The files in a snapshot, one after the other, because there can be millions.
fn list(vault: &Vault, app: &str, snapshot: &str) -> anyhow::Result<(Summary, Nodes)> {
    let mut command = runs::command(vault, app)?;
    let child = command.args(["ls", "--json", "--no-lock", snapshot]).stdout(Stdio::piped()).spawn()?;
    let mut child = Running(child);
    let mut lines = BufReader::new(child.0.stdout.take().context("no output from restic")?).lines();
    let Snapshot { summary } = serde_json::from_str(&lines.next().context("restic did not list the backup")??)?;
    let mut child = Some(child);
    let nodes = iter::from_fn(move || match lines.next() {
        Some(line) => Some(line.map_err(Into::into).and_then(|line| Ok(serde_json::from_str(&line)?))),
        // Without this, half a list would look like a backup in which files are gone.
        None => match child.take()?.0.wait() {
            Ok(status) if status.success() => None,
            Ok(status) => Some(Err(anyhow!("restic ls: {status}"))),
            Err(e) => Some(Err(e.into())),
        },
    });
    Ok((summary, Box::new(nodes)))
}

/// Returns the first backup of each machine that could not be added, and why. One that is in `unlisted` stands there
/// without files, so that the next one can be added.
fn catch_up(
    path: &std::path::Path,
    held: &[Held],
    unlisted: &BTreeSet<u64>,
    list: impl Fn(&str) -> anyhow::Result<(Summary, Nodes)>,
) -> anyhow::Result<Vec<(Held, anyhow::Error)>> {
    let mut db = open(path)?;
    let mut known: HashMap<u64, String> = db
        .prepare("SELECT number, machine FROM recording")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let missing = |known: &HashMap<u64, String>, backup: &&Held| !known.contains_key(&backup.number);
    let later = |number: u64, machine| known.iter().any(|(known, of)| *known > number && of == machine);
    if held.iter().filter(|backup| missing(&known, backup)).any(|backup| later(backup.number, &backup.machine)) {
        // Every backup is compared with the one before it, so this one can only be added by starting again.
        db.execute_batch("DELETE FROM recording; DELETE FROM file; DELETE FROM folder;")?;
        known.clear();
    }
    // Each backup needs the one before it, but only of the same machine.
    let mut failed: Vec<(Held, anyhow::Error)> = vec![];
    for backup in held.iter().filter(|backup| missing(&known, backup)) {
        if failed.iter().any(|(first, _)| first.machine == backup.machine) {
            continue;
        }
        let change = db.transaction()?;
        let added = if unlisted.contains(&backup.number) {
            add(&change, backup, |_| Ok((Summary::default(), Box::new(iter::empty()))))
        } else {
            add(&change, backup, &list)
        };
        match added {
            Ok(()) => change.commit()?,
            Err(e) if damaged(&e) => return Err(e),
            Err(e) => failed.push((backup.clone(), e)),
        }
    }
    let gone: Vec<u64> =
        known.into_keys().filter(|number| held.iter().all(|backup| backup.number != *number)).collect();
    if !gone.is_empty() {
        let change = db.transaction()?;
        for number in gone {
            change.execute("DELETE FROM recording WHERE number = ?", [number])?;
        }
        change.execute_batch(
            "DELETE FROM file WHERE NOT EXISTS (SELECT 1 FROM recording r WHERE r.machine = file.machine
                AND number >= first AND (gone IS NULL OR number < gone));
             DELETE FROM folder WHERE id NOT IN (SELECT folder FROM file);",
        )?;
        change.commit()?;
    }
    Ok(failed)
}

/// Somebody who deletes or encrypts the files of a machine leaves almost nothing as it was. A file that only has
/// another date is no reason for an alarm, because some programs write all their files again.
fn upheaval(db: &Connection, number: u64, machine: &str) -> rusqlite::Result<Option<String>> {
    let (before, lost): (u64, u64) = db.query_row(
        "SELECT count(*), count(*) FILTER (WHERE gone = ?1 AND NOT EXISTS (SELECT 1 FROM file now
             WHERE now.folder = file.folder AND now.name = file.name AND now.machine = file.machine
                 AND now.part = file.part AND now.first = ?1 AND now.size = file.size))
         FROM file WHERE machine = ?2 AND kind = 'file' AND first < ?1 AND (gone IS NULL OR gone = ?1)",
        params![number, machine],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let many = lost >= 100 && lost * 2 >= before;
    Ok(many.then(|| format!("{lost} of the {before} files of {machine} are gone or different")))
}

/// SQLite has no larger numbers, and no file is that large.
fn storable(size: u64) -> i64 {
    i64::try_from(size).unwrap_or(i64::MAX)
}

/// Compares a backup with the last one of the same machine, and writes down only what is different.
fn add(db: &Transaction, backup: &Held, list: impl Fn(&str) -> anyhow::Result<(Summary, Nodes)>) -> anyhow::Result<()> {
    let Held { number, machine, parts, .. } = backup;
    db.execute_batch(
        "CREATE TEMP TABLE now (part, folder INTEGER, name, kind, size, mode, time_ms, changed_ms);
         CREATE TEMP TABLE same (id INTEGER PRIMARY KEY);",
    )?;
    let (mut unclear, mut files, mut size, mut added) = (false, 0, 0_u64, 0_u64);
    {
        // SQLite reads the time, because the text is in the time zone of the machine, and that changes in summer.
        let time = "ifnull(CAST(unixepoch(?, 'subsec') * 1000 AS INTEGER), 0)";
        let mut insert = db.prepare(&format!("INSERT INTO now VALUES (?, ?, ?, ?, ?, ?, {time}, {time})"))?;
        let mut new_folder = db.prepare("INSERT INTO folder (path) VALUES (?) ON CONFLICT DO NOTHING")?;
        let mut find_folder = db.prepare("SELECT id FROM folder WHERE path = ?")?;
        for (part, snapshot) in parts {
            let mut last: Option<(String, i64)> = None;
            let (summary, nodes) = list(snapshot)?;
            size = size.saturating_add(summary.total_bytes_processed);
            added = added.saturating_add(summary.data_added_packed);
            for node in nodes {
                files += 1;
                ensure!(files <= MOST_FILES, "it has more than {MOST_FILES} files");
                let Node { path, kind, size, mode, mtime, ctime } = node?;
                unclear |= path.contains(char::REPLACEMENT_CHARACTER);
                let (folder, name) = split(&path);
                let id = match &last {
                    Some((path, id)) if path == folder => *id,
                    _ => {
                        new_folder.execute([folder])?;
                        find_folder.query_row([folder], |row| row.get(0))?
                    }
                };
                last = Some((folder.into(), id));
                // The high bits only repeat the type.
                insert.execute(params![part, id, name, kind, storable(size), mode & 0o7777, mtime, ctime])?;
            }
        }
    }
    db.execute_batch("CREATE INDEX temp.now_place ON now (folder, name)")?;
    if unclear {
        // Restic writes the same for all bytes that are no text, so two files can have one name here.
        db.execute_batch(
            "DELETE FROM now WHERE rowid NOT IN (SELECT min(rowid) FROM now GROUP BY part, folder, name)",
        )?;
    }
    // `changed_ms` finds a file whose time was set back to hide that it is another one.
    db.execute(
        "INSERT INTO same SELECT f.rowid FROM file f JOIN now USING (part, folder, name, kind, size, mode, time_ms, changed_ms)
         WHERE f.machine = ? AND gone IS NULL",
        [machine],
    )?;
    db.execute(
        "UPDATE file SET gone = ? WHERE machine = ? AND gone IS NULL AND rowid NOT IN same",
        params![number, machine],
    )?;
    db.execute(
        "INSERT INTO file SELECT ?2, part, folder, name, kind, size, mode, time_ms, changed_ms, ?1, NULL FROM now
         WHERE NOT EXISTS (SELECT 1 FROM file f WHERE f.machine = ?2 AND f.gone IS NULL AND f.part = now.part
             AND f.folder = now.folder AND f.name = now.name)",
        params![number, machine],
    )?;
    let upheaval = upheaval(db, *number, machine)?;
    let row = params![number, machine, upheaval, storable(size), storable(added)];
    db.execute("INSERT INTO recording VALUES (?, ?, ?, ?, ?)", row)?;
    db.execute_batch("DROP TABLE now; DROP TABLE same;")?;
    Ok(())
}

/// Asks the catalogue on a thread of its own.
pub async fn ask<T: Send + 'static>(
    vault: &Vault,
    app: &str,
    question: impl FnOnce(&Connection) -> rusqlite::Result<T> + Send + 'static,
) -> Res<T> {
    const NOTHING: Fail = (
        StatusCode::NOT_FOUND,
        "the list of files has nothing about this. After a new backup the list needs a few minutes",
    );
    vault.registry.read(app, |_| ()).await?;
    let path = path(vault, app);
    let answer = tokio::task::spawn_blocking(move || {
        if !path.exists() {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let ready = is_made(&db)? && db.query_row("SELECT count(*) > 0 FROM recording", [], |row| row.get(0))?;
        if ready { question(&db) } else { Err(rusqlite::Error::QueryReturnedNoRows) }
    });
    answer.await.expect("the task does not panic").map_err(|e| {
        // The second one is for a number that is too large for SQLite.
        if matches!(e, rusqlite::Error::QueryReturnedNoRows | rusqlite::Error::ToSqlConversionFailure(_)) {
            return NOTHING;
        }
        warn(format!("{app}: cannot read the list of files: {e}"));
        (StatusCode::INTERNAL_SERVER_ERROR, "the list of files cannot be read")
    })
}

/// The size of each backup, and how much its machine had to send.
pub fn sizes(db: &Connection) -> rusqlite::Result<HashMap<u64, (u64, u64)>> {
    let mut query = db.prepare("SELECT number, size, added FROM recording")?;
    query.query_map([], |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?))))?.collect()
}

fn machine_of(db: &Connection, number: u64) -> rusqlite::Result<String> {
    db.query_row("SELECT machine FROM recording WHERE number = ?", [number], |row| row.get(0))
}

/// What is directly in a folder. Folders first. One that is in several parts of the backup is shown once.
pub fn folder(
    db: &Connection,
    number: u64,
    part: Option<&str>,
    path: &str,
    skip: usize,
) -> rusqlite::Result<Vec<Entry>> {
    let machine = machine_of(db, number)?;
    let query = format!(
        "SELECT {} FROM file WHERE folder = (SELECT id FROM folder WHERE path = :path)
             AND ifnull(part = :part, TRUE) AND {IN}
         GROUP BY name, iif(kind = 'dir', NULL, part) ORDER BY kind <> 'dir', name LIMIT {PAGE} OFFSET :skip",
        Entry::COLUMNS
    );
    let place = named_params! { ":path": path, ":part": part, ":machine": machine, ":number": number, ":skip": skip };
    db.prepare(&query)?.query_map(place, Entry::read)?.collect()
}

/// One file or folder of a backup, from each part that has it.
pub fn entries(db: &Connection, number: u64, part: Option<&str>, path: &str) -> rusqlite::Result<Vec<Entry>> {
    let (machine, (folder, name)) = (machine_of(db, number)?, split(path));
    let query = format!(
        "SELECT {} FROM file WHERE folder = (SELECT id FROM folder WHERE path = :path) AND name = :name
             AND ifnull(part = :part, TRUE) AND {IN}",
        Entry::COLUMNS
    );
    let place = named_params! { ":path": folder, ":name": name, ":part": part, ":machine": machine, ":number": number };
    db.prepare(&query)?.query_map(place, Entry::read)?.collect()
}

/// How much is in a folder of a backup, with everything below it.
pub fn weight(db: &Connection, number: u64, part: &str, path: &str) -> rusqlite::Result<u64> {
    let below = format!("{}/", path.trim_end_matches('/'));
    let query = format!(
        "SELECT CAST(total(size) AS INTEGER) FROM file WHERE part = :part AND {IN}
             AND folder IN (SELECT id FROM folder WHERE path = :path OR substr(path, 1, length(:below)) = :below)"
    );
    let place = named_params! { ":path": path, ":below": below, ":part": part, ":machine": machine_of(db, number)?, ":number": number };
    db.query_row(&query, place, |row| row.get(0))
}

/// Searches all backups. With a slash in it, the text is compared with the whole path.
pub fn find(db: &Connection, text: &str, skip: usize) -> rusqlite::Result<Vec<Found>> {
    let place = if text.contains('/') { "(SELECT path || '/' || name FROM folder WHERE id = folder)" } else { "name" };
    let pattern = format!("%{}%", text.replace('\\', r"\\").replace('%', r"\%").replace('_', r"\_"));
    // SQLite takes the other columns from the row with the largest `first`.
    let query = format!(
        "SELECT {}, machine, count(*), max(first) FROM file WHERE {place} LIKE ? ESCAPE '\\'
         GROUP BY machine, part, folder, name ORDER BY name, folder LIMIT {PAGE} OFFSET ?",
        Entry::COLUMNS
    );
    let found = |row: &Row| Ok(Found { newest: Entry::read(row)?, machine: row.get(9)?, versions: row.get(10)? });
    db.prepare(&query)?.query_map(params![pattern, skip], found)?.collect()
}

/// Every version of a file, oldest first.
pub fn versions(db: &Connection, machine: &str, part: Option<&str>, path: &str) -> rusqlite::Result<Vec<Entry>> {
    let (folder, name) = split(path);
    let query = format!(
        "SELECT {} FROM file WHERE folder = (SELECT id FROM folder WHERE path = ?) AND name = ? AND machine = ?
             AND ifnull(part = ?, TRUE) ORDER BY first",
        Entry::COLUMNS
    );
    db.prepare(&query)?.query_map(params![folder, name, machine, part], Entry::read)?.collect()
}

/// What is different between two backups of one machine. A folder only counts when it is new or gone, because its
/// time changes with everything in it.
pub fn compare(db: &Connection, before: u64, after: u64, skip: usize) -> rusqlite::Result<Vec<Change>> {
    let machine = machine_of(db, before)?;
    if machine != machine_of(db, after)? {
        return Err(rusqlite::Error::QueryReturnedNoRows);
    }
    let has = |number| format!("(first <= {number} AND (gone IS NULL OR gone > {number}))");
    let size = |number| format!("max(CASE WHEN {} THEN size END)", has(number));
    let query = format!(
        "SELECT part, (SELECT path FROM folder WHERE id = folder), name,
             CASE count(*) WHEN 2 THEN 'changed' ELSE iif(max({new}), 'added', 'removed') END, {}, {}
         FROM file WHERE machine = ? AND {} <> {new} GROUP BY part, folder, name
         HAVING count(*) = 1 OR max(kind <> 'dir') ORDER BY 2, name LIMIT {PAGE} OFFSET ?",
        size(before),
        size(after),
        has(before),
        new = has(after),
    );
    let change = |row: &Row| {
        Ok(Change {
            part: row.get(0)?,
            folder: row.get(1)?,
            name: row.get(2)?,
            change: row.get(3)?,
            before: row.get(4)?,
            after: row.get(5)?,
        })
    };
    db.prepare(&query)?.query_map(params![machine, skip], change)?.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A backup of `machine`, and a line for each file: its path, its size and its time.
    fn held(number: u64, machine: &str) -> Held {
        let parts = [("files".to_string(), number.to_string())].into();
        Held { number, keep: false, trashed: false, machine: machine.into(), parts }
    }

    fn files(of: &'static [&'static str]) -> anyhow::Result<(Summary, Nodes)> {
        let summary = Summary { total_bytes_processed: of.len() as u64, data_added_packed: 1 };
        Ok((
            summary,
            Box::new(of.iter().map(|line| {
                let [path, size, time] = line.split(' ').collect::<Vec<_>>()[..] else {
                    anyhow::bail!("restic failed")
                };
                let kind = if size == "dir" { "dir" } else { "file" };
                Ok(Node {
                    path: path.into(),
                    kind: kind.into(),
                    size: size.parse().unwrap_or(0),
                    mode: 0o100_644,
                    mtime: format!("2026-01-01T{time}"),
                    ctime: String::new(),
                })
            })),
        ))
    }

    const NONE: BTreeSet<u64> = BTreeSet::new();

    /// Runs `test` with a catalogue in a folder of its own.
    fn with_catalogue(name: &str, test: impl FnOnce(&std::path::Path)) {
        let folder = std::env::temp_dir().join(format!("respaldo-catalogue-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        test(&folder.join("site"));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    const HISTORY: [&[&str]; 5] = [
        &[],
        &["/www dir 01:00:00Z", "/www/a 1 01:00:00Z", "/www/b 2 01:00:00Z", "/www/c_d 3 01:00:00Z"],
        // The same moment in another time zone, a changed file, one that is gone and a new one.
        &["/www dir 02:00:00Z", "/www/a 1 02:00:00+01:00", "/www/b 20 02:00:00Z", "/www/new dir 02:00:00Z"],
        &["/other 9 01:00:00Z"],
        &["/www dir 02:00:00Z", "/www/a 1 01:00:00Z", "/www/b 2 01:00:00Z", "/www/new dir 02:00:00Z"],
    ];

    fn history(snapshot: &str) -> anyhow::Result<(Summary, Nodes)> {
        files(HISTORY[snapshot.parse::<usize>()?])
    }

    #[test]
    fn it_knows_every_version_of_every_file() {
        with_catalogue("versions", |path| {
            let all = [held(1, "a.m1"), held(2, "a.m1"), held(3, "a.m2"), held(4, "a.m1")];
            catch_up(path, &all[..2], &NONE, history).unwrap();
            catch_up(path, &all, &NONE, history).unwrap();
            let db = open(path).unwrap();
            let names = |number| {
                let entries = folder(&db, number, None, "/www", 0).unwrap();
                entries.into_iter().map(|e| (e.name, e.size, e.first, e.last)).collect::<Vec<_>>()
            };
            let row = |name: &str, size, first, last| (name.to_string(), size, first, last);
            assert_eq!(names(1), [row("a", 1, 1, 4), row("b", 2, 1, 1), row("c_d", 3, 1, 1)]);
            assert_eq!(names(2), [row("new", 0, 2, 4), row("a", 1, 1, 4), row("b", 20, 2, 2)]);
            assert_eq!(names(4), [row("new", 0, 2, 4), row("a", 1, 1, 4), row("b", 2, 4, 4)]);
            assert_eq!(names(3), [], "another machine");
            let weights = [(1, "/www"), (2, "/www"), (2, "/"), (2, "/ww"), (3, "/")]
                .map(|(n, path)| weight(&db, n, "files", path));
            assert_eq!(weights.map(Result::unwrap), [6, 21, 21, 0, 9]);
            assert_eq!(sizes(&db).unwrap(), [(1, (4, 1)), (2, (4, 1)), (3, (1, 1)), (4, (4, 1))].into());
            let sizes =
                |path| versions(&db, "a.m1", Some("files"), path).unwrap().iter().map(|e| e.size).collect::<Vec<_>>();
            assert_eq!((sizes("/www/b"), sizes("/www/a"), sizes("/other")), (vec![2, 20, 2], vec![1], vec![]));
            assert_eq!(entries(&db, 2, None, "/www/b").unwrap()[0].size, 20);
            assert!(entries(&db, 2, None, "/www/c_d").unwrap().is_empty() && entries(&db, 9, None, "/www/a").is_err());
            assert!(entries(&db, 2, Some("other"), "/www/b").unwrap().is_empty());

            let found = |text| {
                let found = find(&db, text, 0).unwrap();
                found.into_iter().map(|f| (f.newest.name, f.newest.size, f.versions, f.newest.last)).collect::<Vec<_>>()
            };
            assert_eq!(found("B"), [row("b", 2, 3, 4)]);
            assert_eq!((found("_"), found("%")), (vec![row("c_d", 3, 1, 1)], vec![]));
            assert_eq!(found("ww/a"), [row("a", 1, 1, 4)]);

            let changes = |a, b| {
                let changes = compare(&db, a, b, 0).unwrap();
                changes.into_iter().map(|c| (c.name, c.change, c.before, c.after)).collect::<Vec<_>>()
            };
            let row = |name: &str, change: &str, before, after| (name.to_string(), change.to_string(), before, after);
            assert_eq!(
                changes(1, 2),
                [
                    row("b", "changed", Some(2), Some(20)),
                    row("c_d", "removed", Some(3), None),
                    row("new", "added", None, Some(0))
                ]
            );
            assert_eq!(changes(2, 4), [row("b", "changed", Some(20), Some(2))]);
            assert!(compare(&db, 1, 3, 0).is_err(), "two machines cannot be compared");
        });
    }

    #[test]
    fn a_backup_that_cannot_be_read_only_stops_its_own_machine() {
        with_catalogue("unreadable", |path| {
            let all = [held(1, "a.m1"), held(3, "a.m2"), held(4, "a.m1")];
            let list = |snapshot: &str| if snapshot == "1" { files(&["bad"]) } else { history(snapshot) };
            let failed = catch_up(path, &all, &NONE, list).unwrap();
            let failed: Vec<_> = failed.iter().map(|(backup, e)| (backup.number, e.to_string())).collect();
            assert_eq!(failed, [(1, "restic failed".to_string())]);
            let db = open(path).unwrap();
            assert_eq!(folder(&db, 3, None, "/", 0).unwrap().len(), 1);
            assert!(machine_of(&db, 1).is_err() && machine_of(&db, 4).is_err(), "nothing is wrong or missing in it");
            catch_up(path, &all, &NONE, history).unwrap();
            assert_eq!(folder(&db, 4, None, "/www", 0).unwrap().len(), 3);
        });
    }

    #[test]
    fn a_backup_that_the_owner_accepted_without_its_files_does_not_stop_the_next() {
        with_catalogue("accepted", |path| {
            let all = [held(1, "a.m1"), held(2, "a.m1"), held(4, "a.m1")];
            let list = |snapshot: &str| if snapshot == "2" { files(&["bad"]) } else { history(snapshot) };
            assert_eq!(catch_up(path, &all, &[2].into(), list).unwrap().len(), 0);
            let db = open(path).unwrap();
            let count = |number| folder(&db, number, None, "/www", 0).unwrap().len();
            assert_eq!([1, 2, 4].map(count), [3, 0, 3]);
        });
    }

    #[test]
    fn what_a_machine_makes_up_does_not_stop_the_list() {
        let Snapshot { summary } = serde_json::from_str("{}").unwrap();
        let node: Node =
            serde_json::from_str(r#"{"path": "/a", "type": "file", "size": 18446744073709551615}"#).unwrap();
        let summary = Summary { total_bytes_processed: u64::MAX, ..summary };
        let once = std::cell::RefCell::new(Some((summary, Box::new(iter::once(Ok(node))) as Nodes)));
        with_catalogue("made-up", |path| {
            let list = |_: &str| once.take().context("only one");
            assert!(catch_up(path, &[held(1, "a.m1")], &NONE, list).unwrap().is_empty());
            let db = open(path).unwrap();
            assert_eq!(weight(&db, 1, "files", "/").unwrap(), i64::MAX as u64);
            assert_eq!(sizes(&db).unwrap(), [(1, (i64::MAX as u64, 0))].into());

            let endless = |_: &str| {
                let line = |n| format!(r#"{{"path": "/{n}", "type": "file"}}"#);
                let nodes = (0..).map(move |n: u64| Ok(serde_json::from_str::<Node>(&line(n))?));
                Ok((Summary::default(), Box::new(nodes) as Nodes))
            };
            let failed = catch_up(path, &[held(1, "a.m1"), held(2, "a.m1")], &NONE, endless).unwrap();
            assert_eq!(failed[0].1.to_string(), "it has more than 1000 files");
        });
    }

    #[test]
    fn files_whose_names_look_the_same_do_not_stop_the_list() {
        with_catalogue("same", |path| {
            let list = |_: &str| files(&["/\u{fffd} 1 01:00:00Z", "/\u{fffd} 1 01:00:00Z", "/a 1 01:00:00Z"]);
            catch_up(path, &[held(1, "a.m1"), held(2, "a.m1")], &NONE, list).unwrap();
            assert_eq!(folder(&open(path).unwrap(), 2, None, "/", 0).unwrap().len(), 2);
        });
    }

    #[test]
    fn it_sees_when_most_files_are_gone_or_different() {
        with_catalogue("upheaval", |path| {
            // A backup of `count` files. Those from `other` on have another size, and all have another time.
            let backups = [(150, 150), (150, 51), (150, 50), (49, 49), (99, 99), (201, 201), (201, 101)];
            let list = |snapshot: &str| {
                let number = snapshot.parse::<usize>()? - 1;
                let (count, other) = backups[number];
                let line = move |n| Node {
                    path: format!("/{n}"),
                    kind: "file".into(),
                    size: if n < other { 1 } else { 2 + number as u64 },
                    mode: 0,
                    mtime: format!("2026-01-01T0{number}:00:00Z"),
                    ctime: String::new(),
                };
                Ok((Summary::default(), Box::new((0..count).map(move |n| Ok(line(n)))) as Nodes))
            };
            catch_up(path, &[1, 2, 3, 4, 5, 6, 7].map(|number| held(number, "a.m1")), &NONE, list).unwrap();
            let db = open(path).unwrap();
            let of = |number| upheaval(&db, number, "a.m1").unwrap();
            assert_eq!([1, 2, 5, 6, 7].map(of), [const { None }; 5]);
            assert_eq!(of(3).unwrap(), "100 of the 150 files of a.m1 are gone or different");
            assert_eq!(of(4).unwrap(), "101 of the 150 files of a.m1 are gone or different");
        });
    }

    #[test]
    fn a_full_disk_is_no_damage() {
        let error = |code| anyhow::Error::from(rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None));
        assert!(!damaged(&error(rusqlite::ffi::SQLITE_FULL)) && !damaged(&error(rusqlite::ffi::SQLITE_BUSY)));
        assert!(damaged(&error(rusqlite::ffi::SQLITE_CORRUPT)) && damaged(&error(rusqlite::ffi::SQLITE_NOTADB)));
    }

    #[test]
    fn it_forgets_backups_that_are_gone() {
        with_catalogue("gone", |path| {
            let mut all = vec![held(1, "a.m1"), held(2, "a.m1"), held(4, "a.m1")];
            catch_up(path, &all, &NONE, history).unwrap();
            all.remove(1);
            catch_up(path, &all, &NONE, history).unwrap();
            let db = open(path).unwrap();
            let left = versions(&db, "a.m1", None, "/www/b").unwrap();
            assert_eq!(left.iter().map(|e| (e.size, e.first, e.last)).collect::<Vec<_>>(), [(2, 1, 1), (2, 4, 4)]);
            let new = &entries(&db, 4, None, "/www/new").unwrap()[0];
            assert_eq!((new.first, new.last), (4, 4));
            all.remove(0);
            catch_up(path, &all, &NONE, history).unwrap();
            assert!(find(&db, "c_d", 0).unwrap().is_empty());
        });
    }

    #[test]
    fn half_a_list_is_no_backup_and_a_damaged_catalogue_is_made_again() {
        with_catalogue("damaged", |path| {
            catch_up(path, &[held(1, "a.m1")], &NONE, history).unwrap();
            let all = [held(1, "a.m1"), held(2, "a.m1")];
            let failed = catch_up(path, &all, &NONE, |_| files(&["/www dir 02:00:00Z", "broken"])).unwrap();
            assert_eq!(failed.len(), 1);
            assert_eq!(open(path).unwrap().query_row("SELECT count(*) FROM file", [], |row| row.get(0)), Ok(4));
            catch_up(path, &all[1..], &NONE, history).unwrap(); // the first one is missing now
            catch_up(path, &all, &NONE, history).unwrap();
            let db = open(path).unwrap();
            assert_eq!(folder(&db, 1, None, "/www", 0).unwrap().len(), 3);
            assert_eq!(entries(&db, 2, None, "/www/b").unwrap()[0].size, 20);
            remove(path).unwrap();
            std::fs::write(path, "this is no database".repeat(100)).unwrap();
            assert!(damaged(&catch_up(path, &all, &NONE, history).unwrap_err()));
        });
    }
}
