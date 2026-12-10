//! Update application engine.
//!
//! Layout under the package root:
//! - `<root>\.vp-update\stage\`     — verified downloads before the swap
//! - `<root>\.vp-update\_extract\`  — zip fallback extraction
//! - `<root>\.vp-update\_download\` — the downloaded zip itself
//! - `<root>\.vp-update\pending\`   — files whose swap was deferred to reboot
//! - `<root>\.vp-update\pending-reboot.json`   — deferred file list
//! - `<root>\.vp-update\installed-manifest.json` — manifest of what is installed
//! - `<root>\.vp-bak\`              — backup of every file a swap will replace
//!
//! Guarantees:
//! 1. Nothing in the live tree is touched until every staged file passed its
//!    sha256 check; on any failure the staging area is deleted and the old
//!    install stays exactly as it was.
//! 2. Every target that will be replaced is copied to `.vp-bak` first; a hard
//!    swap failure rolls the already-swapped files back from those copies.
//! 3. Locked targets (e.g. a running `larp.exe`) are retried, then scheduled
//!    with `MoveFileExW(MOVEFILE_DELAY_UNTIL_REBOOT | REPLACE_EXISTING)` and
//!    reported to the user as "reboot required".
//! 4. Protected regions (see `protect.rs`) are never fetched, staged, swapped
//!    or deleted.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::github::{self, Asset, ReleaseInfo};
use crate::jobs::{self, JobPhase, Reporter};
use crate::manifest::{self, Issue, Manifest, PlanMode, UpdatePlan};
use crate::protect;

pub const STAGING_DIR: &str = ".vp-update";
pub const BACKUP_DIR: &str = ".vp-bak";
pub const STAGE_SUB: &str = "stage";
pub const EXTRACT_SUB: &str = "_extract";
pub const DOWNLOAD_SUB: &str = "_download";
pub const PENDING_SUB: &str = "pending";
pub const PENDING_JSON: &str = "pending-reboot.json";
pub const INSTALLED_MANIFEST: &str = "installed-manifest.json";
pub const VERSION_FILE: &str = "version.txt";

/// Outcome of a successful apply (or repair).
#[derive(Clone)]
pub struct ApplyReport {
    /// Files actually swapped into the live tree.
    pub updated: usize,
    /// Files scheduled for replacement at the next reboot (were locked).
    pub deferred: Vec<String>,
}

enum FetchSource {
    Url(String),
    /// Already on disk inside the staging area (zip fallback).
    Staged(PathBuf),
}

struct ApplyItem {
    /// Native relative path inside the package root.
    rel: String,
    sha256: String,
    size: u64,
    src: FetchSource,
}

fn stage_dir(root: &Path) -> PathBuf {
    root.join(STAGING_DIR).join(STAGE_SUB)
}
fn extract_dir(root: &Path) -> PathBuf {
    root.join(STAGING_DIR).join(EXTRACT_SUB)
}
fn download_dir(root: &Path) -> PathBuf {
    root.join(STAGING_DIR).join(DOWNLOAD_SUB)
}
fn pending_dir(root: &Path) -> PathBuf {
    root.join(STAGING_DIR).join(PENDING_SUB)
}
fn backup_dir(root: &Path) -> PathBuf {
    root.join(BACKUP_DIR)
}

// ---------------------------------------------------------------------------
// release inspection → plan
// ---------------------------------------------------------------------------

/// Fetch the release's `manifest.json` asset, if the release has one.
pub fn fetch_manifest(release: &ReleaseInfo, rep: &Reporter) -> Result<Option<Manifest>> {
    let Some(asset) = release
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("manifest.json"))
    else {
        rep.log("release has no manifest.json asset — will use the full-zip fallback");
        return Ok(None);
    };
    rep.log(format!(
        "fetching manifest.json ({})",
        crate::util::fmt_bytes(asset.size)
    ));
    let bytes = github::get_bytes(&asset.browser_download_url, 64 << 20)?;
    let m = manifest::parse_manifest(&bytes)?;
    rep.log(format!("manifest lists {} file(s)", m.files.len()));
    Ok(Some(m))
}

