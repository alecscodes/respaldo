//! Files that somebody uploads in the browser, such as a game of 100 GB. They arrive in pieces, so that an upload
//! goes on after a restart or with a browser that was closed. Every few pieces go into the repository at once, so
//! the disk never needs room for the files a second time. In the end they are a backup like any other.

use crate::{
    Fail, Res, Vault, download::zip_time, io, registry::Book, runs, settings::random, space, store, tickets::Tickets,
};
use anyhow::{Context, anyhow, ensure};
use axum::{
    body::Body,
    http::{HeaderMap, StatusCode},
};
use respaldo_protocol::{
    Backup, Disk, FILES, Finish, H_BODY, Proof, account, now_ms, size, valid_hash, valid_id, valid_label, warn,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File},
    io::Write,
    iter,
    ops::Range,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};
use tokio::sync::Notify;

/// The app of an account that has the uploads.
const APP: &str = "archives";
/// Stands for the owner in front of the browser. No machine can have this name.
pub const UPLOADER: &str = "upload";
const PIECE: u64 = 32 << 20;
/// How many bytes, and how many files, go into the repository at once.
const STEP: u64 = 256 << 20;
const STEP_FILES: usize = 5000;
/// How many steps may wait on the disk.
const AHEAD: usize = 4;
const MOST_FILES: usize = 10_000;
const MOST_UPLOADS: usize = 5;
/// How long after its last use a ticket still works.
const PATIENCE: Duration = Duration::from_secs(60 * 60);
const NO_UPLOAD: Fail = (StatusCode::NOT_FOUND, "this upload does not exist any more");

/// What the browser will send.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Order {
    label: String,
    files: Vec<Entry>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    /// Such as `photos/2024/a.jpg`.
    path: String,
    size: u64,
    time_ms: u64,
}

/// One start of restic.
#[derive(Debug, PartialEq)]
enum Step {
    /// Files that are not large, together.
    Files(Range<usize>),
    /// A part of a large file.
    Part { file: usize, pieces: Range<u64> },
    /// Makes one file of its parts. Restic already has the data, so this only takes time.
    Join { file: usize, steps: Range<usize> },
}

impl Order {
    fn check(&self) -> Res<()> {
        const BAD_NAMES: Fail = (StatusCode::BAD_REQUEST, "two of these files cannot be in the same folder");
        let harmless = |path: &str| {
            let parts = || Path::new(path).components();
            path.len() <= 1000
                && parts().count() <= 100
                && !path.contains(char::is_control)
                && parts().all(|part| matches!(part, Component::Normal(name) if name.len() <= 255))
                && parts().map(|part| part.as_os_str().len() + 1).sum::<usize>() == path.len() + 1
        };
        if !valid_label(&self.label) {
            return Err((StatusCode::BAD_REQUEST, "an upload needs a name of at most 100 letters, without commas"));
        }
        if !(1..=MOST_FILES).contains(&self.files.len()) {
            return Err((StatusCode::BAD_REQUEST, "an upload has 1 to 10000 files. Pack more of them into an archive"));
        }
        // After the year 9999 the time of a file could not be written any more.
        if !self.files.iter().all(|file| harmless(&file.path) && file.time_ms < 253_402_300_800_000) {
            return Err((StatusCode::BAD_REQUEST, "one of these files has a name or a date that is not possible here"));
        }
        let paths: HashSet<&Path> = self.files.iter().map(|file| Path::new(&file.path)).collect();
        let is_folder = |path: &&Path| path.ancestors().skip(1).any(|folder| paths.contains(folder));
        if paths.len() < self.files.len() || paths.iter().any(is_folder) {
            return Err(BAD_NAMES);
        }
        Ok(())
    }

    fn size(&self) -> u64 {
        self.files.iter().fold(0, |sum, file| sum.saturating_add(file.size))
    }

