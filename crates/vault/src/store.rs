//! Files on disk: written once, checked against their hash, never replaced.

use crate::{Res, Vault, deny, io};
use axum::{
    body::Body,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::StreamExt;
use respaldo_protocol::{MAX_BODY, sha256_hex};
use sha2::{Digest, Sha256};
use std::{
    io::SeekFrom,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
};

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

pub async fn write(vault: &Vault, path: &Path, want: &str, body: Body) -> Res<Response> {
    if let Ok(existing) = fs::read(path).await {
        // A retry after a lost answer is fine. Different content is not.
        return if sha256_hex(&existing) == want {
            Ok(StatusCode::OK.into_response())
        } else {
            Err(deny("already exists"))
        };
    }
    let temporary = vault.uploads.folder.join(vault.uploads.next.fetch_add(1, Ordering::Relaxed).to_string());
    let result = receive(&temporary, path, want, body).await;
    let _ = fs::remove_file(&temporary).await;
    result.map(|()| StatusCode::OK.into_response())
}

/// The final name appears only after the content is complete, correct and on disk.
async fn receive(temporary: &Path, path: &Path, want: &str, body: Body) -> Res<()> {
    let mut file = fs::File::create(temporary).await.map_err(io)?;
    let (mut hash, mut size, mut stream) = (Sha256::new(), 0, body.into_data_stream());
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| (StatusCode::BAD_REQUEST, "interrupted"))?;
        size += chunk.len();
        if size > MAX_BODY {
            return Err((StatusCode::PAYLOAD_TOO_LARGE, "too large"));
        }
        hash.update(&chunk);
        file.write_all(&chunk).await.map_err(io)?;
    }
    if hex::encode(hash.finalize()) != want {
        return Err((StatusCode::BAD_REQUEST, "the content was damaged on the way"));
    }
    file.sync_all().await.map_err(io)?;
    match fs::hard_link(temporary, path).await {
        // The same file arrived twice at once. The name is its hash, so both are equal.
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && path.ends_with(want) => {}
        other => other.map_err(io)?,
    }
    let folder = path.parent().expect("a file has a folder");
    fs::File::open(folder).await.map_err(io)?.sync_all().await.map_err(io)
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
    let mut content = Vec::with_capacity((end - start) as usize);
    file.take(end - start).read_to_end(&mut content).await.map_err(io)?;
    Ok((code, content).into_response())
}

/// `bytes=a-b` or `bytes=a-`, as a start and an exclusive end.
fn parse_range(range: &str, len: u64) -> Option<(u64, u64)> {
    let (start, end) = range.strip_prefix("bytes=")?.split_once('-')?;
    let start = start.parse().ok()?;
    let end = if end.is_empty() { len } else { end.parse::<u64>().ok()?.saturating_add(1).min(len) };
    (start <= end).then_some((start, end))
}

pub async fn list(folder: PathBuf) -> Res<Response> {
    let walk = move || -> std::io::Result<Vec<serde_json::Value>> {
        let (mut files, mut folders) = (vec![], vec![folder]);
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder)? {
                let entry = entry?;
                let meta = entry.metadata()?;
                if meta.is_dir() {
                    folders.push(entry.path());
                } else {
                    files.push(serde_json::json!({ "name": entry.file_name().to_string_lossy(), "size": meta.len() }));
                }
            }
        }
        Ok(files)
    };
    let files = tokio::task::spawn_blocking(walk).await.map_err(|e| io(e.into()))?.map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => (StatusCode::NOT_FOUND, "not found"),
        _ => io(e),
    })?;
    let body = serde_json::Value::Array(files).to_string();
    Ok(([(header::CONTENT_TYPE, "application/vnd.x.restic.rest.v2")], body).into_response())
}

#[cfg(test)]
mod tests {
    use super::parse_range;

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