/// Pick the zip to download in fallback mode: an explicitly named archive
/// from the manifest, else a windows FULL zip, else any zip.
pub fn pick_zip(release: &ReleaseInfo, want: Option<&str>) -> Option<Asset> {
    if let Some(w) = want {
        if let Some(a) = release
            .assets
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case(w))
        {
            return Some(a.clone());
        }
    }
    let zips: Vec<&Asset> = release
        .assets
        .iter()
        .filter(|a| a.name.to_ascii_lowercase().ends_with(".zip"))
        .collect();
    zips
        .iter()
        .find(|a| {
            let n = a.name.to_ascii_lowercase();
            n.contains("full") && n.contains("windows")
        })
        .or_else(|| zips.iter().find(|a| a.name.to_ascii_lowercase().contains("full")))
        .or_else(|| zips.first())
        .map(|a| (*a).clone())
}

/// Build the update plan for a fetched release (+ optional manifest).
pub fn build_plan(
    root: &Path,
    release: &ReleaseInfo,
    manifest_opt: Option<&Manifest>,
    rep: &Reporter,
) -> Result<UpdatePlan> {
    let tag = release.tag_name.clone();
    if let Some(m) = manifest_opt {
        if manifest::urls_available(m) {
            return manifest::plan_from_manifest(root, m, &tag, rep);
        }
        let zip = pick_zip(release, m.archive.as_deref()).with_context(|| {
            "manifest.json has no per-file download URLs and the release has no zip asset"
        })?;
        rep.log("manifest has no per-file URLs — zip mode (hash delta after extraction)");
        return Ok(zip_plan(tag, zip, m.files.len()));
    }
    let zip = pick_zip(release, None)
        .context("release has neither a manifest.json nor a zip asset — nothing to install")?;
    Ok(zip_plan(tag, zip, 0))
}

fn zip_plan(tag: String, asset: Asset, manifest_count: usize) -> UpdatePlan {
    let total_bytes = asset.size;
    UpdatePlan {
        tag,
        mode: PlanMode::ZipAsset,
        entries: Vec::new(),
        unchanged: 0,
        protected_skipped: Vec::new(),
        total_bytes,
        zip_asset: Some(asset),
        manifest_count,
    }
}

// ---------------------------------------------------------------------------
// running an update
// ---------------------------------------------------------------------------

/// Download + verify + swap the plan into the live tree, then finalize.
/// On any error the staging/backup areas are cleaned and the old install is
/// left untouched (or rolled back).
pub fn run_update(
    root: &Path,
    release: &ReleaseInfo,
    manifest_opt: Option<&Manifest>,
    plan: &UpdatePlan,
    rep: &Reporter,
) -> Result<ApplyReport> {
    if !root.is_dir() {
        bail!("package root does not exist: {}", root.display());
    }
    fs::create_dir_all(root.join(STAGING_DIR)).context("could not create .vp-update")?;

    let result = run_update_inner(root, release, manifest_opt, plan, rep);
    match &result {
        Ok(report) => {
            if let Err(e) = finalize(root, &plan.tag, manifest_opt, report, rep) {
                rep.log(format!("update applied but finalize failed: {e:#}"));
            }
        }
        Err(_) => {
            // Failed or cancelled: drop staging + backups, keep the old tree.
            let _ = fs::remove_dir_all(backup_dir(root));
            clean_staging(root);
        }
    }
    result
}

fn run_update_inner(
    root: &Path,
    release: &ReleaseInfo,
    manifest_opt: Option<&Manifest>,
    plan: &UpdatePlan,
    rep: &Reporter,
) -> Result<ApplyReport> {
    let items = match plan.mode {
        PlanMode::PerFileUrls => plan
            .entries
            .iter()
            .map(|e| ApplyItem {
                rel: e.rel.clone(),
                sha256: e.sha256.clone(),
                size: e.size,
                src: FetchSource::Url(e.url.clone().unwrap_or_default()),
            })
            .collect::<Vec<_>>(),
        PlanMode::ZipAsset => prepare_from_zip(root, release, manifest_opt, plan, rep)?,
    };
    apply_items(root, &items, rep)
}

/// Targeted repair: re-fetch only the files flagged by `verify_install`.
pub fn run_repair(root: &Path, m: &Manifest, issues: &[Issue], rep: &Reporter) -> Result<ApplyReport> {
    if issues.is_empty() {
        return Ok(ApplyReport {
            updated: 0,
            deferred: Vec::new(),
        });
    }
    let entries = manifest::plan_from_issues(m, issues)?;
    let items: Vec<ApplyItem> = entries
        .into_iter()
        .map(|e| ApplyItem {
            size: e.size,
            sha256: e.sha256,
            rel: e.rel,
            src: FetchSource::Url(e.url.unwrap_or_default()),
        })
        .collect();
    fs::create_dir_all(root.join(STAGING_DIR))?;
    rep.log(format!("repairing {} file(s)", items.len()));
    let result = apply_items(root, &items, rep);
    if result.is_err() {
        let _ = fs::remove_dir_all(backup_dir(root));
        clean_staging(root);
    } else {
        clean_staging(root);
        rep.log("repair complete");
    }
    result
}

