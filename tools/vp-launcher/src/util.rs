//! Small shared helpers: byte formatting, version comparison, clock, dates.

use std::cmp::Ordering;

/// Human readable byte size, e.g. `1.5 MB`.
pub fn fmt_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

/// Parse a `v1.2.3`-style tag into comparable numeric parts. Non-numeric
/// tails (`-rc1`, `+build`) collapse to 0, which is fine for MVP ordering.
pub fn parse_version(s: &str) -> Vec<u64> {
    let s = s.trim();
    let s = s.strip_prefix('v').or_else(|| s.strip_prefix('V')).unwrap_or(s);
    s.split(['.', '-', '+'])
        .map(|p| {
            p.chars()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
                .parse::<u64>()
                .unwrap_or(0)
        })
        .collect()
}

/// Numeric-aware comparison of two version tags.
pub fn cmp_versions(a: &str, b: &str) -> Ordering {
    let (pa, pb) = (parse_version(a), parse_version(b));
    let n = pa.len().max(pb.len());
    for i in 0..n {
        let (x, y) = (pa.get(i).copied().unwrap_or(0), pb.get(i).copied().unwrap_or(0));
        if x != y {
            return x.cmp(&y);
        }
    }
    Ordering::Equal
}

/// True when `remote` is strictly newer than the local version. An unknown
/// local version (no `version.txt` yet) always counts as "update available".
pub fn is_newer(remote: &str, local: Option<&str>) -> bool {
    match local {
        None => true,
        Some(l) if l.trim().is_empty() => true,
        Some(l) => cmp_versions(remote, l) == Ordering::Greater,
    }
}

/// "HH:MM:SS" wall clock. Windows: local time via GetLocalTime; elsewhere a
/// UTC fallback so the crate still compiles off-Windows.
pub fn clock_hhmmss() -> String {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::SYSTEMTIME;
        use windows_sys::Win32::System::SystemInformation::GetLocalTime;
        unsafe {
            let mut st: SYSTEMTIME = std::mem::zeroed();
            GetLocalTime(&mut st);
            return format!("{:02}:{:02}:{:02}", st.wHour, st.wMinute, st.wSecond);
        }
    }
    #[cfg(not(windows))]
    {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        format!("{:02}:{:02}:{:02}", (secs / 3600) % 24, (secs / 60) % 60, secs % 60)
    }
}

/// GitHub timestamps look like `2026-12-01T12:34:56Z`; show just the date.
pub fn short_date(iso: &str) -> String {
    iso.get(..10).unwrap_or(iso).to_string()
}