    /// Pieces have one number for the whole upload. These belong to a file.
    fn pieces(&self, file: usize) -> Range<u64> {
        let count = |file: &Entry| file.size.div_ceil(PIECE);
        let first = self.files[..file].iter().map(count).sum();
        first..first + count(&self.files[file])
    }

    /// The file that a piece belongs to, and the first piece of that file.
    fn file_of(&self, piece: u64) -> Option<(&Entry, u64)> {
        let mut next = 0;
        self.files.iter().find_map(|file| {
            let first = next;
            next += file.size.div_ceil(PIECE);
            (first..next).contains(&piece).then_some((file, first))
        })
    }

    /// Always the same for the same files, so only the number of finished steps has to be kept.
    fn steps(&self) -> Vec<Step> {
        let mut steps = vec![];
        let (mut next, mut held, mut first) = (0, 0, 0);
        for (number, file) in self.files.iter().enumerate() {
            let pieces = next..next + file.size.div_ceil(PIECE);
            next = pieces.end;
            let large = file.size > STEP;
            if first < number && (large || held + file.size > STEP || number - first >= STEP_FILES) {
                steps.push(Step::Files(first..number));
                (first, held) = (number, 0);
            }
            held += file.size;
            if large {
                let start = steps.len();
                let parts = pieces.clone().step_by((STEP / PIECE) as usize);
                steps.extend(
                    parts.map(|from| Step::Part { file: number, pieces: from..(from + STEP / PIECE).min(pieces.end) }),
                );
                steps.push(Step::Join { file: number, steps: start..steps.len() });
                (first, held) = (number + 1, 0);
            }
        }
        if first < self.files.len() {
            steps.push(Step::Files(first..self.files.len()));
        }
        steps
    }

    fn pieces_of(&self, step: &Step) -> Range<u64> {
        match step {
            Step::Files(files) => self.pieces(files.start).start..self.pieces(files.end - 1).end,
            Step::Part { pieces, .. } => pieces.clone(),
            Step::Join { file, .. } => self.pieces(*file).end..self.pieces(*file).end,
        }
    }
}

pub struct Uploading {
    /// The app and the upload.
    tickets: Tickets<(String, String)>,
    /// The files of each open upload, so that they are not read again for every piece.
    orders: Mutex<HashMap<String, Arc<Order>>>,
    /// Why an upload does not go on.
    problems: Mutex<HashMap<String, String>>,
    arrived: Notify,
}

impl Default for Uploading {
    fn default() -> Self {
        Self {
            tickets: Tickets::new(PATIENCE),
            orders: Default::default(),
            problems: Default::default(),
            arrived: Default::default(),
        }
    }
}

fn is_archive(app: &str) -> bool {
    valid_id(app) && app.split_once('.').is_some_and(|(_, name)| name == APP)
}

pub fn is_uploader(machine: &str) -> bool {
    machine.split_once('.').is_some_and(|(_, name)| name == UPLOADER)
}

pub fn folder(data: &Path) -> PathBuf {
    data.join("archives")
}

fn require_not_removed(book: &Book) -> Res<()> {
    (!book.removed).then_some(()).ok_or((StatusCode::CONFLICT, "bring the app back first"))
}

async fn read_order(vault: &Vault, upload: &str) -> Res<Arc<Order>> {
    if let Some(order) = vault.uploading.orders.lock().expect("orders").get(upload) {
        return Ok(order.clone());
    }
    let text = tokio::fs::read(folder(&vault.data).join(upload).join("order.json")).await.map_err(io)?;
    let order: Arc<Order> = Arc::new(serde_json::from_slice(&text).map_err(|e| io(e.into()))?);
    vault.uploading.orders.lock().expect("orders").insert(upload.into(), order.clone());
    Ok(order)
}

