//! Where the database and the application key are on the disk, and how they come back after the server was lost.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use laravel::config::Env;
use laravel::crypt::{Cipher, Encrypter};

/// The names in the folder of the copy.
pub const DATABASE: &str = "panel.sqlite";
pub const KEY: &str = "key";

/// Runs before anything else. When the database is missing and there is a copy, the copy takes its place. Gives the
/// application key: that of the environment, or the one in the file beside the database, which is made here once.
pub fn prepare(env: &Env) -> io::Result<String> {
    let database = database(env).ok_or_else(|| io::Error::other("DATABASE_URL is not set"))?;
    let key_file = database.with_file_name(KEY);
    let own_key = env.get::<String>("APP_KEY");
    if let Some(copy) = env.get::<PathBuf>("RESPALDO_COPY_FOLDER")
        && copy.join(DATABASE).exists()
        && let _turn = lock(&database)?
        && !database.exists()
    {
        let key = read_key(&copy.join(KEY))?;
        if own_key.as_ref().is_some_and(|own| *own != key) {
            let problem = format!(
                "APP_KEY is not the key of the copy in {}. Take it out of the environment",
                copy.display()
            );
            return Err(io::Error::other(problem));
        }
        replace(&key_file, key.as_bytes())?;
        // SQLite would mix what is left of the lost one into it.
        for rest in ["-wal", "-shm"] {
            remove(&PathBuf::from(format!("{}{rest}", database.display())))?;
        }
        put(&database, &fs::read(copy.join(DATABASE))?)?;
        eprintln!("The panel was put back from the copy in {}", copy.display());
    }
    let key = match own_key {
        Some(key) => key,
        None => own_or_new_key(&key_file, &database)?,
    };
    if !database.exists() {
        put(&database, b"")?; // SQLite would let everybody read the file that it makes
    }
    Ok(key)
}

/// With a new key nobody could sign in to a database that is there, so then it has to be the old one.
fn own_or_new_key(key_file: &Path, database: &Path) -> io::Result<String> {
    if !key_file.exists() {
        if fs::metadata(database).is_ok_and(|file| file.len() > 0) {
            let problem = format!(
                "The key of the database is missing. Put it back as {}",
                key_file.display()
            );
            return Err(io::Error::other(problem));
        }
        put(key_file, Encrypter::generate_key(Cipher::Aes256Cbc).as_bytes())?;
    }
    read_key(key_file)
}

/// The panel and its jobs can start at the same time. The second one waits here until the first one is done.
fn lock(database: &Path) -> io::Result<fs::File> {
    let file = fs::File::create(database.with_extension("lock"))?;
    file.lock()?;
    Ok(file)
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

fn read_key(path: &Path) -> io::Result<String> {
    Ok(fs::read_to_string(path)?.trim().to_owned())
}

/// The file in `DATABASE_URL`, such as `sqlite://storage/app/database.sqlite?mode=rwc`.
fn database(env: &Env) -> Option<PathBuf> {
    let url = env.get::<String>("DATABASE_URL")?;
    let path = url.split('?').next().unwrap_or_default();
    let path = path.trim_start_matches("sqlite:").trim_start_matches("//");
    Some(env.get::<PathBuf>("APP_BASE_PATH").unwrap_or_default().join(path))
}

/// Writes a file that is not there yet. When two programs start at once, both go on with the file of the first.
fn put(path: &Path, content: &[u8]) -> io::Result<()> {
    let new = write_beside(path, content)?;
    let placed = fs::hard_link(&new, path);
    fs::remove_file(new)?;
    match placed {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
        _ => Ok(()),
    }
}

/// Writes a file whole or not at all.
pub fn replace(path: &Path, content: &[u8]) -> io::Result<()> {
    fs::rename(write_beside(path, content)?, path)
}

/// Only its owner can read the file, not only from now on but from the start.
fn write_beside(path: &Path, content: &[u8]) -> io::Result<PathBuf> {
    let new = PathBuf::from(format!("{}.{}", path.display(), laravel::str::random(8)));
    let mut file = fs::File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&new)?;
    file.write_all(content)?;
    file.sync_all()?;
    Ok(new)
}
