//! A second copy of everything, somewhere else: on S3, B2, an SFTP server or another disk. It is one restic
//! repository that holds the repositories of the apps, their books, the settings of the vault and the data of the
//! panel. With it and the recovery password a new server can go on where the old one stopped. What is deleted here
//! stays there for 30 more days.

use crate::{
    Fail, Res, Vault, check, maintenance,
    registry::{self, Book},
    runs::AFTER_START,
    settings::{App, Config, random},
    store,
};
use anyhow::{Context, anyhow, bail, ensure};
use axum::http::StatusCode;
use respaldo_protocol::{exactly, now_ms, sha256_hex, warn};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    io::ErrorKind,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{process::Command, sync::Notify};

const DAY_MS: u64 = 24 * 60 * 60 * 1000;
/// A first copy can take days, and nothing of the app is deleted meanwhile. So it stops now and then. What has
/// arrived is not sent again.
const LONGEST: Duration = Duration::from_secs(12 * 60 * 60);
/// Only this vault uses the copy, so nothing is worth waiting for but a check that the owner makes by hand.
const RETRY: &str = "--retry-lock=1m";
/// The panel waits for this, and restic tries again for much longer.
const PATIENCE: Duration = Duration::from_secs(20);
/// Beside the settings.
const FILE: &str = "offsite.json";
const KEY: &str = "offsite.key";
/// The names of the snapshots that are no apps. An app always has a dot in its name.
const SERVER: &str = "server";
const PANEL: &str = "panel";
/// A file in the data folder that is there while a server is being recovered.
pub const UNFINISHED: &str = "recovering";
const REGION: &str = "AWS_DEFAULT_REGION";
/// What restic may be told about the other place.
const VARIABLES: &[&str] =
    &["AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY", "AWS_SESSION_TOKEN", REGION, "B2_ACCOUNT_ID", "B2_ACCOUNT_KEY"];

/// Where the copy is. A file beside the settings.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Place {
    /// As restic writes it, such as `s3:https://s3.example.com/bucket`. Empty while the owner wants no copy.
    pub repository: String,
    #[serde(default)]
    pub environment: BTreeMap<String, String>,
    /// The recovery password. Made by the vault, and not accepted from outside.
    #[serde(default)]
    password: String,
    /// When everything was copied last.
    #[serde(default)]
    last_ms: Option<u64>,
    /// What the last check of the copy found.
    #[serde(default)]
    damage: Option<String>,
}

#[derive(Default)]
pub struct Offsite {
    /// Held while the copy or its place changes.
    turn: tokio::sync::Mutex<()>,
    place: Mutex<Option<Place>>,
    /// Why the last copy failed.
    problem: Mutex<Option<String>>,
    asked: Notify,
    interrupted: Notify,
}

/// What the panel shows. Without the secrets.
#[derive(Serialize)]
pub struct Status {
    repository: String,
    last_ms: Option<u64>,
    problem: Option<String>,
    running: bool,
}

/// What the owner has to keep somewhere else.
#[derive(Serialize)]
pub struct Kit {
    repository: String,
    password: String,
    /// Some S3 servers do not answer without it.
    region: Option<String>,
}

#[derive(Deserialize)]
struct Snapshot {
    id: String,
    time: String,
    #[serde(default)]
    tags: Vec<String>,
}

/// Restic names what is wrong in its last lines, but it does not know why ssh ended.
fn reason(error: &[u8]) -> String {
    #[derive(Deserialize)]
    struct Line {
        message: String,
    }
    let error = String::from_utf8_lossy(error);
    let plain = |line: &str| serde_json::from_str(line).map_or_else(|_| line.trim().into(), |line: Line| line.message);
    let mut lines: Vec<String> = error.lines().map(plain).filter(|line| !line.is_empty()).collect();
    let from_ssh = |line: &String| Some(line.strip_prefix("subprocess ssh: ")?.to_string());
    let ssh = lines.iter().filter_map(from_ssh).rfind(|line| !line.starts_with("Warning:"));
    let fatal = lines.iter().rfind(|line| line.starts_with("Fatal: ")).cloned();
    ssh.or(fatal).or(lines.pop()).unwrap_or("restic failed".into())
}