/// Starts an upload, and the app for it when it is the first one of the account.
pub async fn start(vault: &Vault, app: &str, order: Order) -> Res<String> {
    if !is_archive(app) {
        return Err((StatusCode::BAD_REQUEST, "uploads belong to the app `archives` of an account"));
    }
    order.check()?;
    let disk = Disk::of(&vault.data).map_err(io)?;
    if order.size().saturating_add(space::reserve(vault, &disk)) > disk.free {
        return Err((StatusCode::INSUFFICIENT_STORAGE, "the server does not have enough space for these files"));
    }
    space::require_account(vault, app)?;
    if !vault.settings.now().apps.contains_key(app) {
        crate::add(vault, app, None).await?;
    }
    let upload = random();
    let folder = folder(&vault.data).join(&upload);
    tokio::fs::create_dir_all(&folder).await.map_err(io)?;
    let text = serde_json::to_vec(&order).expect("plain data");
    store::replace(&folder.join("order.json"), &text).await.map_err(io)?;
    let open = |book: &mut Book| {
        require_not_removed(book)?;
        if book.uploads.len() >= MOST_UPLOADS {
            return Err((StatusCode::CONFLICT, "finish or remove one of the 5 open uploads first"));
        }
        book.uploads.insert(upload.clone(), Default::default());
        Ok(())
    };
    vault.registry.change(vault, app, open).await?;
    vault.uploading.arrived.notify_one(); // when all files are empty, no piece will arrive
    Ok(upload)
}

/// The uploads that are not complete yet.
pub async fn list(vault: &Vault, app: &str) -> Res<Vec<Value>> {
    let mut uploads = vec![];
    for (id, upload) in vault.registry.read(app, |book| book.uploads.clone()).await? {
        let order = read_order(vault, &id).await?;
        let (first, here) = arrived(vault, &id, &order, upload.done.len()).await?;
        uploads.push(json!({
            "id": id, "label": order.label, "files": order.files, "size": order.size(),
            "pieces": order.pieces(order.files.len() - 1).end, "arrived": first + here.len() as u64,
            "problem": vault.uploading.problems.lock().expect("problems").get(&id),
        }));
    }
    Ok(uploads)
}

pub async fn remove(vault: &Vault, app: &str, upload: &str) -> Res<()> {
    let drop = |book: &mut Book| book.uploads.remove(upload).map(drop).ok_or(NO_UPLOAD);
    vault.registry.change(vault, app, drop).await?;
    forget(vault, upload).await.map_err(io)
}

/// Lets a browser go on with an upload.
pub async fn ticket(vault: &Vault, app: &str, upload: &str) -> Res<String> {
    let open = |book: &Book| require_not_removed(book).map(|()| book.uploads.contains_key(upload));
    if !vault.registry.read(app, open).await?? {
        return Err(NO_UPLOAD);
    }
    Ok(vault.uploading.tickets.give((app.into(), upload.into())))
}

fn use_ticket(vault: &Vault, ticket: &str) -> Res<(String, String)> {
    let allowed = vault.uploading.tickets.show(ticket);
    allowed.ok_or((StatusCode::FORBIDDEN, "the panel has to allow this upload again"))
}

/// The first piece that is not in the repository yet, and the ones after it that are on the disk.
async fn arrived(vault: &Vault, upload: &str, order: &Order, done: usize) -> Res<(u64, Vec<u64>)> {
    let steps = order.steps();
    let first = steps.get(done).map_or(order.pieces(order.files.len() - 1).end, |step| order.pieces_of(step).start);
    let names = store::names(&folder(&vault.data).join(upload)).await.map_err(io)?;
    let mut here: Vec<u64> = names.iter().filter_map(|name| name.parse().ok()).filter(|n| *n >= first).collect();
    here.sort_unstable();
    Ok((first, here))
}

