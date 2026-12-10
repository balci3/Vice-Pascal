//! manifest.json handling, sha256 helpers, delta planning and install
//! verification.
//!
//! Expected release asset format:
//! ```json
//! {
//!   "files": { "bin/larp.exe": { "sha256": "…", "size": 123 } },
//!   "url_base": "https://…/files",   // optional: url_base + "/" + relpath
//!   "archive": "larp-FULL.zip",      // optional: zip asset used when the
//!                                    // manifest carries no per-file URLs
//!   "version": "v1.2.3"              // optional
//! }
//! ```
//! Each file entry may also carry its own `"url"` which wins over `url_base`.
//! When neither exists the updater falls back to downloading the full zip and
//! still applies only the changed files (hash delta after extraction).

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::github::Asset;
use crate::jobs::{JobPhase, Reporter};
use crate::protect;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct FileEntry {
    pub sha256: String,
    #[serde(default)]
    pub size: u64,
    /// Optional direct download URL for this single file.
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Manifest {
    pub files: BTreeMap<String, FileEntry>,
    /// Optional prefix; the per-file URL becomes `url_base/<relpath>`.
    #[serde(default)]
    pub url_base: Option<String>,
    /// Optional zip asset name used when there are no per-file URLs.
    #[serde(default)]
    pub archive: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
}

/// How the updater will fetch the changed files.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PlanMode {
    /// True per-file delta: every changed file downloaded individually.
    PerFileUrls,
    /// The whole zip is downloaded once; the delta is applied after
    /// extraction (only changed files are swapped into the live tree).
    ZipAsset,
}

#[derive(Clone)]
pub struct PlanEntry {
    /// Native (backslash) relative path inside the package root.
    pub rel: String,
    pub sha256: String,
    pub size: u64,
    pub url: Option<String>,
}

#[derive(Clone)]
pub struct UpdatePlan {
    pub tag: String,
    pub mode: PlanMode,
    /// Changed/new files to fetch. Empty in ZipAsset mode (known only after
    /// extraction) and empty in PerFileUrls mode when nothing changed.
    pub entries: Vec<PlanEntry>,
    pub unchanged: usize,
    pub protected_skipped: Vec<String>,
    pub total_bytes: u64,
    pub zip_asset: Option<Asset>,
    /// Number of files listed by the manifest (0 when there is none).
    pub manifest_count: usize,
}

#[derive(Clone)]
pub enum IssueKind {
    Missing,
    Corrupt { expected: String, found: String },
}

#[derive(Clone)]
pub struct Issue {
    pub rel: String,
    pub kind: IssueKind,
    pub size: u64,
}

// ---------------------------------------------------------------------------
// hashing
// ---------------------------------------------------------------------------

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

pub fn sha256_reader(mut r: impl Read) -> Result<String> {
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 1 << 20];
    loop {
        let n = r.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex(&hasher.finalize()))
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let f = File::open(path).with_context(|| format!("could not open {}", path.display()))?;
    sha256_reader(f)
}

// ---------------------------------------------------------------------------
// path helpers (manifest keys are forward-slash, the live tree is Windows)
// ---------------------------------------------------------------------------

pub fn to_native_rel(rel: &str) -> String {
    rel.replace('/', "\\")
}

pub fn to_forward_rel(rel: &str) -> String {
    rel.replace('\\', "/")
}

/// Resolve the download URL for a manifest entry: per-file `url` wins, else
/// `url_base/<relpath>`, else None.
pub fn resolve_url(m: &Manifest, rel_forward: &str) -> Option<String> {
    if let Some(e) = m.files.get(rel_forward) {
        if let Some(u) = &e.url {
            return Some(u.clone());
        }
    }
    m.url_base
        .as_ref()
        .map(|b| format!("{}/{}", b.trim_end_matches('/'), to_forward_rel(rel_forward)))
}

/// True when every manifest entry can be turned into a download URL, i.e.
/// true per-file delta mode is possible.
pub fn urls_available(m: &Manifest) -> bool {
    if m.files.is_empty() {
        return false;
    }
    m.url_base.is_some() || m.files.values().all(|e| e.url.is_some())
}

// ---------------------------------------------------------------------------
// delta planning + verification
// ---------------------------------------------------------------------------

