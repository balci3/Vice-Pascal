//! Protected regions of a Larp package.
//!
//! The updater must NEVER create, overwrite, move or delete anything under
//! these paths — they hold user saves, shader caches, logs and per-user
//! configuration. The UI shows a lock icon for every entry here.

/// Top-level directories that are entirely user-owned.
pub const PROTECTED_DIRS: &[&str] = &["data", "cache", "logs"];

/// Root-level configuration files (user edits survive updates).
pub const PROTECTED_ROOT_FILES: &[&str] = &[
    "options.ini",
    "bindings.ini",
    "controls.ini",
    "game-dir.txt",
];

/// Directory names protected at ANY depth ("saves her neredeyse"): saves and
/// their Xbox-style `storage` sibling normally live under `data\<titleid>\`
/// but users relocate/symlink them, so match on the segment anywhere.
pub const PROTECTED_ANY_SEGMENT: &[&str] = &["saves", "storage"];

/// The updater's own working directories inside the package root.
pub const TOOLING_DIRS: &[&str] = &[".vp-update", ".vp-bak"];

/// Normalize a relative path to forward-slash lowercase form.
pub fn normalize(rel: &str) -> String {
    rel.replace('\\', "/").trim_matches('/').to_ascii_lowercase()
}

/// True when a package-relative path (any separator style) must not be
/// touched. Weird paths (absolute, empty, `..`) are treated as protected.
pub fn is_protected(rel: &str) -> bool {
    let n = normalize(rel);
    if n.is_empty() || n.split('/').any(|s| s == "..") {
        return true;
    }
    // Absolute Windows paths (C:\...) survive normalize() with the drive
    // letter as first segment; refuse anything that is not plainly relative.
    if rel.contains(':') || rel.starts_with('/') || rel.starts_with('\\') {
        return true;
    }
    let segs: Vec<&str> = n.split('/').collect();
    if PROTECTED_DIRS.contains(&segs[0]) {
        return true;
    }
    if segs.len() == 1 && PROTECTED_ROOT_FILES.contains(&segs[0]) {
        return true;
    }
    if TOOLING_DIRS.contains(&segs[0]) {
        return true;
    }
    segs.iter().any(|s| PROTECTED_ANY_SEGMENT.contains(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_regions_are_never_touched() {
        for p in [
            "data",
            "data/7952987A/saves/slot0.sav",
            "DATA\\7952987A\\storage\\blob",
            "cache/pipelines.idx",
            "logs/play.log.err",
            "options.ini",
            "controls.ini",
            "bindings.ini",
            "game-dir.txt",
            "mods/saves/weird-but-protected.dll",
            ".vp-update/stage/bin/larp.exe",
            "..\\evil",
            "C:\\abs\\path",
        ] {
            assert!(is_protected(p), "should be protected: {p}");
        }
    }

    #[test]
    fn normal_package_files_are_updatable() {
        for p in [
            "bin/larp.exe",
            "bin\\SDL3.dll",
            "bin/shader-replace/foo.bin",
            "series-s.cmd",
            "series-x.cmd",
            "configure.cmd",
            "bin/launch.ps1",
            "version.txt",
        ] {
            assert!(!is_protected(p), "should be updatable: {p}");
        }
    }
}