// ---------------------------------------------------------------------------
// zip fallback
// ---------------------------------------------------------------------------

fn prepare_from_zip(
    root: &Path,
    release: &ReleaseInfo,
    manifest_opt: Option<&Manifest>,
    plan: &UpdatePlan,
    rep: &Reporter,
) -> Result<Vec<ApplyItem>> {
    let asset = plan.zip_asset.as_ref().context("plan has no zip asset")?;

    // 1. download the archive (resumable)
    let dl_dir = download_dir(root);
    fs::create_dir_all(&dl_dir)?;
    let zip_path = dl_dir.join(&asset.name);
    rep.phase(JobPhase::Downloading, asset.name.as_str());
    rep.set_totals(1, asset.size);
    download_reported(&asset.browser_download_url, &zip_path, asset.size, &asset.name, rep)?;

    // 2. optional sidecar checksum (`<zip>.sha256` asset, as the release
    //    notes convention provides)
    let sidecar_name = format!("{}.sha256", asset.name);
    if let Some(sc) = release
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(&sidecar_name))
    {
        let bytes = github::get_bytes(&sc.browser_download_url, 1 << 20)?;
        let want = String::from_utf8_lossy(&bytes)
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        let got = manifest::sha256_file(&zip_path)?;
        if want.len() == 64 && want != got {
            let _ = fs::remove_file(&zip_path);
            bail!("zip sha256 mismatch (expected {want}, got {got}) — deleted the download, run again");
        }
        rep.log("zip sha256 verified against the .sha256 sidecar asset");
    } else {
        rep.log("no .sha256 sidecar asset — skipping archive checksum");
    }

    // 3. extract (protected entries are never extracted)
    let extract = extract_dir(root);
    rep.phase(JobPhase::Extracting, asset.name.as_str());
    extract_zip(&zip_path, &extract, rep)?;
    let _ = fs::remove_file(&zip_path); // free disk; the delta lives in _extract now

    // Some FULL zips wrap everything in one top-level folder — unwrap it.
    let base = effective_extract_root(&extract);

    // 4. hash delta against the live tree
    rep.phase(JobPhase::Hashing, "zip delta");
    let mut files = Vec::new();
    manifest::walk_files(&base, &mut files);
    files.sort();
    rep.set_totals(files.len(), 0);

    let mut items = Vec::new();
    let mut unchanged = 0usize;
    for (i, path) in files.iter().enumerate() {
        rep.check_cancel()?;
        let rel_path = path.strip_prefix(&base)?;
        let rel_fwd = manifest::to_forward_rel(&rel_path.to_string_lossy());
        let rel = manifest::to_native_rel(&rel_fwd);
        rep.scan_progress(i + 1, files.len(), &rel);

        if protect::is_protected(&rel_fwd) {
            // Defensive: extraction already skips these, but never stage them.
            let _ = fs::remove_file(path);
            continue;
        }
        let extracted_sha = manifest::sha256_file(path)?;
        // When a manifest exists, its hash is the source of truth (it also
        // catches a corrupt zip entry); otherwise trust the extracted bytes.
        let expected = manifest_opt
            .and_then(|m| m.files.get(&rel_fwd))
            .map(|e| e.sha256.to_ascii_lowercase())
            .unwrap_or_else(|| extracted_sha.clone());
        let local = root.join(&rel);
        if local.is_file() {
            let found = manifest::sha256_file(&local)?;
            if found.eq_ignore_ascii_case(&expected) {
                unchanged += 1;
                continue;
            }
        }
        let size = fs::metadata(path)?.len();
        items.push(ApplyItem {
            rel,
            sha256: expected,
            size,
            src: FetchSource::Staged(path.clone()),
        });
    }
    rep.log(format!(
        "zip delta: {} changed, {} unchanged",
        items.len(),
        unchanged
    ));
    Ok(items)
}

/// If extraction produced exactly one top-level directory, treat it as the
/// package root (common `Larp\...` wrapper inside FULL zips).
fn effective_extract_root(extract: &Path) -> PathBuf {
    let Ok(rd) = fs::read_dir(extract) else {
        return extract.to_path_buf();
    };
    let entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    if entries.len() == 1 && entries[0].is_dir() {
        return entries[0].clone();
    }
    extract.to_path_buf()
}