/// What the browser has to send, and how the upload is.
pub async fn show(vault: &Vault, ticket: &str) -> Res<Value> {
    let (app, upload) = use_ticket(vault, ticket)?;
    let state = |book: &Book| {
        let made = book.backups.iter().find(|backup| backup.proof.nonce == upload).map(|backup| backup.number);
        (book.uploads.get(&upload).map(|upload| upload.done.len()), made)
    };
    match vault.registry.read(&app, state).await? {
        (Some(done), _) => {
            let order = read_order(vault, &upload).await?;
            let (first, here) = arrived(vault, &upload, &order, done).await?;
            let problem = vault.uploading.problems.lock().expect("problems").get(&upload).cloned();
            Ok(json!({ "piece_size": PIECE, "first": first, "here": here, "problem": problem }))
        }
        (None, Some(number)) => Ok(json!({ "backup": number })),
        (None, None) => Err(NO_UPLOAD),
    }
}

/// Takes one piece of an upload.
pub async fn receive(vault: &Vault, ticket: &str, piece: u64, headers: &HeaderMap, body: Body) -> Res<()> {
    let (app, upload) = use_ticket(vault, ticket)?;
    let done = vault.registry.read(&app, |book| book.uploads.get(&upload).map(|upload| upload.done.len())).await?;
    let done = done.ok_or(NO_UPLOAD)?; // after a lost answer the browser asks, and hears that all is complete
    let order = read_order(vault, &upload).await?;
    let steps = order.steps();
    let (from, until) = match &steps[done.min(steps.len())..] {
        [] => return Ok(()),
        [first, rest @ ..] => {
            let last = rest.iter().take(AHEAD - 1).next_back().unwrap_or(first);
            (order.pieces_of(first).start, order.pieces_of(last).end)
        }
    };
    if piece < from {
        return Ok(()); // sent again after a lost answer
    }
    let (file, first) = order.file_of(piece).ok_or(crate::BAD_REQUEST)?;
    if piece >= until {
        return Err((StatusCode::SERVICE_UNAVAILABLE, "the server first has to save what it already has"));
    }
    space::require_account(vault, &app)?;
    space::require_reserve(vault)?;
    let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    let expected = (file.size - (piece - first) * PIECE).min(PIECE);
    if header("content-length").and_then(|length| length.parse().ok()) != Some(expected) {
        return Err((StatusCode::BAD_REQUEST, "the file has changed since the upload began"));
    }
    let hash = header(H_BODY).filter(|hash| valid_hash(hash)).ok_or(crate::BAD_REQUEST)?;
    store::write(vault, &folder(&vault.data).join(&upload).join(piece.to_string()), hash, body).await?;
    vault.uploading.arrived.notify_one();
    Ok(())
}

/// Puts what has arrived into the repositories. One step of each upload in turn, so that a large one does not keep
/// the others waiting.
pub async fn work(vault: Arc<Vault>) {
    loop {
        let mut more = false;
        for app in vault.settings.now().apps.keys().filter(|app| is_archive(app)) {
            let uploads = vault.registry.read(app, |book| book.uploads.clone()).await.unwrap_or_default();
            for (id, upload) in uploads {
                let result = advance(&vault, app, &id, &upload.done).await;
                more |= *result.as_ref().unwrap_or(&false);
                let problem = result.err().map(|e| format!("{e:#}"));
                let mut problems = vault.uploading.problems.lock().expect("problems");
                if let Some(problem) = problem.as_ref().filter(|problem| problems.get(&id) != Some(problem)) {
                    warn(format!("{app}: an upload waits, and is tried again every minute: {problem}"));
                }
                match problem {
                    Some(problem) => problems.insert(id, problem),
                    None => problems.remove(&id),
                };
            }
        }
        if more {
            continue;
        }
        // Again after a minute, because a machine may have used the app, or the disk was full.
        let _ = tokio::time::timeout(Duration::from_secs(60), vault.uploading.arrived.notified()).await;
    }
}

