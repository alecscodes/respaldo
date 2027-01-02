//! Files on disk: written once, checked against their hash, never replaced.

use crate::{Fail, Res, Vault, deny, io, space};
use axum::{
    body::{Body, BodyDataStream, Bytes},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::StreamExt;
use respaldo_protocol::MAX_BODY;
use sha2::{Digest, Sha256};
use std::{
    io::SeekFrom,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    time::{Instant, timeout_at},
};
use tokio_util::io::ReaderStream;

/// Bytes a second that one of the five connections of a machine has on the slowest line that the agent accepts.
const SLOWEST: u64 = 6 << 10;
/// How long the vault waits for somebody who sends less than that.
const PATIENCE: Duration = Duration::from_secs(60);

/// What somebody sends. Anybody can begin to send, so whoever almost stops cannot hold the vault with it.
pub struct Incoming(BodyDataStream, Instant);

impl Incoming {
    pub fn new(body: Body) -> Self {
        Self(body.into_data_stream(), Instant::now() + PATIENCE)
    }

    /// The next piece, and nothing after the last one.
    pub async fn next(&mut self) -> Option<Res<Bytes>> {
        const INTERRUPTED: Fail = (StatusCode::BAD_REQUEST, "interrupted");
        let Self(body, until) = self;
        let Ok(chunk) = timeout_at(*until, body.next()).await else { return Some(Err(INTERRUPTED)) };
        let chunk = chunk?.map_err(|_| INTERRUPTED);
        let sent = chunk.as_ref().map_or(0, Bytes::len) as u64;
        *until = (*until + Duration::from_millis(sent * 1000 / SLOWEST)).min(Instant::now() + PATIENCE);
        Some(chunk)
    }

    /// Takes what nobody has read. If the vault answered and hung up while a machine is still sending, the machine
    /// could see only a broken connection, never the answer, and would send the same again.
    pub async fn skip(&mut self) {
        let mut size = 0;
        while size <= MAX_BODY
            && let Some(Ok(chunk)) = self.next().await
        {
            size += chunk.len();
        }
    }
}

/// Where files wait until they are complete.
pub struct Uploads {
    folder: PathBuf,
    next: AtomicU64,
}

impl Uploads {
    /// Drops what a sudden stop left behind.
    pub fn reset(data: &Path) -> std::io::Result<Self> {
        let folder = data.join("uploads");
        match std::fs::remove_dir_all(&folder) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => std::fs::create_dir_all(&folder)?,
        }
        Ok(Self { folder, next: AtomicU64::new(0) })
    }
}

pub async fn write(vault: &Vault, path: &Path, want: &str, body: &mut Incoming) -> Res<()> {
    let temporary = vault.uploads.folder.join(vault.uploads.next.fetch_add(1, Ordering::Relaxed).to_string());
    let result = receive(vault, &temporary, path, want, body).await;
    let _ = fs::remove_file(&temporary).await;
    result
}

/// The final name appears only after the content is complete, correct and on disk.
async fn receive(vault: &Vault, temporary: &Path, path: &Path, want: &str, body: &mut Incoming) -> Res<()> {
    let mut file = fs::File::create(temporary).await.map_err(io)?;
    let (mut hash, mut size) = (Sha256::new(), 0);
    while let Some(chunk) = body.next().await {
        let chunk = chunk?;
        size += chunk.len();
        if size > MAX_BODY {
            return Err((StatusCode::PAYLOAD_TOO_LARGE, "too large"));
        }
        space::require_reserve(vault)?;
        hash.update(&chunk);
        file.write_all(&chunk).await.map_err(io)?;
    }
    if hex::encode(hash.finalize()) != want {
        return Err((StatusCode::BAD_REQUEST, "the content was damaged on the way"));
    }
    file.flush().await.map_err(io)?; // `sync_all` alone does not report that the last write has failed
    file.sync_all().await.map_err(io)?;
    match fs::hard_link(temporary, path).await {
        // A retry after a lost answer is fine. Different content is not.
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            if hash_file(path.into()).await.map_err(io)? != want {
                return Err(deny("already exists"));
            }
        }
        other => other.map_err(io)?,
    }
    sync_folder(path).await.map_err(io)?;
    Ok(())
}

async fn hash_file(path: PathBuf) -> std::io::Result<String> {
    tokio::task::spawn_blocking(move || {
        let mut hash = Sha256::new();
        std::io::copy(&mut std::fs::File::open(path)?, &mut hash)?;
        Ok(hex::encode(hash.finalize()))
    })
    .await?
}

/// Makes a new name survive a power cut.
async fn sync_folder(path: &Path) -> std::io::Result<()> {
    fs::File::open(path.parent().expect("a file has a folder")).await?.sync_all().await
}

/// Replaces a file of the vault itself. After a power cut the old or the new content is there, never a part.
pub async fn replace(path: &Path, content: &[u8]) -> std::io::Result<()> {
    let temporary = path.with_added_extension("new");
    let mut file = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&temporary).await?;
    file.write_all(content).await?;
    file.flush().await?;
    file.sync_all().await?;
    fs::rename(&temporary, path).await?;
    sync_folder(path).await
}