impl Offsite {
    pub fn load(config: &Path) -> anyhow::Result<Self> {
        let path = &config.with_file_name(FILE);
        let place = match fs::read(path) {
            Ok(text) => {
                Some(serde_json::from_slice(&text).with_context(|| format!("cannot parse {}", path.display()))?)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
        };
        Ok(Self { place: Mutex::new(place), ..Self::default() })
    }

    fn now(&self) -> Option<Place> {
        self.place.lock().expect("place").clone().filter(|place| !place.repository.is_empty())
    }

    pub fn status(&self) -> Option<Status> {
        let Place { repository, last_ms, damage, .. } = self.now()?;
        let damage =
            damage.map(|text| format!("the copy is damaged, and is sent again where that is possible: {text}"));
        let problem = damage.or_else(|| self.problem.lock().expect("problem").clone());
        Some(Status { repository, last_ms, problem, running: self.turn.try_lock().is_err() })
    }

    pub fn kit(&self) -> Res<Kit> {
        let Place { repository, password, mut environment, .. } = self.now().ok_or(NOWHERE)?;
        Ok(Kit { repository, password, region: environment.remove(REGION) })
    }

    /// There is something new to copy.
    pub fn ask(&self) {
        self.asked.notify_one();
    }
}

/// What is needed to start restic, also before there is a vault.
struct Tools {
    restic: PathBuf,
    /// The folder of the settings.
    settings: PathBuf,
}

const NOWHERE: Fail = (StatusCode::NOT_FOUND, "there is no off-site copy yet");

impl Place {
    fn check(&self, vault: &Vault) -> anyhow::Result<()> {
        let elsewhere = match self.repository.split_once(':') {
            // Ssh would take a name that begins with a dash for an option.
            Some(("sftp", rest)) => {
                let rest = rest.trim_start_matches('/');
                !rest.is_empty() && !rest.split('@').any(|name| name.starts_with('-'))
            }
            Some(("s3" | "b2", bucket)) => !bucket.is_empty(),
            _ => {
                let folder = Path::new(&self.repository);
                let own = [&vault.data, &vault.settings.path("".as_ref())].map(std::path::absolute);
                let own = own.into_iter().collect::<Result<Vec<_>, _>>()?;
                folder.is_absolute()
                    && !folder.components().any(|part| part == Component::ParentDir)
                    && !own.iter().any(|own| folder.starts_with(own) || own.starts_with(folder))
            }
        };
        ensure!(
            elsewhere && !self.repository.contains(char::is_control),
            "use s3:, b2:, sftp: or a folder on another disk"
        );
        let known = self.environment.keys().all(|name| VARIABLES.contains(&name.as_str()));
        ensure!(known, "only the variables of S3 and B2 can be set");
        Ok(())
    }

    /// Restic for the copy. It ends with the vault, because a new one can start while this one still sends.
    fn restic(&self, tools: &Tools) -> Command {
        let mut command = Command::new(&tools.restic);
        command.env_clear().envs(&self.environment).env("PATH", "/usr/local/bin:/usr/bin:/bin");
        command.env("RESTIC_REPOSITORY", &self.repository).env("RESTIC_PASSWORD", &self.password);
        let (key, hosts) = (tools.settings.join(KEY), tools.settings.join("offsite.hosts"));
        let mut ssh =
            format!("-o BatchMode=yes -o StrictHostKeyChecking=accept-new -o UserKnownHostsFile={}", hosts.display());
        if key.exists() {
            ssh += &format!(" -i {}", key.display());
        }
        command.args(["--no-cache", RETRY, "-o"]).arg(format!("sftp.args={ssh}"));
        command.kill_on_drop(true).stdin(std::process::Stdio::null());
        // SAFETY: `prctl` only reads its numbers, and may be called between fork and exec.
        unsafe {
            command.pre_exec(|| match libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) {
                0 => Ok(()),
                _ => Err(std::io::Error::last_os_error()),
            });
        }
        command
    }
}

fn tools(vault: &Vault) -> Tools {
    Tools { restic: vault.restic.clone(), settings: vault.settings.path("".as_ref()) }
}

