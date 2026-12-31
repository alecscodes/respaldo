//! `respaldo add`, `edit` and `remove`: each app in a file of its own, so that `config.toml` belongs to people alone.

use crate::{
    Output, backup,
    config::{self, App, Config, app_path, read_app, remove_file, secrets, write_private},
    cron,
    database::Database,
    detect::{Found, Login, Server, app_name, look, part_name, usual_places},
    doctor, prompt,
    restic::until_stopped,
    schedule,
};
use anyhow::{Context, Result, anyhow, ensure};
use respaldo_protocol::{Clock, valid_name, warn};
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs, iter, mem,
    path::{Path, PathBuf},
};

/// What is not said here is found out, or asked on a terminal if nothing is said at all.
#[derive(clap::Args)]
pub struct Options {
    /// A file or folder to back up. Can be repeated
    #[arg(long)]
    path: Vec<PathBuf>,
    /// What to leave out, or `none`. Can be repeated. By default caches, and packages that a lock file describes
    #[arg(long)]
    exclude: Vec<String>,
    /// `mysql:shop`, `postgres:shop`, the path of an SQLite file, or `none`. Can be repeated. By default the database
    /// in `.env` or `wp-config.php`
    #[arg(long)]
    database: Vec<String>,
    /// When it is backed up by itself, such as 03:00. Can be repeated
    #[arg(long, value_parser = |text: &str| Clock::try_from(text.to_string()))]
    at: Vec<Clock>,
    /// Do not change the crontab, only print the line for it
    #[arg(long)]
    no_cron: bool,
}

impl Options {
    fn is_empty(&self) -> bool {
        self.path.is_empty() && self.exclude.is_empty() && self.database.is_empty() && self.at.is_empty()
    }
}

pub async fn add(path: &Path, name: Option<String>, options: &Options, json: bool) -> Result<Output> {
    let config = config::load(path)?;
    let asking = prompt::is_possible() && options.is_empty();
    ensure!(
        asking || !options.path.is_empty() || !options.database.is_empty(),
        "say what to back up, such as: respaldo add site --path /home/me/site"
    );
    let mut found = if asking { choose(&config)? } else { look_at(&options.path)? };
    let name = match name {
        None if asking => prompt::ask("A name for it", &app_name(&found.paths[0]))?,
        name => name.context("give it a name, such as: respaldo add site --path /home/me/site")?,
    };
    ensure!(valid_name(&name), "{name:?} is not a valid app name: use a-z, 0-9 and dashes");
    let _lock = schedule::try_lock(&config.state.join("respaldo.add"))?.context("another app is being added now")?;
    let config = config::load(path)?; // the one that was added before can have the same name
    ensure!(!config.apps.contains_key(&name), "{name} is already there. To change it: respaldo edit {name}");
    let at = settle(&mut found, options, asking, "03:00")?;
    let files = save(path, &name, found, vec![])?;
    let result = async {
        let config = config::load(path)?;
        backup::init(&config, &name).await?;
        if !at.is_empty() {
            backup::schedule(&config, &name, &at).await?;
        }
        Ok(config)
    };
    let config = until_stopped(result).await.or_else(|e: anyhow::Error| {
        files.iter().try_for_each(fs::remove_file)?;
        Err(e.context("nothing was added"))
    })?;
    until_stopped(finish(&config, &name, "added", options, asking, json)).await
}

