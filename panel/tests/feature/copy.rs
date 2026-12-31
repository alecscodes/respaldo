//! The copy of the panel itself, and how it comes back.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{env, fs, thread};

use app::actions::copy_panel;
use app::config::Panel;
use app::storage;
use laravel::config::Env;
use laravel::config::database::ConnectionConfig;
use laravel::db::{self, DatabaseManager};
use laravel::model::update;
use laravel::testing::prelude::*;

use crate::fake_vault::alex;

const KEY: &str = "base64:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

/// An empty folder that is deleted at the end of the test.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        let path = env::temp_dir()
            .join("respaldo-panel-tests")
            .join(laravel::str::random(16));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn names(&self) -> Vec<String> {
        let names = fs::read_dir(&self.0).unwrap();
        let mut names: Vec<_> = names
            .map(|file| file.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn is_private(path: &Path) -> bool {
    fs::metadata(path).unwrap().permissions().mode() & 0o777 == 0o600
}

fn environment(data: &Folder, copy: &Folder, more: &[(&str, &str)]) -> Env {
    let database = format!("sqlite://{}/panel.sqlite?mode=rwc&journal_mode=wal", data.0.display());
    let copy = copy.0.display().to_string();
    let own = [
        ("DATABASE_URL", database.as_str()),
        ("RESPALDO_COPY_FOLDER", copy.as_str()),
    ];
    Env::from_iter(own.into_iter().chain(more.iter().copied()))
}

/// With a database of its own, because the usual one is in a transaction, which SQLite does not copy.
fn in_a_folder() -> Application {
    let folder = Folder::new();
    let envs = [
        (
            "DATABASE_URL",
            format!("sqlite://{}/panel.sqlite?mode=rwc", folder.0.display()),
        ),
        ("RESPALDO_COPY_FOLDER", folder.0.join("copy").display().to_string()),
        ("APP_KEY", KEY.to_owned()),
        ("CACHE_STORE", "database".to_owned()),
    ];
    fs::create_dir(folder.0.join("copy")).unwrap();
    std::mem::forget(folder); // the test deletes it
    app::testing::without_database().with_envs(envs).create()
}

#[laravel::test(app = in_a_folder)]
async fn the_copy_has_what_is_needed_and_changes_only_with_the_data(app: Application) -> laravel::Result<()> {
    let copy = Folder(PathBuf::from(
        app.config().section::<Panel>().copy_folder.clone().unwrap(),
    ));
    let _all = Folder(copy.0.parent().unwrap().to_owned());
    app.command("migrate --force").await.assert_successful();
    let mut alex = alex().await?;
    app.get("/sign-in").await.assert_ok(); // makes a session
    app.command("panel:copy").await.assert_successful();
    assert_eq!(copy.names(), ["key", "panel.sqlite"]);
    let database = copy.0.join("panel.sqlite");
    assert!(is_private(&copy.0.join("key")) && is_private(&database));
    assert_eq!(fs::read_to_string(copy.0.join("key"))?, KEY);

    let first = fs::read(&database)?;
    let made = fs::metadata(&database)?.modified()?;
    app.get("/sign-in").await.assert_ok();
    laravel::cache::put("last-check", "now", 1.hour()).await?;
    copy_panel().await?;
    assert_eq!(
        fs::metadata(&database)?.modified()?,
        made,
        "nothing that matters is different"
    );
    update!(alex { is_admin: true }).await?;
    copy_panel().await?;
    assert_ne!(fs::read(&database)?, first);
    assert_eq!(copy.names(), ["key", "panel.sqlite"]);

    fs::write(copy.0.join("key"), "base64:another")?;
    let kept = fs::read(&database)?;
    update!(alex { is_admin: false }).await?;
    app.command("panel:copy").await.assert_failed();
    assert_eq!(fs::read_to_string(copy.0.join("key"))?, "base64:another");
    assert_eq!(fs::read(&database)?, kept, "the copy of another panel is not lost");
    fs::write(copy.0.join("key"), KEY)?;

    // On a new server the copy is the database, without the sessions.
    let data = Folder::new();
    assert_eq!(storage::prepare(&environment(&data, &copy, &[]))?, KEY);
    assert_eq!(data.names(), ["key", "panel.lock", "panel.sqlite"]);
    let address = format!("sqlite://{}?mode=rw", data.0.join("panel.sqlite").display());
    let database = laravel::resolve::<DatabaseManager>().await?;
    let restored = database.connect(ConnectionConfig::new(address))?;
    let count = async |table: &str| restored.table(table).count().await;
    assert_eq!(
        (count("users").await?, count("sessions").await?, count("cache").await?),
        (1, 0, 0)
    );
    assert!(
        db::table("sessions").count().await? > 0,
        "only the copy is without them"
    );
    Ok(())
}

#[laravel::test]
async fn without_a_folder_nothing_is_copied(app: Application) -> laravel::Result<()> {
    app.command("panel:copy").await.assert_failed();
    copy_panel().await
}

#[test]
fn the_copy_never_takes_the_place_of_a_database() {
    let (data, copy) = (Folder::new(), Folder::new());
    fs::write(copy.0.join("key"), KEY).unwrap();
    fs::write(copy.0.join("panel.sqlite"), "the copy").unwrap();
    fs::write(data.0.join("panel.sqlite"), "the database").unwrap();
    let problem = storage::prepare(&environment(&data, &copy, &[])).unwrap_err();
    assert!(problem.to_string().starts_with("The key of the database is missing."));
    assert_eq!(
        data.names(),
        ["panel.lock", "panel.sqlite"],
        "a new key would open nothing"
    );
    fs::write(data.0.join("key"), "base64:own").unwrap();
    assert_eq!(storage::prepare(&environment(&data, &copy, &[])).unwrap(), "base64:own");
    assert_eq!(fs::read_to_string(data.0.join("panel.sqlite")).unwrap(), "the database");

    fs::remove_file(data.0.join("panel.sqlite")).unwrap();
    // SQLite would mix what the lost one left behind into the copy.
    fs::write(data.0.join("panel.sqlite-wal"), "of the lost one").unwrap();
    fs::write(data.0.join("panel.sqlite-shm"), "of the lost one").unwrap();
    assert_eq!(storage::prepare(&environment(&data, &copy, &[])).unwrap(), KEY);
    assert_eq!(data.names(), ["key", "panel.lock", "panel.sqlite"]);
    assert_eq!(fs::read_to_string(data.0.join("panel.sqlite")).unwrap(), "the copy");
    assert!(is_private(&data.0.join("panel.sqlite")) && is_private(&data.0.join("key")));
}

/// The panel and its jobs start at the same time. What the first one has written since is not lost.
#[test]
fn only_one_program_puts_the_copy_back() {
    let (data, copy) = (Folder::new(), Folder::new());
    fs::write(copy.0.join("key"), KEY).unwrap();
    fs::write(copy.0.join("panel.sqlite"), "the copy").unwrap();
    let turn = fs::File::create(data.0.join("panel.lock")).unwrap();
    turn.lock().unwrap();
    let second = environment(&data, &copy, &[]);
    let second = thread::spawn(move || storage::prepare(&second));
    thread::sleep(Duration::from_millis(300));
    assert!(!second.is_finished(), "it waits for the first one");
    fs::write(data.0.join("key"), KEY).unwrap();
    fs::write(data.0.join("panel.sqlite"), "changed since").unwrap();
    drop(turn);
    assert_eq!(second.join().unwrap().unwrap(), KEY);
    assert_eq!(
        fs::read_to_string(data.0.join("panel.sqlite")).unwrap(),
        "changed since"
    );
}

/// With another key nobody could sign in, because the two-factor secrets could not be read.
#[test]
fn a_copy_with_another_key_is_not_used() {
    let (data, copy) = (Folder::new(), Folder::new());
    fs::write(copy.0.join("key"), KEY).unwrap();
    fs::write(copy.0.join("panel.sqlite"), "the copy").unwrap();
    let other = environment(&data, &copy, &[("APP_KEY", "base64:other")]);
    assert!(storage::prepare(&other).unwrap_err().to_string().contains("APP_KEY"));
    assert_eq!(data.names(), ["panel.lock"]);
    let same = environment(&data, &copy, &[("APP_KEY", KEY)]);
    assert_eq!(storage::prepare(&same).unwrap(), KEY);
}

#[test]
fn without_the_address_of_the_database_nothing_is_made() {
    let problem = storage::prepare(&Env::from_iter([("APP_KEY", "")])).unwrap_err();
    assert_eq!(problem.to_string(), "DATABASE_URL is not set");
    assert!(!Path::new("key").exists());
}

#[test]
fn a_key_is_made_once_and_that_of_the_environment_wins() {
    let (data, copy) = (Folder::new(), Folder::new());
    let first = storage::prepare(&environment(&data, &copy, &[])).unwrap();
    assert!(first.starts_with("base64:") && first.len() == KEY.len(), "{first}");
    assert_eq!(storage::prepare(&environment(&data, &copy, &[])).unwrap(), first);
    assert!(is_private(&data.0.join("key")) && is_private(&data.0.join("panel.sqlite")));
    let own = environment(&data, &copy, &[("APP_KEY", KEY)]);
    assert_eq!(storage::prepare(&own).unwrap(), KEY);

    // As a shell writes it, and as Docker Compose passes on a variable that is not set.
    fs::write(data.0.join("key"), format!("{KEY}\n")).unwrap();
    let empty = environment(&data, &copy, &[("APP_KEY", "")]);
    assert_eq!(storage::prepare(&empty).unwrap(), KEY);
}