async fn run(command: &mut Command) -> anyhow::Result<Vec<u8>> {
    let program = command.as_std().get_program().to_owned();
    let output = command.output().await.with_context(|| format!("cannot run {}", program.display()))?;
    if !output.status.success() {
        bail!(reason(&output.stderr));
    }
    Ok(output.stdout)
}

/// Uses another place from now on, or the same one with other keys. It has to work now.
pub async fn choose(vault: &Vault, mut place: Place) -> anyhow::Result<()> {
    place.check(vault)?;
    let _turn = interrupt(vault).await;
    let known = vault.offsite.place.lock().expect("place").clone();
    let last = known.unwrap_or_else(|| Place { password: random(), ..Place::default() });
    // The password first, because a copy can be made although the answer gets lost.
    save(vault, last.clone()).await?;
    place.password = last.password;
    // Of a new place nothing is known, whatever the request says.
    let is_same = last.repository == place.repository;
    (place.last_ms, place.damage) = if is_same { (last.last_ms, last.damage) } else { (None, None) };
    let look = async {
        let look = place
            .restic(&tools(vault))
            .args(["cat", "config", "--no-lock"])
            .output()
            .await
            .context("cannot run restic")?;
        match look.status.code() {
            Some(0) => run(place.restic(&tools(vault)).arg("unlock")).await.map(drop),
            Some(12) => bail!("there is already a copy with another password, perhaps from another server"),
            _ => run(place.restic(&tools(vault)).arg("init")).await.map(drop),
        }
    };
    tokio::time::timeout(PATIENCE, look).await.context("the other place does not answer")??;
    save(vault, place).await?;
    vault.offsite.ask();
    Ok(())
}

/// Stops copying. What is already there stays, and so does the recovery password.
pub async fn stop(vault: &Vault) -> anyhow::Result<()> {
    let _turn = interrupt(vault).await;
    let Some(Place { password, .. }) = vault.offsite.now() else { return Ok(()) };
    save(vault, Place { password, ..Place::default() }).await
}

async fn save(vault: &Vault, place: Place) -> anyhow::Result<()> {
    store::replace(&vault.settings.path(FILE.as_ref()), &serde_json::to_vec_pretty(&place)?).await?;
    *vault.offsite.place.lock().expect("place") = Some(place);
    *vault.offsite.problem.lock().expect("problem") = None;
    Ok(())
}

/// Ends the copy that is going on, which could take hours.
async fn interrupt(vault: &Vault) -> tokio::sync::MutexGuard<'_, ()> {
    loop {
        vault.offsite.interrupted.notify_waiters();
        if let Ok(turn) = tokio::time::timeout(Duration::from_secs(1), vault.offsite.turn.lock()).await {
            return turn;
        }
    }
}

/// The key that the owner allows on the SFTP server.
pub async fn public_key(vault: &Vault) -> anyhow::Result<String> {
    let key = vault.settings.path(KEY.as_ref());
    if !key.exists() {
        let mut command = Command::new("ssh-keygen");
        run(command.args(["-q", "-t", "ed25519", "-N", "", "-C", "respaldo", "-f"]).arg(&key)).await?;
    }
    // Not from the file beside it: on a new server the owner brings only the private half.
    Ok(String::from_utf8(run(Command::new("ssh-keygen").args(["-y", "-P", "", "-f"]).arg(&key)).await?)?)
}

/// Copies after every backup, and everything once a day.
pub async fn work(vault: Arc<Vault>) {
    // What of each app, and of the settings, was copied since the start.
    let mut copied = HashMap::new();
    loop {
        let _ = tokio::time::timeout(maintenance::HOUR, vault.offsite.asked.notified()).await;
        let _turn = vault.offsite.turn.lock().await;
        let Some(place) = vault.offsite.now() else { continue };
        let result = tokio::select! {
            result = round(&vault, place, &mut copied) => result,
            () = tokio::time::sleep(LONGEST) => Err(anyhow!("it takes longer than 12 hours")),
            () = vault.offsite.interrupted.notified() => continue,
        };
        let problem = result.err().map(|e| format!("{e:#}"));
        if let Some(problem) = &problem {
            warn(format!("the off-site copy failed, trying again in an hour: {problem}"));
        }
        *vault.offsite.problem.lock().expect("problem") = problem;
    }
}

