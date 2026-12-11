//! GitHub Releases API access + a resumable blocking downloader (ureq).
//!
//! Channels: `stable` = the release marked Latest (`/releases/latest`),
//! `nightly` = the newest pre-release from `/releases` (the repo publishes
//! AMD/test and experimental builds as pre-releases).

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

pub const UA: &str = concat!("vp-launcher/", env!("CARGO_PKG_VERSION"));
const API: &str = "https://api.github.com";

#[derive(Debug, Clone, Deserialize)]
pub struct Asset {
    pub name: String,
    #[serde(default)]
    pub size: u64,
    pub browser_download_url: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReleaseInfo {
    pub tag_name: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub published_at: String,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub html_url: String,
    #[serde(default)]
    pub assets: Vec<Asset>,
}

/// Agent with connect/read socket timeouts (ureq 2.12 only exposes these at
/// the agent level; `Request::timeout` would cap the whole download).
fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(30))
        .timeout_read(Duration::from_secs(60))
        .build()
}

fn req(url: &str) -> ureq::Request {
    agent()
        .get(url)
        .set("User-Agent", UA)
        .set("Accept", "application/vnd.github+json")
        .set("X-GitHub-Api-Version", "2022-11-28")
}

/// Fetch the release for a channel from `owner/repo`.
pub fn fetch_release(repo: &str, nightly: bool) -> Result<ReleaseInfo> {
    let repo = repo.trim().trim_matches('/');
    if repo.split('/').count() != 2 {
        bail!("invalid repository '{repo}', expected owner/repo");
    }
    if !nightly {
        let url = format!("{API}/repos/{repo}/releases/latest");
        let release: ReleaseInfo = req(&url)
            .call()
            .with_context(|| format!("GET {url} failed (offline? rate limit? no 'latest' release?)"))?
            .into_json()
            .context("could not parse release JSON")?;
        return Ok(release);
    }
    let url = format!("{API}/repos/{repo}/releases?per_page=30");
    let mut list: Vec<ReleaseInfo> = req(&url)
        .call()
        .with_context(|| format!("GET {url} failed"))?
        .into_json()
        .context("could not parse releases JSON")?;
    list.retain(|r| !r.draft);
    // Nightly channel: newest pre-release wins; fall back to newest release.
    if let Some(i) = list.iter().position(|r| r.prerelease) {
        return Ok(list.remove(i));
    }
    list.into_iter()
        .next()
        .context("repository has no releases (nightly channel)")
}

/// Download a small body into memory with a hard size cap (manifest.json,
/// .sha256 sidecars).
pub fn get_bytes(url: &str, limit: u64) -> Result<Vec<u8>> {
    let resp = req(url).call().with_context(|| format!("GET {url} failed"))?;
    let mut reader = resp.into_reader();
    let mut out: Vec<u8> = Vec::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
        if out.len() as u64 > limit {
            bail!("response from {url} exceeds the {limit}-byte cap");
        }
    }
    Ok(out)
}

/// Stream `url` into `dest`, resuming from the existing partial file with a
/// `Range:` header when the server cooperates (HTTP 206).
///
/// `on_chunk(total_bytes_written, chunk_size)` runs after every chunk and may
/// return Err to abort (the worker passes the cancel check through it).
/// A 416 (range not satisfiable) is treated as "already complete" — callers
/// verify the sha256 afterwards and can force a fresh retry on mismatch.
pub fn download_file(
    url: &str,
    dest: &Path,
    mut on_chunk: impl FnMut(u64, u64) -> Result<()>,
) -> Result<()> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).context("could not create download dir")?;
    }
    let have = std::fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
    let mut request = req(url);
    if have > 0 {
        request = request.set("Range", &format!("bytes={have}-"));
    }
    let resp = request
        .call()
        .with_context(|| format!("GET {url} failed"))?;
    let status = resp.status();

    let (mut file, mut written) = if status == 206 && have > 0 {
        // Partial content: append to what we already have.
        (OpenOptions::new().append(true).open(dest)?, have)
    } else if status == 416 && have > 0 {
        // Range beyond EOF: the local file is as large as the remote one.
        return Ok(());
    } else {
        // 200 (server ignored/omitted Range) or first attempt: start fresh.
        (File::create(dest)?, 0)
    };

    let mut reader = resp.into_reader();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])?;
        written += n as u64;
        on_chunk(written, n as u64)?;
    }
    file.flush()?;
    Ok(())
}