pub async fn edit(path: &Path, name: &str, options: &Options, json: bool) -> Result<Output> {
    let config = config::load(path)?;
    let times = config.known(name)?.at.iter().map(|at| String::from(*at)).collect::<Vec<_>>();
    let mut app = read_app(&own_file(&config, name)?)?;
    let asking = prompt::is_possible() && options.is_empty();
    ensure!(asking || !options.is_empty(), "say what to change, such as: respaldo edit {name} --exclude node_modules");
    let paths = match asking {
        true => {
            let known: Vec<_> = app.paths.iter().map(|path| path.display().to_string()).collect();
            ask_items("Files and folders, separated by commas", &known)?.into_iter().map(PathBuf::from).collect()
        }
        false => options.path.clone(),
    };
    if !paths.is_empty() {
        app.paths = look_at(&paths)?.paths;
    }
    let before = secrets(path, &app);
    let databases =
        app.databases.into_iter().map(|(part, database)| (part, Login { database, secret: None })).collect();
    let mut found = Found { paths: app.paths, exclude: app.exclude, databases, ..Found::default() };
    let times = if times.is_empty() { "none".into() } else { times.join(", ") };
    let at = settle(&mut found, options, asking, &times)?;
    let has_times = !app.at.is_empty(); // in its file, and then those of the panel do not count
    let changed = asking || !options.at.is_empty();
    save(path, name, found, if has_times && changed { at.clone() } else { app.at })?;
    let config = config::load(path)?;
    before.difference(&secrets(path, config.known(name)?)).try_for_each(|file| remove_file(file))?;
    if !has_times && changed {
        backup::schedule(&config, name, &at).await?;
    }
    until_stopped(finish(&config, name, "changed", options, asking, json)).await
}

pub fn remove(config: &Config, name: &str, yes: bool) -> Result<Output> {
    let app = config.known(name)?;
    let file = own_file(config, name)?;
    prompt::confirm(&format!("Stop backing up {name} on this machine? Its backups stay on the server."), yes)?;
    secrets(&config.path, app).iter().chain([&file]).try_for_each(|file| remove_file(file))?;
    let text = format!(
        "{name} is not backed up from this machine any more. Its backups stay on the server, and its password in {}",
        app.password_file.display()
    );
    Ok(Output::new(text, json!({"app": name, "removed": true})))
}

fn own_file(config: &Config, name: &str) -> Result<PathBuf> {
    config.known(name)?;
    let file = app_path(&config.path, name);
    ensure!(file.exists(), "{name} is in {}, which only you change", config.path.display());
    Ok(file)
}

/// From what was found on this machine, or any other folder.
fn choose(config: &Config) -> Result<Found> {
    let mut found = usual_places(&config::home()?, Path::new("/"));
    let real = |path: &PathBuf| path.canonicalize().ok();
    let known: Vec<_> = config.apps.values().flat_map(|app| &app.paths).map(real).collect();
    found.retain(|site| !known.contains(&real(&site.paths[0])));
    for (n, site) in found.iter().enumerate() {
        warn(format!("{:>3}  {:<10} {}", n + 1, site.kind, site.paths[0].display()));
    }
    let answer = match found.len() {
        0 => prompt::ask("Folder to back up", "")?,
        _ => prompt::ask("Which one? A number, or the path of another folder", "1")?,
    };
    match answer.parse::<usize>() {
        Ok(n) if (1..=found.len()).contains(&n) => Ok(found.swap_remove(n - 1)),
        _ => look_at(&[answer.into()]),
    }
}

fn look_at(paths: &[PathBuf]) -> Result<Found> {
    let mut all = Found::default();
    for path in paths {
        let found = look(&config::full_path(path)?);
        all.paths.extend(found.paths);
        all.exclude.extend(found.exclude);
        found.databases.into_iter().for_each(|(part, login)| insert(&mut all.databases, part, login));
    }
    Ok(all)
}

/// With a number at the end of its name, if another one has that name.
fn insert(databases: &mut BTreeMap<String, Login>, part: String, login: Login) {
    if databases.values().all(|known| *known != login) {
        let others = (2..).map(|n| format!("{part}-{n}"));
        let free = iter::once(part.clone()).chain(others).find(|name| !databases.contains_key(name));
        databases.insert(free.expect("there is always a next number"), login);
    }
}