/// Does the next step. Returns false when it has to wait for more pieces, or when all is done.
async fn advance(vault: &Arc<Vault>, app: &str, upload: &str, done: &[String]) -> anyhow::Result<bool> {
    let refused = |(_, why): Fail| anyhow!(why);
    let order = read_order(vault, upload).await.map_err(refused)?;
    let mut steps = order.steps();
    if done.len() == steps.len() {
        complete(vault, app, upload, &order, done).await?;
        return Ok(false);
    }
    let step = steps.swap_remove(done.len());
    let (pieces, folder) = (order.pieces_of(&step), folder(&vault.data).join(upload));
    let kept = folder.clone();
    if !pieces.clone().all(|piece| folder.join(piece.to_string()).exists()) {
        return Ok(false);
    }
    let claim = vault.claim(app, UPLOADER).context("the app is in use")?;
    // Nobody else works in this repository now, see `claim`.
    let new = !vault.repo(app).join("config").exists();
    if new {
        // All that was in it would be lost without a word. Its disk may not be there.
        let empty = vault.registry.read(app, |book| book.used().is_empty()).await.map_err(refused)?;
        ensure!(empty, "{} is missing", vault.repo(app).display());
        crate::remove_keys(vault, app).await?;
    }
    let (work, id, parts) = (vault.clone(), app.to_string(), done.to_vec());
    let snapshot = tokio::task::spawn_blocking(move || {
        if new {
            run(runs::command(&work, &id)?.args(["init", "--quiet"]))?;
        }
        run(runs::command(&work, &id)?.args(["unlock", "--remove-all", "--quiet"]))?;
        save(&work, &id, &folder, &order, &step, &parts)
    });
    let snapshot = snapshot.await.context("the task panicked")??;
    let keep = |book: &mut Book| {
        let open = book.uploads.get_mut(upload).ok_or(NO_UPLOAD)?;
        open.done.push(snapshot.clone());
        open.idle_ms = 0;
        Ok(())
    };
    vault.registry.change(vault, app, keep).await.map_err(refused)?;
    drop(claim); // not earlier, because cleaning may delete a snapshot that belongs to nothing
    for piece in pieces {
        store::remove(&kept.join(piece.to_string())).await?;
    }
    space::measure(vault, app).await?;
    Ok(true)
}

fn run(command: &mut Command) -> anyhow::Result<Vec<u8>> {
    let output = command.output().context("cannot run restic")?;
    ensure!(output.status.success(), "restic failed: {}", String::from_utf8_lossy(&output.stderr).trim());
    Ok(output.stdout)
}

/// Returns the snapshot of one step.
fn save(
    vault: &Vault,
    app: &str,
    folder: &Path,
    order: &Order,
    step: &Step,
    done: &[String],
) -> anyhow::Result<String> {
    let piece = |piece: u64| File::open(folder.join(piece.to_string()));
    let mut restic = runs::command(vault, app)?;
    restic.args(["backup", "--json", "--quiet", "--no-scan"]);
    match step {
        Step::Files(files) => {
            let tree = folder.join("tree");
            let _ = fs::remove_dir_all(&tree); // left by a step that was cut short
            for file in files.clone() {
                let Entry { path, time_ms, .. } = &order.files[file];
                let path = tree.join(path);
                fs::create_dir_all(path.parent().expect("a file has a folder"))?;
                let mut copy = File::create(&path)?;
                for number in order.pieces(file) {
                    std::io::copy(&mut piece(number)?, &mut copy)?;
                }
                copy.set_modified(SystemTime::UNIX_EPOCH + Duration::from_millis(*time_ms))?;
            }
            let output = run(restic.arg(".").current_dir(&tree))?;
            fs::remove_dir_all(&tree)?;
            check(&output, files.len(), order.files[files.clone()].iter().map(|file| file.size).sum())
        }
        Step::Part { file, pieces } => {
            let size = order.files[*file].size.min((pieces.end - order.pieces(*file).start) * PIECE)
                - (pieces.start - order.pieces(*file).start) * PIECE;
            let output = feed(restic.args(["--stdin", "--stdin-filename", "/part"]), |input| {
                pieces.clone().try_for_each(|number| Ok(std::io::copy(&mut piece(number)?, input).map(drop)?))
            })?;
            check(&output, 1, size)
        }
        Step::Join { file, steps } => {
            let Entry { path, size, time_ms } = &order.files[*file];
            // Restic gives this file the time of the backup.
            restic.env("TZ", "UTC").args(["--time", &zip_time(time_ms / 1000).to_string()]);
            restic.args(["--stdin", "--stdin-filename"]).arg(Path::new("/").join(path));
            let output = feed(&mut restic, |input| {
                done[steps.clone()].iter().try_for_each(|part| {
                    let mut dump = runs::command(vault, app)?;
                    let mut dump = dump.args(["dump", "--no-lock", part, "/part"]).stdout(Stdio::piped()).spawn()?;
                    std::io::copy(&mut dump.stdout.take().context("no output from restic")?, input)?;
                    ensure!(dump.wait()?.success(), "restic could not read what it had saved");
                    Ok(())
                })
            })?;
            check(&output, 1, *size)
        }
    }
}

