//! HTTP download with progress, cancel and SHA-256 verification.

use crate::{check_cancel, Cancel, Progress};
use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use std::path::Path;
use tokio::io::AsyncWriteExt;

/// Download `url` to `dest`, verifying SHA-256 while streaming.
/// The file only appears at `dest` after the hash matches.
pub async fn download_verified(
    url: &str,
    dest: &Path,
    sha256: &str,
    label: &str,
    cancel: &Cancel,
    on: Progress<'_>,
) -> Result<()> {
    if let Some(dir) = dest.parent() {
        tokio::fs::create_dir_all(dir).await?;
    }
    let part = dest.with_extension("part");
    let result = stream_to(url, &part, sha256, label, cancel, on).await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(&part).await;
        return result;
    }
    tokio::fs::rename(&part, dest).await?;
    Ok(())
}

async fn stream_to(
    url: &str,
    part: &Path,
    sha256: &str,
    label: &str,
    cancel: &Cancel,
    on: Progress<'_>,
) -> Result<()> {
    let mut resp = reqwest::get(url)
        .await
        .and_then(|r| r.error_for_status())
        .with_context(|| format!("downloading {url}"))?;
    let total = resp.content_length().unwrap_or(0) as f64;
    let mut file = tokio::fs::File::create(part)
        .await
        .with_context(|| format!("creating {}", part.display()))?;
    let mut hasher = Sha256::new();
    let mut done = 0u64;
    while let Some(chunk) = resp.chunk().await.with_context(|| format!("downloading {url}"))? {
        check_cancel(cancel)?;
        hasher.update(&chunk);
        file.write_all(&chunk).await?;
        done += chunk.len() as u64;
        on(label, if total > 0.0 { done as f64 / total } else { f64::NAN });
    }
    file.flush().await?;
    let got = format!("{:x}", hasher.finalize());
    if !got.eq_ignore_ascii_case(sha256) {
        bail!("checksum mismatch for {url}\nexpected {sha256}\ngot      {got}");
    }
    Ok(())
}