async fn round(vault: &Arc<Vault>, mut place: Place, copied: &mut HashMap<String, String>) -> anyhow::Result<()> {
    // Not too often, and also when the clock was wrong for a while.
    let daily = place.last_ms.is_none_or(|last| last.abs_diff(now_ms()) >= DAY_MS);
    let config = vault.settings.now();
    let settings_now = sha256_hex(&serde_json::to_vec(&*config)?);
    let mut changed = vec![];
    for (app, App { password_file }) in &config.apps {
        ensure!(
            password_file.is_relative(),
            "the password of {app} is not in the folder of the settings. Move it there"
        );
        let newest = vault.registry.read(app, |book| book.backups.last().map_or(0, |backup| backup.number)).await;
        let newest = newest.map_err(|(_, why)| anyhow!(why))?.to_string();
        if daily || copied.get(app) != Some(&newest) {
            changed.push((app.clone(), newest));
        }
    }
    if changed.is_empty() && !daily && copied.get(SERVER) == Some(&settings_now) {
        return Ok(());
    }
    // A restic that was stopped leaves its lock behind. This removes it once half an hour has passed, or at once if
    // it was on this computer.
    run(place.restic(&tools(vault)).arg("unlock")).await?;
    // The settings first, so that they know every app that follows. Without what belongs to the copy itself, because a
    // new server gets that before it reads the copy. An old public half would even keep ssh from using the new key.
    let without = ["catalogue", FILE, KEY, "offsite.key.pub", "offsite.hosts"];
    let settings = vault.settings.path("".as_ref());
    // One that cannot be read must not stop the others.
    let mut problem = copy(vault, &place, SERVER, &settings, &["."], &without).await;
    if problem.is_ok() {
        copied.insert(SERVER.into(), settings_now);
    }
    // Restic makes no copy of an empty folder. The panel fills it when it runs for the first time.
    let filled = |folder: &&PathBuf| fs::read_dir(folder).map_or(true, |mut files| files.next().is_some());
    if let Some(folder) = vault.panel_data.as_ref().filter(filled) {
        problem = problem.and(copy(vault, &place, PANEL, folder, &["."], &[]).await.context("the data of the panel"));
    }
    for (app, newest) in changed {
        match copy_app(vault, &place, &app).await.context(app.clone()) {
            Ok(()) => drop(copied.insert(app, newest)),
            Err(e) => problem = Err(e),
        }
    }
    // A copy that is damaged can also be why this one failed.
    let is_check_due = problem.is_err() || place.damage.is_some() || (now_ms() / DAY_MS).is_multiple_of(7);
    if daily && is_check_due {
        place.damage = repair(vault, &place, problem.is_ok()).await?;
        save(vault, place.clone()).await?;
    }
    problem?;
    if daily {
        thin_out(vault, &place).await?;
        place.last_ms = Some(now_ms());
        save(vault, place).await?;
    }
    Ok(())
}

/// Copies one app. Its book is read first and nothing is deleted meanwhile, so all the backups in the book are
/// complete in the copy. A backup that arrives now can be there in part, and [`tidy_after_restore`] removes it.
async fn copy_app(vault: &Arc<Vault>, place: &Place, app: &str) -> anyhow::Result<()> {
    let reading = vault.read_soon(app, maintenance::HOUR).await.map_err(|(_, why)| anyhow!(why))?;
    let book = vault.registry.read(app, serde_json::to_vec).await.map_err(|(_, why)| anyhow!(why))??;
    let copy_of_book = registry::copy_of_book(&vault.data, app);
    tokio::fs::create_dir_all(copy_of_book.parent().context("no folder")?).await?;
    store::replace(&copy_of_book, &book).await?;
    let real = |folder: &Path| !folder.is_symlink();
    ensure!(
        real(&vault.repo(app)) && real(&vault.data.join("apps")),
        "its folder is a link, and only the link would be copied. Mount the other disk there"
    );
    let empty = vault.registry.read(app, |book| book.used().is_empty()).await.map_err(|(_, why)| anyhow!(why))?;
    if vault.repo(app).exists() || !empty {
        let (repo, book) = (format!("apps/{app}"), format!("offsite/{app}.json"));
        copy(vault, place, app, &vault.data, &[&repo, &book], &[&format!("{repo}/locks")]).await?;
    }
    drop(reading);
    Ok(())
}

