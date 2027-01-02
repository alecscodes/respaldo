//! Files that leave the server through the browser of their owner. The panel asks for a ticket, and the browser
//! gets the files with it, without going through the panel.

use crate::{
    Fail, Res, Vault,
    catalogue::{self, Entry},
    runs::{self, Reading},
    store,
    tickets::Tickets,
};
use anyhow::{Context, ensure};
use axum::{
    body::{Body, Bytes},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use respaldo_protocol::{account, sha256_hex, warn};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::{self, Read, Write},
    os::unix::ffi::OsStrExt,
    path::{Component, Path, PathBuf},
    process::{Child, ChildStdout, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{runtime::Handle, sync::mpsc, time::Instant};

/// How long after it was used a ticket still works, so that a browser can go on after an interruption.
const PATIENCE: Duration = Duration::from_secs(24 * 60 * 60);
/// How long a browser may take nothing, and what it has to take in each second beyond that. While somebody
/// downloads, old backups are not deleted.
const SILENCE: Duration = Duration::from_secs(5 * 60);
const SLOWEST: u64 = 16 << 10;
/// Each one is a restic of its own.
const AT_ONCE: usize = 8;
const AT_ONCE_FOR_ACCOUNT: usize = 4;
/// What the panel may show without a download.
const MOST_SHOWN: u64 = 10 << 20;
const NO_TICKET: Fail = (StatusCode::NOT_FOUND, "this link does not work any more. Start the download again");
const TOO_MANY: Fail = (StatusCode::SERVICE_UNAVAILABLE, "too many downloads at the same time. Try again later");

#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Format {
    /// One file, to show it in the panel.
    View,
    /// One file.
    File,
    Tar,
    Zip,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Place {
    /// Without it, from every part of the backup that has the path.
    part: Option<String>,
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Order {
    format: Format,
    places: Vec<Place>,
}

#[derive(Clone)]
struct Ticket {
    app: String,
    number: u64,
    format: Format,
    items: Vec<Item>,
}

#[derive(Clone)]
struct Item {
    snapshot: String,
    path: String,
    entry: Entry,
    /// Of this folder only these files are wanted.
    only: Option<HashSet<PathBuf>>,
}

pub struct Downloads {
    tickets: Tickets<Ticket>,
    /// How many downloads each account has now.
    running: Mutex<HashMap<String, usize>>,
}

impl Default for Downloads {
    fn default() -> Self {
        Self { tickets: Tickets::new(PATIENCE), running: Default::default() }
    }
}

/// One of the downloads that go on at the same time.
struct Turn(Arc<Vault>, String);

impl Turn {
    fn take(vault: &Arc<Vault>, app: &str) -> Res<Self> {
        let account = account(app).unwrap_or_default().to_string();
        let mut running = vault.downloads.running.lock().expect("running");
        if running.values().sum::<usize>() >= AT_ONCE {
            return Err(TOO_MANY);
        }
        let mine = running.entry(account.clone()).or_default();
        if *mine >= AT_ONCE_FOR_ACCOUNT {
            return Err(TOO_MANY);
        }
        *mine += 1;
        Ok(Self(vault.clone(), account))
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        *self.0.downloads.running.lock().expect("running").entry(self.1.clone()).or_default() -= 1;
    }
}

pub async fn order(vault: &Vault, app: &str, number: u64, Order { format, places }: Order) -> Res<String> {
    const TOO_LARGE: Fail = (StatusCode::PAYLOAD_TOO_LARGE, "this file is too large to show. Download it");
    let parts = vault.registry.held(app).await?.into_iter().find(|held| held.number == number);
    let parts = parts.ok_or((StatusCode::NOT_FOUND, "there is no such backup"))?.parts;
    let mut items = vec![];
    for Place { part, path } in places {
        let wanted = path.clone();
        let find = move |db: &_| catalogue::entries(db, number, part.as_deref(), &wanted);
        let entries = catalogue::ask(vault, app, find).await?;
        if entries.is_empty() {
            return Err((StatusCode::NOT_FOUND, "this file is not in the backup"));
        }
        for entry in entries {
            if !matches!(entry.kind.as_str(), "file" | "dir") {
                return Err((StatusCode::BAD_REQUEST, "only files and folders can be downloaded"));
            }
            // Restic writes this for bytes that are no text, and does not find the file with it.
            if path.contains(char::REPLACEMENT_CHARACTER) {
                return Err((StatusCode::BAD_REQUEST, "this name is not text. Download the folder that has it"));
            }
            let snapshot = parts.get(&entry.part).ok_or(crate::BAD_REQUEST)?.clone();
            items.push(Item { snapshot, path: path.clone(), entry, only: None });
        }
    }
    // What is in a folder that was chosen too comes with that folder.
    let folders: HashSet<_> = items.iter().map(|item| (item.snapshot.clone(), PathBuf::from(&item.path))).collect();
    let mut seen = HashSet::new();
    items.retain(|Item { snapshot, path, .. }| {
        let inside = Path::new(path).ancestors().skip(1).any(|up| folders.contains(&(snapshot.clone(), up.into())));
        !inside && seen.insert((snapshot.clone(), path.clone()))
    });
    match (format, &items[..]) {
        (Format::Tar | Format::Zip, [_, ..]) => items = together(vault, app, number, items).await?,
        (Format::View, [Item { entry, .. }]) if entry.size > MOST_SHOWN => return Err(TOO_LARGE),
        (Format::View | Format::File, [Item { entry, .. }]) if entry.kind == "file" => {}
        _ => return Err(crate::BAD_REQUEST),
    }
    Ok(vault.downloads.tickets.give(app, Ticket { app: app.into(), number, format, items }))
}

/// Restic takes half a second to begin with each file. So when many files of a folder are wanted, it reads the whole
/// folder, unless most of that would be for nothing.
async fn together(vault: &Vault, app: &str, number: u64, items: Vec<Item>) -> Res<Vec<Item>> {
    const FEW: usize = 4;
    const LITTLE: u64 = 64 << 20;
    let mut groups = BTreeMap::<_, Vec<Item>>::new();
    for item in items {
        // A folder comes alone.
        let own = (item.entry.kind == "dir").then(|| item.path.clone());
        groups.entry((item.snapshot.clone(), item.entry.folder.clone(), own)).or_default().push(item);
    }
    let mut done = vec![];
    for ((snapshot, folder, _), files) in groups {
        if files.len() > FEW {
            let (part, path) = (files[0].entry.part.clone(), folder.clone());
            let all = catalogue::ask(vault, app, move |db| catalogue::weight(db, number, &part, &path)).await?;
            let wanted: u64 = files.iter().map(|file| file.entry.size).sum();
            if all / 4 <= wanted.max(LITTLE) {
                let only = Some(files.iter().map(|file| file.path.clone().into()).collect());
                done.push(Item { snapshot, path: folder, entry: files[0].entry.clone(), only });
                continue;
            }
        }
        done.extend(files);
    }
    Ok(done)
}

/// The answer to the browser. Whatever is in the file, it cannot do anything there: no scripts, no access to the
/// panel, and only pictures that every browser knows are shown as what they are.
pub async fn serve(vault: &Arc<Vault>, ticket: &str, headers: &HeaderMap) -> Res<Response> {
    let ticket = vault.downloads.tickets.show(ticket).ok_or(NO_TICKET)?;
    let turn = Turn::take(vault, &ticket.app)?;
    let reading = vault.read_soon(&ticket.app, Duration::from_secs(20)).await?;
    let short = ticket.app.rsplit('.').next().expect("a name");
    let Ticket { number, format, ref items, .. } = ticket;
    let first = &items[0].entry;
    let (name, kind) = match format {
        Format::View => (first.name.clone(), shown_as(&first.name)),
        Format::File => (first.name.clone(), "application/octet-stream"),
        Format::Tar => (format!("{short}-{number}.tar"), "application/x-tar"),
        Format::Zip => (format!("{short}-{number}.zip"), "application/zip"),
    };
    let place = if format == Format::View { "inline" } else { "attachment" };
    let mut answer = Response::builder()
        .header(header::CONTENT_TYPE, kind)
        .header(header::CONTENT_DISPOSITION, format!("{place}; filename*=UTF-8''{}", percent(&name)))
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CONTENT_SECURITY_POLICY, "sandbox; default-src 'none'")
        .header("cross-origin-resource-policy", "same-origin")
        .header(header::REFERRER_POLICY, "no-referrer")
        .header(header::CACHE_CONTROL, "private, no-store");
    let mut range = 0..first.size;
    if matches!(format, Format::View | Format::File) {
        let wanted = headers.get(header::RANGE).and_then(|range| range.to_str().ok());
        if let Some((start, end)) =
            wanted.and_then(|range| store::parse_range(range, first.size)).filter(|(a, b)| a < b)
        {
            range = start..end;
            let content = format!("bytes {start}-{}/{}", end.saturating_sub(1), first.size);
            answer = answer.status(StatusCode::PARTIAL_CONTENT).header(header::CONTENT_RANGE, content);
        }
        answer = answer
            .header(header::CONTENT_LENGTH, range.end - range.start)
            .header(header::ACCEPT_RANGES, "bytes")
            .header(
                header::ETAG,
                format!("\"{}\"", sha256_hex(format!("{}{}", items[0].snapshot, items[0].path).as_bytes())),
            );
    }
    let (sender, receiver) = mpsc::channel(4);
    let vault = vault.clone();
    let handle = Handle::current();
    tokio::task::spawn_blocking(move || {
        let _kept: (_, Reading) = (turn, reading);
        let output = Output { sender: sender.clone(), handle: handle.clone(), sent: 0, waited: Duration::ZERO };
        let output = io::BufWriter::with_capacity(256 << 10, output);
        let done = match ticket.format {
            Format::View | Format::File => send_file(&vault, &ticket, range, Skip(&sender), output),
            Format::Tar | Format::Zip => send_archive(&vault, &ticket, output),
        };
        // An error ends the connection halfway, so that the browser does not take a part for the whole.
        if let Err(e) = done {
            warn(format!("{}: a download was cut short: {e:#}", ticket.app));
            let _ = handle.block_on(tokio::time::timeout(SILENCE, sender.send(Err(io::Error::other("cut short")))));
        }
    });
    let stream = futures_util::stream::poll_fn({
        let mut receiver = receiver;
        move |context| receiver.poll_recv(context)
    });
    Ok(answer.body(Body::from_stream(stream)).expect("the headers are valid").into_response())
}

/// The way from a thread to the browser.
struct Output {
    sender: mpsc::Sender<io::Result<Bytes>>,
    handle: Handle,
    sent: u64,
    /// For the browser, and not for restic.
    waited: Duration,
}

impl Write for Output {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let allowed = SILENCE + Duration::from_secs(self.sent / SLOWEST);
        let patience = allowed.saturating_sub(self.waited).min(SILENCE);
        let since = Instant::now();
        let sending =
            async { tokio::time::timeout(patience, self.sender.send(Ok(Bytes::copy_from_slice(data)))).await };
        let sent = self.handle.block_on(sending);
        self.waited += since.elapsed();
        self.sent += data.len() as u64;
        match sent {
            Ok(Ok(())) => Ok(data.len()),
            _ => Err(io::Error::other("the browser is gone, or too slow")),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// For the part of a file that the browser already has. That can take minutes, and the browser may go meanwhile.
struct Skip<'a>(&'a mpsc::Sender<io::Result<Bytes>>);

impl Write for Skip<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.0.is_closed() {
            return Err(io::Error::other("the browser is gone"));
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A program that ends with this.
pub struct Running(pub Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// `restic dump`, and what it prints.
pub struct Dump(Running, pub ChildStdout);

impl Dump {
    pub fn start(vault: &Vault, app: &str, args: &[&str]) -> anyhow::Result<Self> {
        let mut command = runs::command(vault, app)?;
        let mut child = command.args(["dump", "--no-lock"]).args(args).stdout(Stdio::piped()).spawn()?;
        let output = child.stdout.take().context("no output from restic")?;
        Ok(Self(Running(child), output))
    }

    /// Restic can fail after it has sent a part.
    pub fn finish(mut self) -> anyhow::Result<()> {
        io::copy(&mut self.1, &mut io::sink())?;
        let status = self.0.0.wait()?;
        ensure!(status.success(), "restic dump: {status}");
        Ok(())
    }
}

fn send_file(
    vault: &Vault,
    ticket: &Ticket,
    range: std::ops::Range<u64>,
    mut skip: Skip,
    mut output: impl Write,
) -> anyhow::Result<()> {
    let Item { snapshot, path, entry, .. } = &ticket.items[0];
    let mut dump = Dump::start(vault, &ticket.app, &[snapshot, path])?;
    // Restic always starts at the beginning.
    io::copy(&mut (&mut dump.1).take(range.start), &mut skip)?;
    let sent = io::copy(&mut (&mut dump.1).take(range.end - range.start), &mut output)?;
    ensure!(sent == range.end - range.start, "{path} ended too early");
    if range.end == entry.size {
        dump.finish()?;
    }
    Ok(output.flush()?)
}

enum Archive<W: Write> {
    Tar(tar::Builder<W>),
    Zip(Box<zip::ZipWriter<zip::write::StreamWriter<W>>>),
}

impl<W: Write> Archive<W> {
    /// `header` has the type, the size, the permissions and the time.
    fn add(
        &mut self,
        header: &mut tar::Header,
        name: &Path,
        link: Option<PathBuf>,
        content: impl Read,
    ) -> anyhow::Result<()> {
        ensure!(
            name.components().all(|part| matches!(part, Component::Normal(_))),
            "a bad name in the backup: {name:?}"
        );
        match self {
            Self::Tar(archive) => match link {
                Some(link) => archive.append_link(header, name, link)?,
                None => archive.append_data(header, name, content)?,
            },
            Self::Zip(archive) => {
                let options = zip::write::SimpleFileOptions::default()
                    .unix_permissions(header.mode()? & 0o777)
                    .last_modified_time(zip_time(header.mtime()?))
                    // Earlier than at 4 GB, because what cannot be packed gets a little larger.
                    .large_file(header.size()? >= 1 << 31);
                let name = zip_name(name);
                match (header.entry_type(), link) {
                    (_, Some(link)) => archive.add_symlink(name, link.to_string_lossy(), options)?,
                    (tar::EntryType::Directory, _) => archive.add_directory(name, options)?,
                    _ => {
                        archive.start_file(name, options)?;
                        let mut content = content;
                        io::copy(&mut content, archive)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn finish(self) -> anyhow::Result<W> {
        Ok(match self {
            Self::Tar(archive) => archive.into_inner()?,
            Self::Zip(archive) => archive.finish()?.into_inner(),
        })
    }
}

/// Everything that was chosen in one archive, with the names from the deepest folder that has it all.
fn send_archive(vault: &Vault, ticket: &Ticket, output: impl Write) -> anyhow::Result<()> {
    let mut archive = match ticket.format {
        Format::Tar => Archive::Tar(tar::Builder::new(output)),
        _ => Archive::Zip(Box::new(zip::ZipWriter::new_stream(output))),
    };
    let place = |path: &Path| path.strip_prefix("/").unwrap_or(path).to_path_buf();
    let folders = ticket.items.iter().map(|Item { path, only, .. }| match only {
        Some(_) => Some(place(path.as_ref())),
        None => place(path.as_ref()).parent().map(Path::to_path_buf),
    });
    // The same folder can be in several parts of a backup.
    let mut added = HashSet::new();
    let common = folders.flatten().reduce(|a, b| common(&a, &b)).context("nothing was chosen")?;
    for Item { snapshot, path, entry, only } in &ticket.items {
        let start = place(path.as_ref());
        let mut header = tar::Header::new_gnu();
        header.set_mode(entry.mode);
        header.set_mtime(u64::try_from(entry.time_ms / 1000).unwrap_or(0));
        if entry.kind == "file" && only.is_none() {
            header.set_size(entry.size);
            let mut dump = Dump::start(vault, &ticket.app, &[snapshot, path])?;
            let mut content = Counted(&mut dump.1, 0);
            archive.add(&mut header, start.strip_prefix(&common)?, None, &mut content)?;
            ensure!(content.1 == entry.size, "{path} ended too early");
            dump.finish()?;
            continue;
        }
        header.set_size(0);
        header.set_entry_type(tar::EntryType::Directory);
        let name = start.strip_prefix(&common)?;
        if only.is_none() && !name.as_os_str().is_empty() && added.insert(name.to_path_buf()) {
            archive.add(&mut header, name, None, io::empty())?;
        }
        let mut dump = Dump::start(vault, &ticket.app, &["--archive", "tar", snapshot, path])?;
        for file in tar::Archive::new(&mut dump.1).entries()? {
            let file = file?;
            let kind = file.header().entry_type();
            if !(kind.is_file() || kind.is_dir() || kind.is_symlink()) {
                continue; // a device or a socket means nothing in an archive
            }
            let inside = place(&file.path()?);
            if only.as_ref().is_some_and(|only| !only.contains(&Path::new("/").join(&inside))) {
                continue;
            }
            let inside = inside.strip_prefix(&common)?;
            if kind.is_dir() && !added.insert(inside.to_path_buf()) {
                continue;
            }
            let (mut header, link) = (file.header().clone(), file.link_name()?.map(|link| link.into_owned()));
            header.set_size(file.size());
            archive.add(&mut header, inside, link.filter(|_| kind.is_symlink()), file)?;
        }
        dump.finish()?;
    }
    archive.finish()?.flush()?;
    Ok(())
}

/// In a ZIP a name is text. A Windows program would take `\` as the end of a folder, and could leave its own.
fn zip_name(name: &Path) -> String {
    let mut text = String::new();
    for chunk in name.as_os_str().as_bytes().utf8_chunks() {
        text += &chunk.valid().replace('\\', "%5C");
        text.extend(chunk.invalid().iter().map(|byte| format!("%{byte:02X}")));
    }
    text
}

/// The date and the clock in UTC.
pub fn utc(seconds: u64) -> libc::tm {
    // SAFETY: `tm` is plain numbers, and both pointers are valid for the whole call.
    unsafe {
        let mut time: libc::tm = std::mem::zeroed();
        libc::gmtime_r(&(seconds as _), &mut time);
        time
    }
}

/// A ZIP has no time zones, so this is UTC. It begins in 1980, and only counts every second second.
fn zip_time(seconds: u64) -> zip::DateTime {
    let time = utc(seconds);
    let small = |number: i32| u8::try_from(number).unwrap_or(0);
    zip::DateTime::from_date_and_time(
        u16::try_from(time.tm_year + 1900).unwrap_or(0),
        small(time.tm_mon + 1),
        small(time.tm_mday),
        small(time.tm_hour),
        small(time.tm_min),
        small(time.tm_sec),
    )
    .unwrap_or_default()
}

struct Counted<R>(R, u64);

impl<R: Read> Read for Counted<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.0.read(buffer)?;
        self.1 += count as u64;
        Ok(count)
    }
}

fn common(a: &Path, b: &Path) -> PathBuf {
    a.components().zip(b.components()).take_while(|(a, b)| a == b).map(|(a, _)| a).collect()
}

/// Only what no browser runs as a program. SVG and HTML are text here.
fn shown_as(name: &str) -> &'static str {
    match Path::new(name).extension().and_then(|end| end.to_str()).unwrap_or_default().to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        _ => "text/plain; charset=utf-8",
    }
}

fn percent(name: &str) -> String {
    let safe = |byte: u8| byte.is_ascii_alphanumeric() || b"-._~".contains(&byte);
    name.bytes().map(|byte| if safe(byte) { char::from(byte).to_string() } else { format!("%{byte:02X}") }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn names_in_a_zip_are_harmless_text() {
        let name = |bytes: &[u8]| zip_name(Path::new(OsStr::from_bytes(bytes)));
        assert_eq!(name("ăî 日/a%b.txt".as_bytes()), "ăî 日/a%b.txt");
        assert_eq!(name(b"..\\..\\evil.exe"), "..%5C..%5Cevil.exe");
        assert_eq!((name(b"caf\xe9/x"), name(b"caf\xe8/x")), ("caf%E9/x".into(), "caf%E8/x".into()));
    }

    #[test]
    fn times_in_a_zip_are_right() {
        assert_eq!(zip_time(1_709_210_096).to_string(), "2024-02-29 12:34:56");
        assert_eq!(zip_time(0), zip::DateTime::default());
    }
}
