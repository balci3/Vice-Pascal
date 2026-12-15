use anyhow::{Context, Result, bail};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::mpsc::Sender;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use zip::ZipArchive;

use super::config::LauncherPaths;

pub const GITHUB_LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/balci3/Vice-Pascal/releases/latest";

const ALLOWED_DOMAINS: &[&str] = &[
    "https://api.github.com/",
    "https://github.com/",
    "https://objects.githubusercontent.com/",
];

#[derive(Debug, Clone, Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
    size: u64,
}

#[derive(Debug, Clone, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    body: Option<String>,
    published_at: Option<String>,
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct ReleaseInfo {
    pub tag_name: String,
    pub notes: String,
    pub published_at: String,
    pub zip_url: String,
    pub zip_name: String,
    pub zip_size: u64,
    pub sha256_url: Option<String>,
}

#[derive(Debug, Clone)]
pub enum UpdateEvent {
    CheckDone(Result<ReleaseInfo, String>),
    Progress {
        stage: String,
        fraction: f32,
    },
    Finished(Result<String, String>),
}

pub fn is_allowed_github_url(url: &str) -> bool {
    ALLOWED_DOMAINS.iter().any(|prefix| url.starts_with(prefix))
}

pub fn is_process_running(target_names: &[&str]) -> bool {
    let snapshot = match unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) } {
        Ok(h) => h,
        Err(_) => return false,
    };

    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };

    let mut found = false;
    if unsafe { Process32FirstW(snapshot, &mut entry) }.is_ok() {
        loop {
            let exe = String::from_utf16_lossy(&entry.szExeFile)
                .trim_end_matches('\0')
                .to_ascii_lowercase();
            if target_names
                .iter()
                .any(|t| exe == t.to_ascii_lowercase())
            {
                found = true;
                break;
            }
            if unsafe { Process32NextW(snapshot, &mut entry) }.is_err() {
                break;
            }
        }
    }

    unsafe {
        let _ = CloseHandle(snapshot);
    }
    found
}

fn build_http_client() -> Result<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .user_agent("Vice-Pascal-Launcher/0.1")
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            let url = attempt.url().as_str();
            if is_allowed_github_url(url) && attempt.previous().len() < 5 {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .context("HTTP istemcisi başlatılamadı")
}

pub fn fetch_latest_release() -> Result<ReleaseInfo> {
    if !is_allowed_github_url(GITHUB_LATEST_RELEASE_API) {
        bail!("İzin verilmeyen API adresi");
    }

    let client = build_http_client()?;
    let release: GitHubRelease = client
        .get(GITHUB_LATEST_RELEASE_API)
        .header("Accept", "application/vnd.github+json")
        .send()
        .context("GitHub sürüm API'sine bağlanılamadı")?
        .error_for_status()
        .context("GitHub API hata döndürdü")?
        .json()
        .context("GitHub sürüm yanıtı ayrıştırılamadı")?;

    let zip_asset = release
        .assets
        .iter()
        .find(|a| a.name.to_ascii_lowercase().ends_with(".zip"))
        .context("Sürümde .zip arşivi bulunamadı")?;

    if !is_allowed_github_url(&zip_asset.browser_download_url) {
        bail!("ZIP indirme bağlantısı izinli GitHub alan adları dışında");
    }

    let sha256_url = release
        .assets
        .iter()
        .find(|a| {
            let lower = a.name.to_ascii_lowercase();
            lower.ends_with(".sha256") || lower == "sha256sums.txt"
        })
        .filter(|a| is_allowed_github_url(&a.browser_download_url))
        .map(|a| a.browser_download_url.clone());

    Ok(ReleaseInfo {
        tag_name: release.tag_name,
        notes: release.body.unwrap_or_default(),
        published_at: release.published_at.unwrap_or_default(),
        zip_url: zip_asset.browser_download_url.clone(),
        zip_name: zip_asset.name.clone(),
        zip_size: zip_asset.size,
        sha256_url,
    })
}