async fn copy(
    vault: &Vault,
    place: &Place,
    name: &str,
    folder: &Path,
    paths: &[&str],
    without: &[&str],
) -> anyhow::Result<()> {
    let mut command = place.restic(&tools(vault));
    command.current_dir(folder).args(["backup", "--quiet", "--json", "--no-scan", "--host=respaldo", "--tag", name]);
    // Only these, and not a password whose app is called `offsite.json`.
    let folder = folder.canonicalize()?;
    command.args(without.iter().map(|path| format!("--exclude={}", exactly(&folder.join(path))))).args(paths);
    if place.damage.is_some() {
        // Otherwise restic compares with the copy before, which cannot be read.
        command.arg("--force");
    }
    #[derive(Deserialize)]
    struct Summary {
        snapshot_id: String,
    }
    let output = command.output().await.context("cannot run restic")?;
    if output.status.success() {
        return Ok(());
    }
    // Restic also keeps a copy in which files are missing.
    let mut lines = output.stdout.split(|byte| *byte == b'\n');
    if let Some(Summary { snapshot_id }) = lines.find_map(|line| serde_json::from_slice(line).ok()) {
        run(place.restic(&tools(vault)).args(["forget", &snapshot_id])).await?;
    }
    ensure!(output.status.code() == Some(3), reason(&output.stderr));
    bail!("some files cannot be read, here or in the copy")
}

/// Newest first.
async fn snapshots(tools: &Tools, place: &Place) -> anyhow::Result<Vec<Snapshot>> {
    let output = run(place.restic(tools).args(["snapshots", "--json", "--no-lock"])).await?;
    let mut snapshots: Vec<Snapshot> = serde_json::from_slice(&output)?;
    snapshots.reverse(); // restic sorts them by time
    Ok(snapshots)
}

/// Once a day. Of each app the copies of the last 30 days stay, and always the newest.
async fn thin_out(vault: &Vault, place: &Place) -> anyhow::Result<()> {
    let config = vault.settings.now();
    for app in config.apps.keys() {
        if vault.registry.read(app, Book::frozen).await == Ok(true) {
            return Ok(()); // an old copy may have what is damaged here
        }
    }
    let forget = || {
        let mut command = place.restic(&tools(vault));
        command.args(["forget", "--quiet", "--keep-within=30d"]);
        command
    };
    // An app that is gone has no new copies, so here the 30 days begin with the newest copy of all.
    let live = config.apps.keys().map(String::as_str).chain([SERVER, PANEL]).map(|name| format!("--keep-tag={name}"));
    run(forget().arg("--group-by=").args(live)).await?;
    // Restic does not delete data while a copy is there that has lost some.
    let prune: &[&str] = if place.damage.is_none() { &["--prune", "--max-unused=20%"] } else { &[] };
    run(forget().arg("--group-by=tags").args(prune)).await.map(drop)
}

/// Checks the structure of the copy, and takes out what is damaged, so that the next copy sends it again. Returns what
/// was wrong. `is_new_copy_there` when everything was just copied.
async fn repair(vault: &Vault, place: &Place, is_new_copy_there: bool) -> anyhow::Result<Option<String>> {
    let errors = check::errors_of(place.restic(&tools(vault)).args(["check", "--json"])).await?;
    match &errors[..] {
        [] => return Ok(None),
        [only] => bail!(only.clone()), // the check did not even begin
        [..] => {}
    }
    let damaged: BTreeSet<String> = errors.iter().flat_map(|error| check::packs_in(error)).collect();
    if damaged.is_empty() && place.damage.is_some() && is_new_copy_there {
        // All that is still on this server was sent again. The older copies stay without the rest.
        run(place.restic(&tools(vault)).args(["repair", "snapshots", "--forget", "--quiet"])).await?;
        return Ok(None);
    }
    // Restic repairs nothing if one of them is not there at all.
    let there = String::from_utf8(run(place.restic(&tools(vault)).args(["list", "packs"])).await?)?;
    let there: Vec<&str> = there.lines().filter(|pack| damaged.contains(*pack)).collect();
    if !there.is_empty() {
        // Restic leaves the damaged files in this folder.
        let folder = vault.data.join("damaged");
        tokio::fs::create_dir_all(&folder).await?;
        let mut command = place.restic(&tools(vault));
        run(command.args(["repair", "packs"]).args(there).current_dir(folder)).await?;
    }
    run(place.restic(&tools(vault)).args(["repair", "index", "--quiet"])).await?;
    Ok(check::clearest(&errors))
}