/// Compare the live tree against the manifest and produce the download plan.
/// Hashes every existing local file listed by the manifest (skipping the
/// protected regions, which are never touched even when they differ).
pub fn plan_from_manifest(
    root: &Path,
    m: &Manifest,
    tag: &str,
    rep: &Reporter,
) -> Result<UpdatePlan> {
    rep.phase(JobPhase::Hashing, "manifest delta");
    let keys: Vec<&String> = m.files.keys().collect();
    rep.set_totals(keys.len(), 0);

    let mut entries = Vec::new();
    let mut unchanged = 0usize;
    let mut protected_skipped = Vec::new();

    for (i, rel_raw) in keys.iter().enumerate() {
        rep.check_cancel()?;
        rep.scan_progress(i + 1, keys.len(), rel_raw);
        let entry = &m.files[*rel_raw];
        let rel = to_native_rel(rel_raw);

        if protect::is_protected(rel_raw) {
            protected_skipped.push(rel);
            continue;
        }
        let local = root.join(&rel);
        if local.is_file() {
            let found = sha256_file(&local)?;
            if found.eq_ignore_ascii_case(&entry.sha256) {
                unchanged += 1;
                continue;
            }
        }
        let url = resolve_url(m, rel_raw)
            .with_context(|| format!("manifest entry '{rel_raw}' has no download URL"))?;
        entries.push(PlanEntry {
            rel,
            sha256: entry.sha256.to_ascii_lowercase(),
            size: entry.size,
            url: Some(url),
        });
    }

    let total_bytes = entries.iter().map(|e| e.size).sum();
    rep.log(format!(
        "delta: {} changed, {} unchanged, {} protected skipped",
        entries.len(),
        unchanged,
        protected_skipped.len()
    ));
    Ok(UpdatePlan {
        tag: tag.to_string(),
        mode: PlanMode::PerFileUrls,
        entries,
        unchanged,
        protected_skipped,
        total_bytes,
        zip_asset: None,
        manifest_count: m.files.len(),
    })
}

/// Full hash scan of the live tree against a manifest; lists broken/missing
/// files. Protected regions are skipped (they are not distributable files).
pub fn verify_install(root: &Path, m: &Manifest, rep: &Reporter) -> Result<Vec<Issue>> {
    rep.phase(JobPhase::Verifying, "sha256 scan");
    let keys: Vec<&String> = m.files.keys().collect();
    rep.set_totals(keys.len(), 0);

    let mut issues = Vec::new();
    for (i, rel_raw) in keys.iter().enumerate() {
        rep.check_cancel()?;
        rep.scan_progress(i + 1, keys.len(), rel_raw);
        if protect::is_protected(rel_raw) {
            continue;
        }
        let entry = &m.files[*rel_raw];
        let rel = to_native_rel(rel_raw);
        let local = root.join(&rel);
        if !local.is_file() {
            issues.push(Issue {
                rel,
                kind: IssueKind::Missing,
                size: entry.size,
            });
            continue;
        }
        let found = sha256_file(&local)?;
        if !found.eq_ignore_ascii_case(&entry.sha256) {
            issues.push(Issue {
                rel,
                kind: IssueKind::Corrupt {
                    expected: entry.sha256.to_ascii_lowercase(),
                    found,
                },
                size: entry.size,
            });
        }
    }
    rep.log(format!("verify done: {} issue(s)", issues.len()));
    Ok(issues)
}

/// Turn verify issues back into download entries for a targeted repair.
/// Fails when an affected file has no resolvable URL (caller then falls back
/// to a full update).
pub fn plan_from_issues(m: &Manifest, issues: &[Issue]) -> Result<Vec<PlanEntry>> {
    issues
        .iter()
        .map(|iss| {
            let rel_fwd = to_forward_rel(&iss.rel);
            let e = m
                .files
                .get(&rel_fwd)
                .with_context(|| format!("'{}' is not listed in the manifest", rel_fwd))?;
            let url = resolve_url(m, &rel_fwd)
                .with_context(|| format!("'{}' has no download URL in the manifest", rel_fwd))?;
            Ok(PlanEntry {
                rel: iss.rel.clone(),
                sha256: e.sha256.to_ascii_lowercase(),
                size: e.size,
                url: Some(url),
            })
        })
        .collect()
}

/// Parse manifest bytes with a sanity cap on file count.
pub fn parse_manifest(bytes: &[u8]) -> Result<Manifest> {
    if bytes.len() > 64 << 20 {
        bail!("manifest.json is absurdly large");
    }
    let m: Manifest = serde_json::from_slice(bytes).context("manifest.json is not valid JSON")?;
    if m.files.len() > 1_000_000 {
        bail!("manifest.json lists too many files");
    }
    Ok(m)
}

/// Recursive file listing (std-only walkdir).
pub fn walk_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk_files(&p, out);
        } else if p.is_file() {
            out.push(p);
        }
    }
}