/// Runs restic with what `write` gives it. When that fails restic is stopped, because it would save the first half.
fn feed(command: &mut Command, write: impl FnOnce(&mut dyn Write) -> anyhow::Result<()>) -> anyhow::Result<Vec<u8>> {
    let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let mut input = child.stdin.take().context("no input for restic")?;
    // With --quiet restic prints a few lines at the end, which fit into the pipes.
    let written = write(&mut input);
    if written.is_err() {
        child.kill()?;
    }
    drop(input);
    let output = child.wait_with_output()?;
    let error = String::from_utf8_lossy(&output.stderr);
    ensure!(output.status.success() || error.trim().is_empty(), "restic failed: {}", error.trim());
    written.map(|()| output.stdout)
}

/// Restic also succeeds with less than it should have got.
fn check(output: &[u8], files: usize, size: u64) -> anyhow::Result<String> {
    #[derive(Deserialize)]
    struct Summary {
        snapshot_id: String,
        total_files_processed: usize,
        total_bytes_processed: u64,
    }
    let summary = output.split(|byte| *byte == b'\n').find_map(|line| serde_json::from_slice::<Summary>(line).ok());
    let summary = summary.context("restic did not say what it has saved")?;
    let saved = (summary.total_files_processed, summary.total_bytes_processed);
    ensure!(saved == (files, size), "restic has saved {saved:?} and not {:?}", (files, size));
    Ok(summary.snapshot_id)
}

/// The upload becomes a backup. Its files are in the snapshots of the steps that made whole files.
async fn complete(vault: &Arc<Vault>, app: &str, upload: &str, order: &Order, done: &[String]) -> anyhow::Result<()> {
    let steps = order.steps();
    let whole = steps.iter().zip(done).filter(|(step, _)| !matches!(step, Step::Part { .. }));
    let names = iter::once(FILES.to_string()).chain((2..).map(|number| format!("{FILES}-{number}")));
    let parts: BTreeMap<_, _> = names.zip(whole.map(|(_, id)| id.clone())).collect();
    let snapshots = vault.repo(app).join("snapshots");
    ensure!(parts.values().all(|id| snapshots.join(id).exists()), "what was saved is not in the repository any more");
    let confirm = |book: &mut Book| {
        book.uploads.remove(upload).ok_or(NO_UPLOAD)?;
        let finish = Finish { number: book.next, parts, label: Some(order.label.clone()), warnings: false };
        // No machine has signed it, and `respaldo restore` says so. The panel finds the upload by its number.
        let body = serde_json::to_string(&finish).expect("plain data");
        let proof = Proof { time_ms: now_ms(), nonce: upload.into(), signature: String::new(), body };
        let machine = format!("{}.{UPLOADER}", account(app).unwrap_or_default());
        book.next += 1;
        let (number, time_ms) = (finish.number, proof.time_ms);
        book.add(Backup { number, time_ms, machine, keep: false, trashed: None, proof });
        Ok(())
    };
    vault.registry.change(vault, app, confirm).await.map_err(|(_, why)| anyhow!(why))?;
    forget(vault, upload).await?;
    warn(format!("{app}: an upload of {} is complete", size(order.size())));
    crate::maintenance::clean_now(vault, app);
    Ok(())
}

