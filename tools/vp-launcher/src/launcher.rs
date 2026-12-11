//! Launch profiles and child-process plumbing.
//!
//! Profiles come from the package root: `series-s.cmd` / `series-x.cmd` style
//! scripts. When `bin\launch.ps1` exists, the two known series profiles are
//! started through it (`-SeriesS` / `-SeriesX` switches); any other `.cmd` /
//! `.bat` profile is run directly with `cmd /c` (those scripts call
//! launch.ps1 themselves). Child stdout/stderr stream line-by-line into the
//! shared log so the Log tab mirrors the console.

use std::fs;
use std::io::BufRead;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use eframe::egui;

use crate::jobs::{LogLine, LogSource, push_log};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone)]
pub enum ProfileKind {
    /// Start via `powershell -File bin\launch.ps1 <switch>`.
    Ps1Switch { switch: String },
    /// Start via `cmd /c <file>` inside the package root.
    CmdFile { file: String },
}

#[derive(Clone)]
pub struct Profile {
    pub label: String,
    pub kind: ProfileKind,
}

/// Human readable command line for the UI.
pub fn describe(kind: &ProfileKind) -> String {
    match kind {
        ProfileKind::Ps1Switch { switch } => format!("bin\\launch.ps1 {switch}"),
        ProfileKind::CmdFile { file } => format!("cmd /c {file}"),
    }
}

/// Find launch profiles in the package root.
pub fn discover(root: &Path) -> Vec<Profile> {
    let mut out = Vec::new();
    let has_ps1 = root.join("bin").join("launch.ps1").is_file();
    if has_ps1 {
        out.push(Profile {
            label: "Series S".to_string(),
            kind: ProfileKind::Ps1Switch {
                switch: "-SeriesS".to_string(),
            },
        });
        out.push(Profile {
            label: "Series X".to_string(),
            kind: ProfileKind::Ps1Switch {
                switch: "-SeriesX".to_string(),
            },
        });
    }
    if let Ok(rd) = fs::read_dir(root) {
        let mut files: Vec<String> = Vec::new();
        for e in rd.flatten() {
            let p = e.path();
            if !p.is_file() {
                continue;
            }
            let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let lower = name.to_ascii_lowercase();
            if !(lower.ends_with(".cmd") || lower.ends_with(".bat")) {
                continue;
            }
            // configure.cmd is a setup helper, not a play profile.
            if lower == "configure.cmd" || lower == "configure.bat" {
                continue;
            }
            files.push(name.to_string());
        }
        files.sort_by_key(|f| f.to_ascii_lowercase());
        for f in files {
            let stem = f
                .rsplit_once('.')
                .map(|(s, _)| s.to_ascii_lowercase())
                .unwrap_or_default();
            if has_ps1 && (stem == "series-s" || stem == "series-x") {
                continue; // already offered through launch.ps1 switches
            }
            out.push(Profile {
                label: f.clone(),
                kind: ProfileKind::CmdFile { file: f },
            });
        }
    }
    out
}

/// A spawned profile we can watch and stop.
pub struct Spawned {
    pub pid: u32,
    pub exited: Arc<AtomicBool>,
    pub exit_code: Arc<Mutex<Option<i32>>>,
}

/// Spawn a profile with piped output streaming into `log`.
pub fn spawn(
    root: &Path,
    prof: &Profile,
    log: Arc<Mutex<Vec<LogLine>>>,
    ctx: egui::Context,
) -> Result<Spawned> {
    let mut cmd = match &prof.kind {
        ProfileKind::Ps1Switch { switch } => {
            let ps1 = root.join("bin").join("launch.ps1");
            let mut c = Command::new("powershell.exe");
            c.arg("-NoProfile")
                .arg("-ExecutionPolicy")
                .arg("Bypass")
                .arg("-File")
                .arg(&ps1)
                .arg(switch);
            c
        }
        ProfileKind::CmdFile { file } => {
            let mut c = Command::new("cmd.exe");
            c.arg("/C").arg(file);
            c
        }
    };
    cmd.current_dir(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .with_context(|| format!("could not start profile '{}'", prof.label))?;
    let pid = child.id();

    pipe_lines(child.stdout.take(), log.clone(), ctx.clone(), "");
    pipe_lines(child.stderr.take(), log.clone(), ctx.clone(), "[stderr] ");

    let exited = Arc::new(AtomicBool::new(false));
    let exit_code: Arc<Mutex<Option<i32>>> = Arc::new(Mutex::new(None));
    {
        let exited = exited.clone();
        let exit_code = exit_code.clone();
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("vp-game-wait".into())
            .spawn(move || {
                let status = child.wait();
                if let Ok(mut slot) = exit_code.lock() {
                    *slot = status.ok().and_then(|s| s.code());
                }
                exited.store(true, Ordering::SeqCst);
                ctx.request_repaint();
            })
            .context("could not spawn the exit watcher")?;
    }
    Ok(Spawned {
        pid,
        exited,
        exit_code,
    })
}

/// Reader thread: one log line per child output line.
fn pipe_lines<R: std::io::Read + Send + 'static>(
    r: Option<R>,
    log: Arc<Mutex<Vec<LogLine>>>,
    ctx: egui::Context,
    prefix: &'static str,
) {
    let Some(r) = r else { return };
    let _ = std::thread::Builder::new()
        .name("vp-game-out".into())
        .spawn(move || {
            let reader = std::io::BufReader::new(r);
            for line in reader.lines() {
                match line {
                    Ok(l) => {
                        push_log(&log, LogSource::Game, format!("{prefix}{l}"));
                        ctx.request_repaint();
                    }
                    Err(_) => break,
                }
            }
        });
}

/// Kill the whole child tree (powershell → larp.exe ...).
pub fn stop(pid: u32, log: &Arc<Mutex<Vec<LogLine>>>) {
    #[cfg(windows)]
    {
        let mut c = Command::new("taskkill");
        c.args(["/PID", &pid.to_string(), "/T", "/F"]);
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(CREATE_NO_WINDOW);
        }
        match c.status() {
            Ok(s) => push_log(log, LogSource::Launcher, format!("taskkill /T /F pid {pid} -> {s}")),
            Err(e) => push_log(log, LogSource::Launcher, format!("taskkill failed: {e}")),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (pid, log);
    }
}

/// Open a folder in Explorer (best effort).
pub fn open_in_explorer(path: &Path) {
    #[cfg(windows)]
    {
        let _ = Command::new("explorer").arg(path).spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = path;
    }
}