/// Takes over the options, or asks. Returns when the app is backed up.
fn settle(found: &mut Found, options: &Options, asking: bool, times: &str) -> Result<Vec<Clock>> {
    let mut databases = options.database.clone();
    if !options.exclude.is_empty() {
        found.exclude = options.exclude.iter().filter(|text| *text != "none").cloned().collect();
    }
    let mut at = options.at.clone();
    if asking {
        warn("\nEverything in these folders is backed up, also `.env`, uploads and storage.");
        warn("In the next answers, separate more than one with commas, or write `none`.\n");
        found.exclude = ask_items("Leave out", &found.exclude)?;
        warn("\nA database is `mysql:name`, `postgres:name` or the path of an SQLite file.");
        let known: Vec<_> = found.databases.values().map(|login| spec(&login.database)).collect();
        databases = ask_items("Databases", &known)?;
        at = items(&prompt::ask("When, every day", times)?)
            .map(|time| Clock::try_from(time).map_err(anyhow::Error::msg))
            .collect::<Result<_>>()?;
    }
    if asking || !databases.is_empty() {
        // Those that are known keep their names, because their passwords are in files with these names.
        let (mut known, mut new) = (mem::take(&mut found.databases), vec![]);
        for text in databases.iter().filter(|text| *text != "none") {
            let part = known.iter().find(|(_, login)| spec(&login.database) == *text).map(|(part, _)| part.clone());
            match part.and_then(|part| known.remove_entry(&part)) {
                Some((part, login)) => _ = found.databases.insert(part, login),
                None => new.push(text),
            }
        }
        for text in new {
            let (part, login) = new_database(text, asking)?;
            insert(&mut found.databases, part, login);
        }
    }
    Ok(at)
}

fn items(text: &str) -> impl Iterator<Item = String> {
    text.split(',').map(str::trim).filter(|item| !item.is_empty() && *item != "none").map(String::from)
}

/// Enter alone leaves them as they are, also one with a comma in it.
fn ask_items(question: &str, known: &[String]) -> Result<Vec<String>> {
    let usual = joined(known);
    let answer = prompt::ask(question, &usual)?;
    Ok(if answer == usual { known.to_vec() } else { items(&answer).collect() })
}

fn joined(items: &[String]) -> String {
    if items.is_empty() { "none".into() } else { items.join(", ") }
}

/// How a database is written in an option or an answer.
fn spec(database: &Database) -> String {
    match database {
        Database::Mysql { database, .. } => format!("mysql:{database}"),
        Database::Postgres { database, .. } => format!("postgres:{database}"),
        Database::Sqlite { path } => path.display().to_string(),
    }
}

fn new_database(text: &str, asking: bool) -> Result<(String, Login)> {
    let login = match text.split_once(':') {
        Some((kind @ ("mysql" | "postgres"), name)) => {
            let mut server = Server::default();
            if asking {
                let usual = if kind == "mysql" { "~/.my.cnf" } else { "~/.pgpass" };
                let user = prompt::ask(&format!("User of {name}. Enter alone uses {usual}"), "")?;
                if !user.is_empty() {
                    server.user = Some(user);
                    server.password = Some(prompt::secret("Password")?);
                    server.host = Some(prompt::ask("Server", "localhost")?);
                }
            }
            let has_login = server.user.is_some();
            let mut login = server.login(kind, name.into()).context("not a database")?;
            login.secret = login.secret.filter(|_| has_login);
            login
        }
        _ => {
            let path = config::full_path(Path::new(text)).with_context(|| format!("the database {text}"))?;
            Login { database: Database::Sqlite { path }, secret: None }
        }
    };
    Ok((part_name(&login.database), login))
}

/// Returns the files that it wrote.
fn save(config: &Path, name: &str, found: Found, at: Vec<Clock>) -> Result<Vec<PathBuf>> {
    let is_empty = found.paths.is_empty() && found.databases.is_empty();
    ensure!(!is_empty, "without a path and a database there is nothing to back up. To stop: respaldo remove {name}");
    let (mut databases, mut files) = (BTreeMap::new(), vec![]);
    for (part, Login { mut database, secret }) in found.databases {
        if let (Some(text), Some(place)) = (secret, database.secret_mut()) {
            // With a dot, which no name has, so that no two are the same.
            let file = PathBuf::from(format!("databases/{name}.{part}"));
            files.push(config.with_file_name(&file));
            write_private(&config.with_file_name(&file), &text)?;
            *place = Some(file);
        }
        databases.insert(part, database);
    }
    let app = App { paths: found.paths, exclude: found.exclude, at, databases, ..App::default() };
    files.push(app_path(config, name));
    write_private(&app_path(config, name), &toml::to_string(&app)?)?;
    Ok(files)
}