pub fn run_update(release: ReleaseInfo, paths: LauncherPaths, tx: Sender<UpdateEvent>) {
    let result = perform_update(&release, &paths, &tx);
    let _ = tx.send(UpdateEvent::Finished(
        result.map_err(|e| format!("{e:#}")),
    ));
}

fn perform_update(
    release: &ReleaseInfo,
    paths: &LauncherPaths,
    tx: &Sender<UpdateEvent>,
) -> Result<String> {
    if is_process_running(&["larp.exe", "larp-opt.exe"]) {
        bail!("Oyun (larp.exe) şu anda çalışıyor. Güncelleme yapmadan önce oyunu kapatın.");
    }

    if !is_allowed_github_url(&release.zip_url) {
        bail!("İzin verilmeyen indirme adresi.");
    }

    let temp_dir = std::env::temp_dir().join("vice-pascal-updater");
    if temp_dir.exists() {
        let _ = fs::remove_dir_all(&temp_dir);
    }
    fs::create_dir_all(&temp_dir).context("Geçici klasör oluşturulamadı")?;
    let zip_path = temp_dir.join("release.zip");

    let client = build_http_client()?;

    let _ = tx.send(UpdateEvent::Progress {
        stage: format!("{} indiriliyor...", release.zip_name),
        fraction: 0.05,
    });

    let mut resp = client
        .get(&release.zip_url)
        .send()
        .context("Güncelleme arşivi indirilemedi")?
        .error_for_status()
        .context("İndirme sunucusu hata döndürdü")?;

    let total_size = resp.content_length().or(Some(release.zip_size));
    let mut out_file = File::create(&zip_path).context("Geçici ZIP dosyası oluşturulamadı")?;
    let mut buf = [0u8; 64 * 1024];
    let mut downloaded: u64 = 0;

    loop {
        let read_bytes = resp.read(&mut buf).context("İndirme sırasında okuma hatası")?;
        if read_bytes == 0 {
            break;
        }
        out_file.write_all(&buf[..read_bytes])?;
        downloaded += read_bytes as u64;
        if let Some(total) = total_size.filter(|&t| t > 0) {
            let frac = (downloaded as f32 / total as f32).clamp(0.0, 1.0) * 0.65;
            let _ = tx.send(UpdateEvent::Progress {
                stage: format!(
                    "İndiriliyor: {:.1} / {:.1} MB",
                    downloaded as f64 / (1024.0 * 1024.0),
                    total as f64 / (1024.0 * 1024.0)
                ),
                fraction: frac,
            });
        }
    }
    out_file.flush()?;
    drop(out_file);

    if let Some(sha_url) = &release.sha256_url {
        let _ = tx.send(UpdateEvent::Progress {
            stage: "SHA-256 bütünlüğü doğrulanıyor...".into(),
            fraction: 0.70,
        });
        if let Ok(sha_resp) = client.get(sha_url).send().and_then(|r| r.error_for_status())
            && let Ok(sha_text) = sha_resp.text()
                && let Some(expected) = parse_sha256_text(&sha_text, &release.zip_name) {
                    verify_sha256(&zip_path, &expected)?;
                }
    }

    let _ = tx.send(UpdateEvent::Progress {
        stage: "Arşiv kontrol ediliyor ve çıkarılıyor...".into(),
        fraction: 0.75,
    });

    let stage_dir = temp_dir.join("staged");
    fs::create_dir_all(&stage_dir)?;
    extract_allowed_files(&zip_path, &stage_dir, tx)?;

    let _ = tx.send(UpdateEvent::Progress {
        stage: "Dosyalar uygulanıyor...".into(),
        fraction: 0.92,
    });

    apply_staged_files(&stage_dir, &paths.root_dir)?;
    fs::write(paths.root_dir.join("version.txt"), format!("{}\n", release.tag_name))
        .context("version.txt güncellenemedi")?;

    let _ = fs::remove_dir_all(&temp_dir);

    let _ = tx.send(UpdateEvent::Progress {
        stage: "Tamamlandı!".into(),
        fraction: 1.0,
    });

    Ok(release.tag_name.clone())
}