fn extract_zip(zip_path: &Path, dest: &Path, rep: &Reporter) -> Result<usize> {
    let file = fs::File::open(zip_path)
        .with_context(|| format!("could not open {}", zip_path.display()))?;
    let mut archive = zip::ZipArchive::new(file).context("not a valid zip archive")?;
    if dest.exists() {
        let _ = fs::remove_dir_all(dest);
    }
    fs::create_dir_all(dest)?;

    let n = archive.len();
    rep.set_totals(n, 0);
    let mut count = 0usize;
    for i in 0..n {
        if i % 24 == 0 {
            rep.check_cancel()?;
        }
        let mut entry = archive.by_index(i)?;
        // enclosed_name() rejects absolute paths and `..` (zip-slip guard).
        let Some(enclosed) = entry.enclosed_name() else {
            rep.log(format!("skipping unsafe zip entry #{i}"));
            continue;
        };
        let rel_fwd = enclosed.to_string_lossy().replace('\\', "/");
        rep.scan_progress(i + 1, n, &rel_fwd);
        if protect::is_protected(&rel_fwd) {
            continue; // never extract into data\, cache\, logs\, *.ini, saves…
        }
        let out = dest.join(enclosed);
        if entry.is_dir() {
            fs::create_dir_all(&out)?;
            continue;
        }
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut of = fs::File::create(&out)
            .with_context(|| format!("could not create {}", out.display()))?;
        std::io::copy(&mut entry, &mut of)
            .with_context(|| format!("could not extract '{rel_fwd}'"))?;
        count += 1;
    }
    rep.log(format!("extracted {count} file(s) from the zip"));
    Ok(count)
}

// ---------------------------------------------------------------------------
// staging, verification, backup, swap, rollback
// ---------------------------------------------------------------------------

/// Download with progress + cancel + one fresh retry on transport errors.
fn download_reported(
    url: &str,
    dest: &Path,
    size_hint: u64,
    label: &str,
    rep: &Reporter,
) -> Result<()> {
    rep.begin_file(label, size_hint);
    let mut fresh_retry = false;
    loop {
        let result = github::download_file(url, dest, |written, _chunk| {
            rep.file_progress(label, written, size_hint.max(written));
            rep.check_cancel()
        });
        match result {
            Ok(()) => break,
            Err(e) => {
                if jobs::is_cancelled_err(&e) {
                    return Err(e);
                }
                if fresh_retry {
                    return Err(e.context("download failed twice"));
                }
                rep.log(format!("download error ({e:#}) — restarting '{label}' from scratch"));
                let _ = fs::remove_file(dest);
                fresh_retry = true;
            }
        }
    }
    let actual = fs::metadata(dest).map(|m| m.len()).unwrap_or(size_hint);
    rep.end_file(actual);
    Ok(())
}

fn verify_hash_file(path: &Path, want: &str) -> Result<()> {
    let got = manifest::sha256_file(path)?;
    if !got.eq_ignore_ascii_case(want) {
        bail!(
            "sha256 mismatch for {}: expected {want}, got {got}",
            path.display()
        );
    }
    Ok(())
}

fn verify_or_redownload(
    dest: &Path,
    want: &str,
    url: &str,
    size: u64,
    label: &str,
    rep: &Reporter,
) -> Result<()> {
    if verify_hash_file(dest, want).is_ok() {
        return Ok(());
    }
    rep.log(format!("'{label}' failed its hash check — re-downloading from scratch"));
    let _ = fs::remove_file(dest);
    download_reported(url, dest, size, label, rep)?;
    verify_hash_file(dest, want)
        .with_context(|| format!("'{label}' still fails sha256 after a fresh download"))
}