/// Tries everything, and offers what is still missing.
async fn finish(
    config: &Config,
    name: &str,
    what: &str,
    options: &Options,
    asking: bool,
    json: bool,
) -> Result<Output> {
    let app = config.known(name)?;
    let databases: Vec<_> = app.databases.values().map(spec).collect();
    warn(format!(
        "\n{name} is {what}, in {}. Its databases: {}. Checking it...",
        app_path(&config.path, name).display(),
        joined(&databases)
    ));
    let mut result = doctor::run(config, Some(name), json).await?;
    let mut cron = "works";
    if schedule::check_cron(config).is_err() {
        // In a script a time is a clear wish.
        let wanted = !options.no_cron && (asking || !options.at.is_empty());
        let agreed = wanted
            && (!asking
                || prompt::yes("Start the backups by themselves, with cron or the timer of this system?", "yes")?);
        let installed = if agreed { cron::install(&config.path, &config.state) } else { Err(anyhow!("not asked for")) };
        cron = if installed.is_ok() { "installed" } else { "missing" };
        if let Err(e) = installed {
            let line = cron::line(&config.path, &config.state);
            warn(format!(
                "Nothing starts the backups by themselves yet ({e:#}). The line for `crontab -e` is:\n{line}"
            ));
        }
    }
    if result.code == 0 && asking && prompt::yes("Make a backup now?", "yes")? {
        let made = backup::now(config, name, None).await?;
        (result.code, result.text) = (made.code, made.text);
    } else {
        result.text = match result.code {
            0 => format!("{name} is ready. Run: respaldo now {name}"),
            _ => format!("Repair what does not work, and then run: respaldo doctor {name}"),
        };
    }
    result.json = json!({
        "app": name,
        "paths": app.paths,
        "exclude": app.exclude,
        "databases": databases,
        "cron": cron,
        "checks": result.json,
    });
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `mysql:shop` from one site and from another one, each with its own password.
    fn two_shops() -> Found {
        let login = |secret: &str| {
            let mut server = Server::default();
            (server.user, server.password) = (Some("me".into()), Some(secret.into()));
            server.login("mysql", "shop".into()).unwrap()
        };
        let databases = BTreeMap::from([("shop".into(), login("one")), ("shop-2".into(), login("two"))]);
        Found { databases, ..Found::default() }
    }

    fn settled(databases: &[&str]) -> Vec<(String, String, bool)> {
        let mut found = two_shops();
        let before = found.databases.clone();
        let database = databases.iter().map(|text| text.to_string()).collect();
        let options = Options { path: vec![], exclude: vec![], database, at: vec![], no_cron: true };
        settle(&mut found, &options, false, "").unwrap();
        let is_same = |part: &String, login| before.get(part) == Some(login);
        found
            .databases
            .iter()
            .map(|(part, login)| (part.clone(), spec(&login.database), is_same(part, login)))
            .collect()
    }

    #[test]
    fn databases_with_the_same_name_stay_apart() {
        let (one, two) = (("shop".into(), "mysql:shop".into(), true), ("shop-2".into(), "mysql:shop".into(), true));
        assert_eq!(settled(&["mysql:shop", "mysql:shop"]), [one, two]);
    }

    #[test]
    fn a_new_database_does_not_take_the_name_of_another() {
        let (one, new) = (("shop".into(), "mysql:shop".into(), true), ("shop-2".into(), "postgres:shop".into(), false));
        assert_eq!(settled(&["postgres:shop", "mysql:shop"]), [one, new]);
        assert_eq!(settled(&["none"]), []);
    }
}