fn parse_sha256_text(text: &str, zip_name: &str) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hash = parts.next()?;
        if hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
            if let Some(file) = parts.next() {
                let clean = file.trim_start_matches('*');
                if clean == zip_name || clean.ends_with(zip_name) {
                    return Some(hash.to_ascii_lowercase());
                }
            } else {
                return Some(hash.to_ascii_lowercase());
            }
        }
    }
    None
}

pub fn verify_sha256(path: &Path, expected_hex: &str) -> Result<()> {
    let mut file = File::open(path).context("SHA-256 doğrulaması için dosya açılamadı")?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let actual = hex::encode(hasher.finalize());
    if !actual.eq_ignore_ascii_case(expected_hex.trim()) {
        bail!("SHA-256 doğrulaması başarısız! Beklenen: {expected_hex}, Bulunan: {actual}");
    }
    Ok(())
}

/// Detects whether all entries share a single top-level directory (e.g. `Vice-Pascal-2.13.1/`).
pub fn detect_single_root_prefix(entry_names: &[String]) -> Option<String> {
    let mut root_candidate: Option<String> = None;

    for raw in entry_names {
        let norm = raw.replace('\\', "/");
        let is_dir = norm.ends_with('/');
        let trimmed = norm.trim_matches('/');
        if trimmed.is_empty() {
            continue;
        }
        let first = match trimmed.split_once('/') {
            Some((first, _)) => first,
            None if is_dir => trimmed,
            // A file sits directly at the archive root -> no single wrapper directory.
            None => return None,
        };
        match &root_candidate {
            None => root_candidate = Some(first.to_string()),
            Some(prev) if prev != first => return None,
            _ => {}
        }
    }

    root_candidate.map(|r| format!("{r}/"))
}

pub fn is_safe_archive_path(raw: &str) -> bool {
    if raw.is_empty() || raw.contains('\0') {
        return false;
    }
    let normalized = raw.replace('\\', "/");
    if normalized.starts_with('/') {
        return false;
    }
    // Reject Windows drive letters like C:...
    if normalized.as_bytes().get(1) == Some(&b':') {
        return false;
    }
    for segment in normalized.split('/') {
        if segment == ".." {
            return false;
        }
    }
    true
}

pub fn is_allowed_update_path(rel_path: &str) -> bool {
    let norm = rel_path.replace('\\', "/");
    let clean = norm.trim_start_matches("./").trim_end_matches('/');
    if clean.is_empty() {
        return false;
    }

    // Never overwrite user data
    let protected = ["cache", "data", "logs", "options.ini", "controls.ini", "bindings.ini"];
    for p in protected {
        if clean.eq_ignore_ascii_case(p)
            || clean
                .to_ascii_lowercase()
                .starts_with(&format!("{}/", p.to_ascii_lowercase()))
        {
            return false;
        }
    }

    if clean.to_ascii_lowercase().starts_with("bin/") {
        return true;
    }

    // Root-level .cmd and specific .txt files
    if !clean.contains('/') {
        let lower = clean.to_ascii_lowercase();
        if lower.ends_with(".cmd")
            || lower == "readme.txt"
            || lower == "build.txt"
            || lower == "version.txt"
        {
            return true;
        }
    }

    false
}

fn extract_allowed_files(zip_path: &Path, stage_dir: &Path, tx: &Sender<UpdateEvent>) -> Result<()> {
    let file = File::open(zip_path).context("ZIP arşivi açılamadı")?;
    let mut archive = ZipArchive::new(file).context("Geçersiz ZIP arşivi")?;

    let mut names = Vec::with_capacity(archive.len());
    for i in 0..archive.len() {
        let entry = archive.by_index(i)?;
        let raw_name = entry.name().to_string();
        if !is_safe_archive_path(&raw_name) {
            bail!("Güvensiz arşiv yolu tespit edildi (Zip Slip): {raw_name}");
        }
        names.push(raw_name);
    }

    let root_prefix = detect_single_root_prefix(&names);
    let total = archive.len().max(1);

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        if entry.is_dir() {
            continue;
        }

        let norm = entry.name().replace('\\', "/");
        let rel = match &root_prefix {
            Some(prefix) => norm.strip_prefix(prefix).unwrap_or(&norm),
            None => &norm,
        };

        if !is_allowed_update_path(rel) {
            continue;
        }

        let out_path = stage_dir.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = File::create(&out_path)?;
        std::io::copy(&mut entry, &mut out)?;

        if i % 5 == 0 {
            let frac = 0.75 + (i as f32 / total as f32) * 0.15;
            let _ = tx.send(UpdateEvent::Progress {
                stage: format!("Çıkarılıyor ({}/{total})...", i + 1),
                fraction: frac,
            });
        }
    }

    Ok(())
}