/// The transactional core: fetch → verify → backup → swap, with rollback.
fn apply_items(root: &Path, items: &[ApplyItem], rep: &Reporter) -> Result<ApplyReport> {
    if items.is_empty() {
        rep.log("nothing to apply — the live tree already matches");
        return Ok(ApplyReport {
            updated: 0,
            deferred: Vec::new(),
        });
    }
    let stage = stage_dir(root);
    let backup = backup_dir(root);

    // ---- 1. fetch + verify everything into staging (live tree untouched)
    rep.phase(JobPhase::Downloading, "staging");
    rep.set_totals(items.len(), items.iter().map(|i| i.size).sum());
    for it in items {
        rep.check_cancel()?;
        match &it.src {
            FetchSource::Url(url) => {
                if url.is_empty() {
                    bail!("no download URL for '{}'", it.rel);
                }
                let dest = stage.join(&it.rel);
                download_reported(url, &dest, it.size, &it.rel, rep)?;
                verify_or_redownload(&dest, &it.sha256, url, it.size, &it.rel, rep)?;
            }
            FetchSource::Staged(p) => {
                rep.begin_file(&it.rel, it.size);
                verify_hash_file(p, &it.sha256)
                    .with_context(|| format!("staged '{}' failed sha256 verification", it.rel))?;
                rep.end_file(it.size);
            }
        }
    }
    rep.log(format!(
        "all {} file(s) staged and sha256-verified",
        items.len()
    ));

    // ---- 2. back up every target we are about to replace (.vp-bak)
    rep.phase(JobPhase::Applying, "backup");
    let mut had_old = vec![false; items.len()];
    fs::create_dir_all(&backup)?;
    for (idx, it) in items.iter().enumerate() {
        rep.check_cancel()?;
        let target = root.join(&it.rel);
        if target.is_file() {
            let b = backup.join(&it.rel);
            if let Some(p) = b.parent() {
                fs::create_dir_all(p)?;
            }
            fs::copy(&target, &b)
                .with_context(|| format!("could not back up '{}' to .vp-bak", it.rel))?;
            had_old[idx] = true;
        }
    }

    // ---- 3. swap (rename-over). No cancellation here: once the first file
    //         moved, we either finish or roll back — never half-apply.
    rep.phase(JobPhase::Swapping, "rename-over");
    let mut swapped = 0usize;
    let mut deferred = Vec::new();
    for (idx, it) in items.iter().enumerate() {
        let staged = match &it.src {
            FetchSource::Url(_) => stage.join(&it.rel),
            FetchSource::Staged(p) => p.clone(),
        };
        let target = root.join(&it.rel);
        if let Some(p) = target.parent() {
            fs::create_dir_all(p)?;
        }
        match rename_with_retry(&staged, &target, rep) {
            Ok(()) => swapped += 1,
            Err(e) => {
                // Last resort for locked files (running larp.exe / SDL3.dll):
                // keep the verified copy under .vp-update\pending\ and ask
                // Windows to replace the target at the next reboot.
                let pend = pending_dir(root).join(&it.rel);
                if let Some(p) = pend.parent() {
                    let _ = fs::create_dir_all(p);
                }
                let scheduled = fs::rename(&staged, &pend)
                    .and_then(|()| schedule_reboot_replace(&pend, &target));
                match scheduled {
                    Ok(()) => {
                        rep.log(format!(
                            "'{}' is locked — scheduled for replacement at reboot",
                            it.rel
                        ));
                        deferred.push(it.rel.clone());
                    }
                    Err(e2) => {
                        rollback(root, items, &had_old, swapped, rep);
                        bail!(
                            "swap failed for '{}' ({e}); reboot fallback also failed ({e2}) — rolled back. \
                             Close the game (or run vp-launcher as Administrator) and try again",
                            it.rel
                        );
                    }
                }
            }
        }
        rep.scan_progress(idx + 1, items.len(), &it.rel);
    }

    // ---- 4. success: drop the backups
    let _ = fs::remove_dir_all(&backup);
    Ok(ApplyReport {
        updated: swapped,
        deferred,
    })
}

/// Restore the first `swapped` items from `.vp-bak` after a failed swap.
fn rollback(root: &Path, items: &[ApplyItem], had_old: &[bool], swapped: usize, rep: &Reporter) {
    rep.log(format!(
        "ROLLBACK: restoring {swapped} file(s) from .vp-bak"
    ));
    for idx in (0..swapped).rev() {
        let it = &items[idx];
        let target = root.join(&it.rel);
        if had_old[idx] {
            let b = backup_dir(root).join(&it.rel);
            if let Err(e) = fs::rename(&b, &target) {
                rep.log(format!(
                    "rollback of '{}' failed: {e:#} — restore it manually from .vp-bak",
                    it.rel
                ));
            }
        } else if let Err(e) = fs::remove_file(&target) {
            rep.log(format!("rollback cleanup of '{}' failed: {e}", it.rel));
        }
    }
}

// ---------------------------------------------------------------------------
// Windows rename helpers
// ---------------------------------------------------------------------------