/// Gets files of a repository back, where the copy has them. An error means that the other place did not answer, and
/// may do so later.
pub async fn fetch(vault: &Vault, app: &str, files: &BTreeSet<String>) -> anyhow::Result<()> {
    /// If the first copies of a file are wrong, they all are.
    const TRIES: usize = 3;
    let Some(place) = vault.offsite.now() else { return Ok(()) };
    let ask = async |args: &[&str]| {
        let mut command = place.restic(&tools(vault));
        let answer = tokio::time::timeout(maintenance::HOUR, run(command.arg("--no-lock").args(args))).await;
        answer.context("the other place does not answer")?
    };
    ask(&["cat", "config"]).await?;
    let paths: Vec<String> = files.iter().map(|file| format!("/apps/{app}/{file}")).collect();
    // The oldest first, because every copy after the damage can have it too.
    let find = ["find", "--reverse", "--json", "--tag", app].into_iter().chain(paths.iter().map(String::as_str));
    let found = String::from_utf8(ask(&find.collect::<Vec<_>>()).await?)?;
    // The config comes last, because only the key can tell if it is right.
    for (path, mut snapshots) in copies_of(&found)?.into_iter().rev() {
        let here = vault.data.join(path.trim_start_matches('/'));
        let is_config = here.ends_with("config");
        if is_config {
            // The oldest ones can be from an earlier app with the same name.
            snapshots.reverse();
        } else {
            snapshots.truncate(TRIES);
        }
        for snapshot in snapshots {
            let dump = ["dump", &snapshot, &path];
            let content = match ask(&dump).await {
                Ok(content) => content,
                Err(_) => {
                    ask(&["cat", "config"]).await?;
                    // The other place answers. While old copies were deleted there, the file can have moved.
                    let Ok(content) = ask(&dump).await else { continue };
                    content
                }
            };
            let is_right = if is_config {
                is_config_right(vault, app, &here, &content).await?
            } else {
                here.file_name().is_some_and(|name| *name == *sha256_hex(&content))
            };
            if is_right {
                fs::create_dir_all(here.parent().context("no folder")?)?;
                store::replace(&here, &content).await?;
                warn(format!("{path} was damaged, and is back from the off-site copy"));
                break;
            }
        }
    }
    Ok(())
}

/// The snapshots that have each file, in their order. Reads what `restic find --json` prints.
fn copies_of(found: &str) -> anyhow::Result<BTreeMap<String, Vec<String>>> {
    #[derive(Deserialize)]
    struct Found {
        snapshot: String,
        matches: Vec<Match>,
    }
    #[derive(Deserialize)]
    struct Match {
        path: String,
    }
    // In the middle of the JSON restic says which folders it cannot read.
    let lines = found.lines().filter(|line| !line.starts_with(" ... "));
    let json: String = lines.filter_map(|line| line.split("Unable to load tree").next()).collect();
    let mut copies = BTreeMap::<String, Vec<String>>::new();
    for Found { snapshot, matches } in serde_json::from_str::<Vec<Found>>(&json)? {
        for Match { path } in matches {
            copies.entry(path).or_default().push(snapshot.clone());
        }
    }
    Ok(copies)
}

/// Its name says nothing about its content, so this tries it.
async fn is_config_right(vault: &Vault, app: &str, here: &Path, content: &[u8]) -> anyhow::Result<bool> {
    let now = fs::read(here).ok();
    store::replace(here, content).await?;
    let is_right = check::opens(vault, app).await?;
    if !is_right {
        match now {
            Some(now) => store::replace(here, &now).await?,
            None => store::remove(here).await?,
        }
    }
    Ok(is_right)
}