fn apply_staged_files(stage_dir: &Path, target_root: &Path) -> Result<()> {
    copy_dir_recursive(stage_dir, target_root)
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let target_path = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_recursive(&entry.path(), &target_path)?;
        } else if file_type.is_file() {
            // Avoid overwriting the running launcher executable itself if named vice-launcher.exe
            if let Ok(current) = std::env::current_exe()
                && current == target_path {
                    continue;
                }
            let tmp_dst = target_path.with_extension("tmp_upd");
            fs::copy(entry.path(), &tmp_dst)?;
            if target_path.exists() {
                let _ = fs::remove_file(&target_path);
            }
            fs::rename(&tmp_dst, &target_path)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_single_root_folder_and_rootless_archives() {
        let wrapped = vec![
            "Vice-Pascal-2.13.1/".into(),
            "Vice-Pascal-2.13.1/bin/larp.exe".into(),
            "Vice-Pascal-2.13.1/PLAY.cmd".into(),
        ];
        assert_eq!(
            detect_single_root_prefix(&wrapped),
            Some("Vice-Pascal-2.13.1/".into())
        );

        let rootless = vec!["bin/larp.exe".into(), "PLAY.cmd".into()];
        assert_eq!(detect_single_root_prefix(&rootless), None);

        let multi_root = vec!["bin/larp.exe".into(), "docs/README.md".into()];
        assert_eq!(detect_single_root_prefix(&multi_root), None);
    }

    #[test]
    fn blocks_zip_slip_paths() {
        assert!(!is_safe_archive_path("../evil.dll"));
        assert!(!is_safe_archive_path("bin/../../evil.exe"));
        assert!(!is_safe_archive_path("/etc/passwd"));
        assert!(!is_safe_archive_path("C:\\Windows\\System32\\cmd.exe"));
        assert!(is_safe_archive_path("bin/D3D12/D3D12Core.dll"));
    }

    #[test]
    fn allowlist_protects_user_data() {
        assert!(is_allowed_update_path("bin/larp.exe"));
        assert!(is_allowed_update_path("bin/D3D12/D3D12Core.dll"));
        assert!(is_allowed_update_path("PLAY.cmd"));
        assert!(is_allowed_update_path("README.txt"));
        assert!(is_allowed_update_path("BUILD.txt"));

        assert!(!is_allowed_update_path("cache/shaders.bin"));
        assert!(!is_allowed_update_path("data/7952987A/storage/save.dat"));
        assert!(!is_allowed_update_path("options.ini"));
        assert!(!is_allowed_update_path("controls.ini"));
        assert!(!is_allowed_update_path("bindings.ini"));
        assert!(!is_allowed_update_path("logs/play.log"));
    }

    #[test]
    fn github_domain_whitelist() {
        assert!(is_allowed_github_url(GITHUB_LATEST_RELEASE_API));
        assert!(is_allowed_github_url("https://github.com/balci3/Vice-Pascal/releases/download/v2.13.1/vp.zip"));
        assert!(is_allowed_github_url("https://objects.githubusercontent.com/github-production-release-asset/123"));
        assert!(!is_allowed_github_url("https://evil.example.com/vp.zip"));
        assert!(!is_allowed_github_url("http://github.com/balci3/Vice-Pascal"));
    }
}