/// Removes a file of the vault itself, also when it is not there.
pub async fn remove(path: &Path) -> std::io::Result<()> {
    match fs::remove_file(path).await {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        removed => {
            removed?;
            sync_folder(path).await
        }
    }
}

/// The names of the files in a folder. None if it is not there.
pub async fn names(folder: &Path) -> std::io::Result<Vec<String>> {
    let mut entries = match fs::read_dir(folder).await {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        entries => entries?,
    };
    let mut names = vec![];
    while let Some(entry) = entries.next_entry().await? {
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    Ok(names)
}

pub async fn size(path: &Path) -> Res<Response> {
    let meta = fs::metadata(path).await.map_err(|_| (StatusCode::NOT_FOUND, "not found"))?;
    Ok(([(header::CONTENT_LENGTH, meta.len())], Body::empty()).into_response())
}

pub async fn read(path: &Path, range: Option<&str>) -> Res<Response> {
    const BAD_RANGE: crate::Fail = (StatusCode::RANGE_NOT_SATISFIABLE, "bad range");
    let mut file = fs::File::open(path).await.map_err(|_| (StatusCode::NOT_FOUND, "not found"))?;
    let len = file.metadata().await.map_err(io)?.len();
    let (code, start, end) = match range {
        None => (StatusCode::OK, 0, len),
        Some(range) => {
            let (start, end) = parse_range(range, len).ok_or(BAD_RANGE)?;
            (StatusCode::PARTIAL_CONTENT, start, end)
        }
    };
    file.seek(SeekFrom::Start(start)).await.map_err(io)?;
    let content = Body::from_stream(ReaderStream::with_capacity(file.take(end - start), 256 << 10));
    Ok((code, [(header::CONTENT_LENGTH, end - start)], content).into_response())
}

/// `bytes=a-b` or `bytes=a-`, as a start and an exclusive end.
pub fn parse_range(range: &str, len: u64) -> Option<(u64, u64)> {
    let (start, end) = range.strip_prefix("bytes=")?.split_once('-')?;
    let start = start.parse().ok()?;
    let end = if end.is_empty() { len } else { end.parse::<u64>().ok()?.saturating_add(1).min(len) };
    (start <= end).then_some((start, end))
}

/// All files below a folder: name and size. Restic may remove its locks at the same time.
pub fn walk(folder: PathBuf) -> std::io::Result<Vec<(String, u64)>> {
    let (mut files, mut folders) = (vec![], vec![folder]);
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder)? {
            let entry = entry?;
            let meta = match entry.metadata() {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                meta => meta?,
            };
            if meta.is_dir() {
                folders.push(entry.path());
            } else {
                files.push((entry.file_name().to_string_lossy().into_owned(), meta.len()));
            }
        }
    }
    Ok(files)
}

/// What is in a folder of the repository, in the form that restic expects.
pub async fn list(folder: PathBuf) -> Res<String> {
    let files =
        tokio::task::spawn_blocking(|| walk(folder)).await.map_err(|e| io(e.into()))?.map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => (StatusCode::NOT_FOUND, "not found"),
            _ => io(e),
        })?;
    let files: Vec<_> = files.iter().map(|(name, size)| serde_json::json!({ "name": name, "size": size })).collect();
    Ok(serde_json::Value::Array(files).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How many seconds the vault listens to a body of 1 MB that arrives this fast.
    async fn listens(bytes_a_second: usize) -> u64 {
        let body = futures_util::stream::iter(0..(1 << 20) / bytes_a_second).then(move |_| async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            Ok::<_, std::io::Error>(vec![0; bytes_a_second])
        });
        let start = Instant::now();
        Incoming::new(Body::from_stream(body)).skip().await;
        start.elapsed().as_secs()
    }

    #[tokio::test(start_paused = true)]
    async fn a_refused_body_is_read_to_its_end_but_nobody_can_hold_the_vault_with_it() {
        assert_eq!(listens(8 << 10).await, 128, "a slow line sends everything");
        assert_eq!(listens(1).await, 60, "almost nothing");
        let fast = futures_util::stream::iter([Ok::<_, std::io::Error>(vec![0; 64 << 20])]);
        let start = Instant::now();
        Incoming::new(Body::from_stream(fast.chain(futures_util::stream::pending()))).skip().await;
        assert_eq!(start.elapsed().as_secs(), 60, "much at once, and then nothing");
    }

    #[test]
    fn ranges_stay_inside_the_file() {
        assert_eq!(parse_range("bytes=0-3", 10), Some((0, 4)));
        assert_eq!(parse_range("bytes=4-", 10), Some((4, 10)));
        assert_eq!(parse_range("bytes=4-999", 10), Some((4, 10)));
        assert_eq!(parse_range(&format!("bytes=0-{}", u64::MAX), 10), Some((0, 10)));
        for bad in ["bytes=11-", "bytes=9-2", "bytes=-5", "bytes=a-b", "0-3", ""] {
            assert_eq!(parse_range(bad, 10), None, "{bad}");
        }
    }
}
