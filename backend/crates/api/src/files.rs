//! Attachment files on disk: the type comes from magic bytes only, the name is the attachment
//! id inside `COINCRAFT_ATTACHMENT_DIR` (no user-controlled path), and orphans are swept.

use crate::{AppState, error::AppError};
use axum::extract::multipart::{Field, MultipartError};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

pub const MAX_BYTES: usize = 10 * 1024 * 1024;
/// Younger files are never swept: an upload renames its file into place before it commits.
const SWEEP_AGE: Duration = Duration::from_secs(3600);

/// The accepted type of a file starting with `head`, else None (HEIC, SVG, HTML, …).
pub fn sniff(head: &[u8]) -> Option<&'static str> {
    if head.starts_with(b"%PDF-") {
        Some("application/pdf")
    } else if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if head.len() >= 12 && head.starts_with(b"RIFF") && &head[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

pub fn path(st: &AppState, id: Uuid) -> PathBuf {
    st.attachment_dir.join(id.to_string())
}

pub fn io(e: std::io::Error) -> AppError {
    tracing::error!(error = %e, "attachment file");
    AppError::Internal
}

pub fn multipart(e: MultipartError) -> AppError {
    if e.status() == axum::http::StatusCode::PAYLOAD_TOO_LARGE {
        AppError::TooLarge
    } else {
        AppError::Validation("bad_request")
    }
}

/// A file that is removed on drop unless kept: a refused, failed or abandoned upload (client
/// gone mid-stream) leaves nothing behind.
pub struct Pending(Option<PathBuf>);

impl Pending {
    pub fn new(p: PathBuf) -> Self {
        Self(Some(p))
    }

    pub async fn rename(&mut self, to: PathBuf) -> Result<(), AppError> {
        if let Some(from) = &self.0 {
            tokio::fs::rename(from, &to).await.map_err(io)?;
        }
        self.0 = Some(to);
        Ok(())
    }

    pub fn keep(mut self) {
        self.0 = None;
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

pub struct Stored {
    pub mime: &'static str,
    pub size: i32,
    pub sha256: Vec<u8>,
}

/// Streams `field` into a new 0600 file at `to` while hashing and counting; refuses an empty,
/// oversized (at `MAX_BYTES + 1`) or unrecognised file, and fsyncs an accepted one.
pub async fn receive(field: &mut Field<'_>, to: &Path) -> Result<Stored, AppError> {
    use sha2::Digest;
    use tokio::io::AsyncWriteExt;
    let mut f = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(to)
        .await
        .map_err(io)?;
    let (mut hash, mut size, mut head) = (sha2::Sha256::new(), 0usize, Vec::with_capacity(16));
    while let Some(chunk) = field.chunk().await.map_err(multipart)? {
        size += chunk.len();
        if size > MAX_BYTES {
            return Err(AppError::TooLarge);
        }
        head.extend(chunk.iter().take(16 - head.len()));
        hash.update(&chunk);
        f.write_all(&chunk).await.map_err(io)?;
    }
    if size == 0 {
        return Err(AppError::Validation("empty_file"));
    }
    let mime = sniff(&head).ok_or(AppError::UnsupportedType)?;
    f.sync_all().await.map_err(io)?;
    Ok(Stored {
        mime,
        size: i32::try_from(size).map_err(|_| AppError::TooLarge)?,
        sha256: hash.finalize().to_vec(),
    })
}

/// Removes our own files (`<uuid>`, `<uuid>.part`) in the attachment dir that are not a live
/// attachment and are older than an hour; anything else is left alone. Returns how many.
pub async fn sweep(st: &AppState) -> Result<u64, AppError> {
    let live: HashSet<Uuid> =
        sqlx::query_scalar!(r#"SELECT id AS "id!" FROM pw_live_attachments() AS id"#)
            .fetch_all(&st.pool)
            .await?
            .into_iter()
            .collect();
    let mut n = 0;
    let mut dir = tokio::fs::read_dir(&st.attachment_dir).await.map_err(io)?;
    while let Some(e) = dir.next_entry().await.map_err(io)? {
        let name = e.file_name();
        let Some(name) = name.to_str() else { continue };
        let (stem, part) = match name.strip_suffix(".part") {
            Some(stem) => (stem, true),
            None => (name, false),
        };
        // Only the exact form we write (hyphenated lowercase), not every form Uuid parses.
        let Some(id) = Uuid::try_parse(stem)
            .ok()
            .filter(|id| id.to_string() == stem)
        else {
            continue;
        };
        // Gone since read_dir (a delete or a .part rename): skip it, keep sweeping.
        let Ok(meta) = e.metadata().await else {
            continue;
        };
        let old = meta
            .modified()
            .ok()
            .and_then(|m| m.elapsed().ok())
            .is_some_and(|age| age > SWEEP_AGE);
        if meta.is_file() && (part || !live.contains(&id)) && old {
            match tokio::fs::remove_file(e.path()).await {
                Ok(()) => n += 1,
                Err(err) => {
                    tracing::warn!(%id, part, error = ?err.kind(), "attachment sweep remove")
                }
            }
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniff_magic_bytes() {
        for (head, want) in [
            (&b"%PDF-1.7\n"[..], "application/pdf"),
            (&[0xFF, 0xD8, 0xFF, 0xE0][..], "image/jpeg"),
            (&b"\x89PNG\r\n\x1a\n\0\0"[..], "image/png"),
            (&b"RIFF\x10\0\0\0WEBPVP8 "[..], "image/webp"),
        ] {
            assert_eq!(sniff(head), Some(want));
        }
        for bad in [
            &b"%PD"[..],
            &b""[..],
            &b"RIFF\x10\0\0\0WAVEfmt "[..],
            &b"RIFF\x10\0\0\0WEB"[..],
            &b"\0\0\0\x18ftypheic"[..],
            &b"<svg xmlns=\"http://www.w3.org/2000/svg\">"[..],
            &b"<html>"[..],
        ] {
            assert_eq!(sniff(bad), None, "{bad:?}");
        }
    }
}