async fn forget(vault: &Vault, upload: &str) -> std::io::Result<()> {
    vault.uploading.orders.lock().expect("orders").remove(upload);
    vault.uploading.problems.lock().expect("problems").remove(upload);
    match tokio::fs::remove_dir_all(folder(&vault.data).join(upload)).await {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Removes the pieces of uploads that nobody goes on with.
pub async fn tidy(vault: &Vault) -> std::io::Result<()> {
    let mut open = HashSet::new();
    for app in vault.settings.now().apps.keys().filter(|app| is_archive(app)) {
        open.extend(
            vault.registry.read(app, |book| book.uploads.keys().cloned().collect::<Vec<_>>()).await.unwrap_or_default(),
        );
    }
    for upload in store::names(&folder(&vault.data)).await? {
        // One that is just starting is not known yet.
        let modified = fs::metadata(folder(&vault.data).join(&upload))?.modified()?;
        if !open.contains(&upload) && modified.elapsed().is_ok_and(|age| age > PATIENCE) {
            forget(vault, &upload).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(files: &[(&str, u64)]) -> Order {
        let file = |(path, size): &(&str, u64)| Entry { path: path.to_string(), size: *size, time_ms: 0 };
        Order { label: "photos".into(), files: files.iter().map(file).collect() }
    }

    #[test]
    fn only_harmless_paths_are_accepted() {
        let good = |paths: &[&str]| order(&paths.iter().map(|path| (*path, 1)).collect::<Vec<_>>()).check().is_ok();
        assert!(good(&["a", "b/c", "b/d/e.jpg", "ăî 日/x"]));
        for bad in [
            "",
            "/a",
            "../a",
            "a/../b",
            "./a",
            "a/",
            "a//b",
            "a/./b",
            "a\nb",
            &"x".repeat(256),
            &"x/".repeat(100),
            &["xxxxxxxxx"; 101].join("/"),
        ] {
            assert!(!good(&[bad]), "{bad:?}");
        }
        assert!(!good(&["a", "a"]) && !good(&["a/b", "a"]) && !good(&["a", "a/b/c"]) && !good(&[]));
    }

    #[test]
    fn large_files_are_cut_and_small_ones_put_together() {
        let order = order(&[("a", 1), ("empty", 0), ("b", STEP), ("huge", STEP + 1), ("c", PIECE + 1), ("d", PIECE)]);
        let steps = [
            (Step::Files(0..2), 0..1),
            (Step::Files(2..3), 1..9),
            (Step::Part { file: 3, pieces: 9..17 }, 9..17),
            (Step::Part { file: 3, pieces: 17..18 }, 17..18),
            (Step::Join { file: 3, steps: 2..4 }, 18..18),
            (Step::Files(4..6), 18..21),
        ];
        let found: Vec<_> = order.steps().into_iter().map(|step| (order.pieces_of(&step), step)).collect();
        assert_eq!(found, steps.map(|(step, pieces)| (pieces, step)));
        let file = |piece| order.file_of(piece).map(|(file, first)| (file.path.as_str(), first));
        assert_eq!(
            [0, 1, 17, 18, 20, 21].map(file),
            [Some(("a", 0)), Some(("b", 1)), Some(("huge", 9)), Some(("c", 18)), Some(("d", 20)), None]
        );
    }

    #[test]
    fn many_small_files_are_several_steps() {
        let names: Vec<String> = (0..STEP_FILES + 1).map(|n| n.to_string()).collect();
        let order = order(&names.iter().map(|name| (name.as_str(), 0)).collect::<Vec<_>>());
        assert_eq!(order.steps(), [Step::Files(0..STEP_FILES), Step::Files(STEP_FILES..STEP_FILES + 1)]);
    }
}