fn is_future(time: &str) -> bool {
    let ask = |db: rusqlite::Connection| db.query_row("SELECT unixepoch(?)", [time], |row| row.get::<_, u64>(0));
    rusqlite::Connection::open_in_memory().and_then(ask).is_ok_and(|time| time * 1000 > now_ms() + DAY_MS)
}

impl Snapshot {
    fn is(&self, name: &str) -> bool {
        self.tags.iter().any(|tag| tag == name)
    }
}

/// Puts everything back on a new server, from the newest copies. For SFTP, a key that the other place knows has to
/// be beside the settings as `offsite.key`. The vault starts afterwards.
///
/// Returns if the newest copy of everything was there. What an app has lost is in the repository, and
/// [`tidy_after_restore`] finds it.
pub async fn restore(
    repository: String,
    restic: PathBuf,
    data: &Path,
    config: &Path,
    panel: Option<&Path>,
) -> anyhow::Result<bool> {
    let empty = |folder: &Path| fs::read_dir(folder).map_or(true, |mut entries| entries.next().is_none());
    let unfinished = data.join(UNFINISHED);
    ensure!(
        unfinished.exists() || empty(&data.join("apps")) && !config.exists(),
        "there is already a server here. Choose empty folders"
    );
    let password = std::env::var("RESPALDO_RECOVERY_PASSWORD").context("set RESPALDO_RECOVERY_PASSWORD")?;
    let given = |name: &&str| Some((name.to_string(), std::env::var(name).ok()?));
    let environment = VARIABLES.iter().filter_map(given).collect();
    let place = Place { repository, environment, password, ..Place::default() };
    let settings = std::path::absolute(config)?.parent().context("the settings need a folder")?.to_path_buf();
    let tools = Tools { restic, settings: settings.clone() };
    let mut copies = snapshots(&tools, &place).await?;
    // Those from a time when the clock was wrong come last.
    copies.sort_by_cached_key(|copy| is_future(&copy.time));
    fs::write(unfinished, "")?;
    // `needed` is what makes a copy useful although it has lost something. Without it the copy before is next. Gives if
    // it is the newest one.
    let get = async |name: &str, target: &Path, needed: Option<&Path>| {
        fs::create_dir_all(target)?;
        for (older, copy) in copies.iter().filter(|copy| copy.is(name)).enumerate() {
            let lost = bring(&tools, &place, &copy.id, target).await?;
            if lost == 0 || needed.is_some_and(Path::exists) {
                return Ok(Some(older == 0));
            }
            warn(format!("{name}: the copy of {} has lost {lost} files, trying the one before", copy.time));
        }
        anyhow::Ok(None)
    };
    let mut is_newest = get(SERVER, &settings, None).await?.context("there is no server in this copy")?;
    if let Some(panel) = panel.filter(|_| copies.iter().any(|copy| copy.is(PANEL))) {
        is_newest &= get(PANEL, panel, None).await?.unwrap_or(false);
    }
    let mut found: Config = serde_json::from_slice(
        &fs::read(config).context("the settings in the copy have another name. Use the same --config as before")?,
    )?;
    for app in found.apps.keys().cloned().collect::<Vec<_>>() {
        if let Some(newest) = get(&app, data, Some(&registry::copy_of_book(data, &app))).await? {
            is_newest &= newest;
            registry::take_over(data, &app).with_context(|| format!("the copy of {app} is damaged"))?;
            warn(format!("{app}: is back"));
        } else {
            warn(format!("{app}: has no copy yet, so it is not here any more"));
            found.forget(&app);
            is_newest = false;
        }
    }
    store::replace(config, &serde_json::to_vec_pretty(&found)?).await?;
    store::replace(&settings.join(FILE), &serde_json::to_vec_pretty(&place)?).await?;
    Ok(is_newest)
}