/// ERROR_ACCESS_DENIED (5), ERROR_SHARING_VIOLATION (32),
/// ERROR_LOCK_VIOLATION (33): the classic "file is in use" trio.
fn is_lock_error(e: &std::io::Error) -> bool {
    #[cfg(windows)]
    {
        matches!(e.raw_os_error(), Some(5) | Some(32) | Some(33))
    }
    #[cfg(not(windows))]
    {
        let _ = e;
        false
    }
}

/// rename-over with a short retry window for transient locks (antivirus,
/// a file still being closed, ...).
fn rename_with_retry(src: &Path, dst: &Path, rep: &Reporter) -> std::io::Result<()> {
    let mut last_err = None;
    for attempt in 1..=6u32 {
        match fs::rename(src, dst) {
            Ok(()) => return Ok(()),
            Err(e) => {
                if !is_lock_error(&e) {
                    return Err(e);
                }
                rep.log(format!(
                    "'{}' is in use — retry {attempt}/6",
                    dst.file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_default()
                ));
                last_err = Some(e);
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
        }
    }
    Err(last_err.unwrap_or_else(|| std::io::Error::other("rename failed")))
}

/// Schedule `src → dst` replacement at the next reboot. Needs the source to
/// stay on disk until then (we keep it under `.vp-update\pending\`), and
/// write access to HKLM (Administrator) — without it this errors out and the
/// caller rolls the whole update back.
#[cfg(windows)]
fn schedule_reboot_replace(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_DELAY_UNTIL_REBOOT, MOVEFILE_REPLACE_EXISTING, MoveFileExW,
    };

    fn wide(p: &Path) -> Vec<u16> {
        p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    }
    let s = wide(src);
    let d = wide(dst);
    // windows-sys 0.59: PCWSTR is a plain `*const u16` alias.
    let ok = unsafe {
        MoveFileExW(
            s.as_ptr(),
            d.as_ptr(),
            MOVEFILE_DELAY_UNTIL_REBOOT | MOVEFILE_REPLACE_EXISTING,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
fn schedule_reboot_replace(_src: &Path, _dst: &Path) -> std::io::Result<()> {
    Err(std::io::Error::other(
        "deferred swap is only supported on Windows",
    ))
}

// ---------------------------------------------------------------------------
// finalize + persisted state
// ---------------------------------------------------------------------------

fn finalize(
    root: &Path,
    tag: &str,
    manifest_opt: Option<&Manifest>,
    report: &ApplyReport,
    rep: &Reporter,
) -> Result<()> {
    // Remember what is installed so "Verify install" works offline later.
    if let Some(m) = manifest_opt {
        let p = root.join(STAGING_DIR).join(INSTALLED_MANIFEST);
        if let Ok(json) = serde_json::to_string_pretty(m) {
            let _ = fs::write(&p, json);
        }
    }
    // Pending-reboot marker for the UI banner.
    let pj = root.join(STAGING_DIR).join(PENDING_JSON);
    if report.deferred.is_empty() {
        let _ = fs::remove_file(&pj);
    } else if let Ok(json) = serde_json::to_string_pretty(&report.deferred) {
        let _ = fs::write(&pj, json);
    }
    // Stamp the version (kept even when files are deferred; the UI shows the
    // reboot banner until the pending list is gone).
    fs::write(root.join(VERSION_FILE), format!("{tag}\n"))
        .context("could not write version.txt")?;
    clean_staging(root);
    rep.log(format!(
        "update to {tag} finished: {} file(s) applied{}",
        report.updated,
        if report.deferred.is_empty() {
            String::new()
        } else {
            format!(", {} deferred until reboot", report.deferred.len())
        }
    ));
    Ok(())
}

/// Delete the transient staging subdirs but keep `pending\` (files waiting
/// for a reboot) and `installed-manifest.json`.
fn clean_staging(root: &Path) {
    for sub in [STAGE_SUB, EXTRACT_SUB, DOWNLOAD_SUB] {
        let _ = fs::remove_dir_all(root.join(STAGING_DIR).join(sub));
    }
}

/// Manifest of the currently installed tree (cached during the last apply),
/// used by "Verify install" when no fresh release check happened.
pub fn load_installed_manifest(root: &Path) -> Option<Manifest> {
    let bytes = fs::read(root.join(STAGING_DIR).join(INSTALLED_MANIFEST)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Deferred (reboot-pending) file list, empty when none.
pub fn load_pending_reboot(root: &Path) -> Vec<String> {
    let Ok(bytes) = fs::read(root.join(STAGING_DIR).join(PENDING_JSON)) else {
        return Vec::new();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}