/// Returns how many files the copy has lost. Restic makes them with holes, so they are deleted.
async fn bring(tools: &Tools, place: &Place, copy: &str, target: &Path) -> anyhow::Result<usize> {
    #[derive(Deserialize)]
    struct Failure {
        item: String,
    }
    let get = async || {
        let mut command = place.restic(tools);
        command.args(["restore", "--json", "--no-lock", copy, "--target"]).arg(target);
        let output = command.output().await.context("cannot run restic")?;
        let lines = output.stderr.split(|byte| *byte == b'\n');
        let lost: BTreeSet<String> =
            lines.filter_map(|line| Some(serde_json::from_slice::<Failure>(line).ok()?.item)).collect();
        ensure!(output.status.success() || !lost.is_empty(), reason(&output.stderr));
        Ok(lost)
    };
    if get().await?.is_empty() {
        return Ok(0);
    }
    // The connection can be the reason too. Now restic only gets what is not right yet.
    let lost = get().await?;
    run(place.restic(tools).args(["cat", "config", "--no-lock"])).await?;
    for item in &lost {
        match fs::remove_file(target.join(item.trim_start_matches('/'))) {
            // Nothing was made of it, or it is a folder of which the content is not known.
            Err(e) if !matches!(e.kind(), ErrorKind::NotFound | ErrorKind::IsADirectory) => return Err(e.into()),
            _ => {}
        }
    }
    Ok(lost.len())
}

/// A copy can have the first half of a backup that came while it was made. It can also be without a file that the disk
/// of the old server had lost, and then an older copy has it.
///
/// Returns if everything is back.
pub async fn tidy_after_restore(vault: &Arc<Vault>) -> bool {
    let mut is_whole = true;
    tokio::time::sleep(AFTER_START).await; // before that nothing can be taken out
    for app in vault.settings.now().apps.keys().filter(|app| vault.repo(app).exists()) {
        let tidied = async {
            maintenance::remove_unconfirmed(vault, app).await?;
            check::mend(vault, app, None).await
        };
        if let Err(e) = tidied.await {
            warn(format!("{app}: is not whole, and the server tries again when it runs: {e:#}"));
            is_whole = false;
        }
        for notice in vault.registry.read(app, Book::notices).await.unwrap_or_default() {
            warn(format!("{app}: {}", notice.text));
        }
        is_whole &= vault.registry.read(app, |book| book.damage.is_none()).await == Ok(true);
    }
    is_whole
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_that_cannot_be_read_does_not_hide_the_other_copies() {
        // As restic 0.19.1 prints it, without the details of the files.
        let found = "[{\"matches\":[{\"path\":\"/a\"},{\"path\":\"/b\"}Unable to load tree e57c\n ... which belongs to \
                     snapshot 03c5\n],\"hits\":2,\"snapshot\":\"old\"},{\"matches\":[{\"path\":\"/a\"}],\"hits\":1,\
                     \"snapshot\":\"new\"}]\n";
        let copies = copies_of(found).unwrap();
        assert_eq!(
            copies,
            [("/a", vec!["old", "new"]), ("/b", vec!["old"])]
                .map(|(path, ids)| (path.into(), ids.into_iter().map(String::from).collect()))
                .into()
        );
        assert_eq!(copies_of("").map_err(|_| ()), Err(()));
    }

    #[test]
    fn a_failure_is_told_in_the_words_of_the_program_that_knows_it() {
        let ssh =
            "subprocess ssh: Warning: Permanently added 'x'\nsubprocess ssh: a@x: Permission denied (publickey).\n";
        let restic = "Fatal: unable to start the sftp session\n\n";
        assert_eq!(reason(format!("{ssh}{restic}").as_bytes()), "a@x: Permission denied (publickey).");
        assert_eq!(reason(format!("something else\n{restic}").as_bytes()), "Fatal: unable to start the sftp session");
        let advice = "Is there a repository at the following location?\n/off\n";
        assert_eq!(reason(format!("{restic}{advice}").as_bytes()), "Fatal: unable to start the sftp session");
        let json = br#"{"message_type":"exit_error","code":1,"message":"Fatal: no space left"}"#;
        assert_eq!(reason(json), "Fatal: no space left");
        assert_eq!(reason(b"no space left\n"), "no space left");
        assert_eq!(reason(b""), "restic failed");
    }
}
