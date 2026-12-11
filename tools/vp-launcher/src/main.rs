// Vice Pascal launcher — Windows updater + starter GUI for the Larp package
// (a GTA-VI-like D3D12 compatibility layer).
//
// This is a standalone MVP crate under tools/vp-launcher (see Cargo.toml:
// empty [workspace] table, NOT a member of the parent larp workspace).
// UI strings are TR/EN (i18n.rs); code comments are English (repo language).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod github;
mod i18n;
mod jobs;
mod launcher;
mod manifest;
mod protect;
mod settings;
mod ui;
mod updater;
mod util;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use eframe::egui;

use crate::github::ReleaseInfo;
use crate::i18n::{Text, text_for};
use crate::jobs::{Job, JobOutcome, JobPhase, LogLine, LogSource, push_log};
use crate::manifest::{Issue, Manifest, PlanMode, UpdatePlan};
use crate::settings::{Channel, Settings};
use crate::updater::ApplyReport;

/// Left-panel navigation target.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Status,
    Update,
    Launch,
    Log,
    Settings,
}

/// A spawned game child we can watch (exit flag) and stop (pid).
pub struct RunningGame {
    pub pid: u32,
    pub label: String,
    pub exited: Arc<AtomicBool>,
    pub exit_code: Arc<Mutex<Option<i32>>>,
}

pub struct VpApp {
    pub t: &'static Text,
    pub settings: Settings,
    pub page: Page,
    /// Red error banner (None = hidden).
    pub err: Option<String>,
    /// Green info banner.
    pub info: Option<String>,

    pub job: Job,
    pub log: Arc<Mutex<Vec<LogLine>>>,
    pub log_autoscroll: bool,
    /// The startup auto-check reports failures to the log only, not a banner.
    pub silent_check: bool,

    // Last release check results
    pub release: Option<ReleaseInfo>,
    pub manifest: Option<Manifest>,
    pub plan: Option<UpdatePlan>,
    pub report: Option<ApplyReport>,
    pub verify: Option<Vec<Issue>>,
    /// Manifest cached from the last successful apply (offline verification).
    pub installed_manifest: Option<Manifest>,

    // Local package info
    pub local_version: Option<String>,
    pub pending_reboot: Vec<String>,
    pub profiles: Vec<launcher::Profile>,
    pub selected_profile: usize,
    pub game: Option<RunningGame>,

    // Settings edit buffers (committed on Save / browse / combo change)
    pub root_edit: String,
    pub repo_edit: String,
    pub first_frame: bool,
}

impl VpApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        // Dark theme with a touch of Vice pink for selection.
        let mut visuals = egui::Visuals::dark();
        visuals.selection.bg_fill = egui::Color32::from_rgb(216, 70, 150);
        visuals.selection.stroke = egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(255, 92, 176));
        cc.egui_ctx.set_visuals(visuals);
        cc.egui_ctx.style_mut(|s| {
            s.spacing.item_spacing = egui::vec2(8.0, 6.0);
            s.spacing.button_padding = egui::vec2(10.0, 5.0);
        });

        let settings = Settings::load();
        let log: Arc<Mutex<Vec<LogLine>>> = Arc::new(Mutex::new(Vec::new()));
        push_log(
            &log,
            LogSource::System,
            format!("vp-launcher {} started", env!("CARGO_PKG_VERSION")),
        );

        let mut app = Self {
            t: text_for(settings.lang),
            root_edit: settings.install_root.clone(),
            repo_edit: settings.repo.clone(),
            settings,
            page: Page::Status,
            err: None,
            info: None,
            job: Job::new(),
            log,
            log_autoscroll: true,
            silent_check: false,
            release: None,
            manifest: None,
            plan: None,
            report: None,
            verify: None,
            installed_manifest: None,
            local_version: None,
            pending_reboot: Vec::new(),
            profiles: Vec::new(),
            selected_profile: 0,
            game: None,
            first_frame: true,
        };
        app.refresh_root_info();
        app
    }

    /// Package root as a PathBuf (None when unset).
    pub fn root(&self) -> Option<PathBuf> {
        let s = self.settings.install_root.trim();
        if s.is_empty() {
            return None;
        }
        Some(PathBuf::from(s))
    }

    /// Manifest to verify against: the freshly checked release manifest, or
    /// the one cached during the last apply.
    pub fn verify_manifest(&self) -> Option<Manifest> {
        if let Some(m) = &self.manifest {
            return Some(m.clone());
        }
        self.installed_manifest.clone()
    }

    /// Re-read everything that lives in the package root.
    pub fn refresh_root_info(&mut self) {
        self.local_version = None;
        self.profiles.clear();
        self.pending_reboot.clear();
        self.installed_manifest = None;
        self.selected_profile = 0;
        let Some(root) = self.root() else {
            return;
        };
        self.local_version = std::fs::read_to_string(root.join(updater::VERSION_FILE))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        self.profiles = launcher::discover(&root);
        self.pending_reboot = updater::load_pending_reboot(&root);
        self.installed_manifest = updater::load_installed_manifest(&root);
    }

    // -----------------------------------------------------------------------
    // polling
    // -----------------------------------------------------------------------

    /// Consume a finished job's outcome into app state.
    fn poll_job(&mut self) {
        match self.job.take_outcome() {
            JobOutcome::None => {}
            JobOutcome::Checked {
                release,
                manifest,
                plan,
            } => {
                let up_to_date = plan.entries.is_empty() && plan.mode == PlanMode::PerFileUrls;
                let changed = plan.entries.len();
                let bytes = plan.total_bytes;
                let tag = release.tag_name.clone();
                push_log(
                    &self.log,
                    LogSource::System,
                    format!("checked {tag}: {changed} file(s) to download, {}", util::fmt_bytes(bytes)),
                );
                self.release = Some(*release);
                self.manifest = manifest.map(|m| *m);
                self.plan = Some(*plan);
                self.report = None;
                self.verify = None;
                self.info = Some(if up_to_date {
                    format!("{} ({tag})", self.t.status_up_to_date)
                } else if matches!(self.plan.as_ref().map(|p| p.mode), Some(PlanMode::ZipAsset)) {
                    format!("{}: {tag} — {}", self.t.status_newer, self.t.update_mode_zip)
                } else {
                    format!(
                        "{}: {tag} — {changed} {} ({})",
                        self.t.status_newer,
                        self.t.files_word,
                        util::fmt_bytes(bytes)
                    )
                });
            }
            JobOutcome::Applied(report) => {
                let updated = report.updated;
                let deferred = report.deferred.clone();
                self.report = Some(*report);
                self.plan = None;
                self.refresh_root_info();
                self.info = Some(format!("{} — {updated} {}", self.t.update_done, self.t.files_word));
                if !deferred.is_empty() {
                    self.err = Some(format!(
                        "{}: {}",
                        self.t.update_reboot_needed,
                        deferred.join(", ")
                    ));
                }
            }
            JobOutcome::Verified(issues) => {
                let n = issues.len();
                self.info = Some(if n == 0 {
                    self.t.update_verify_ok.to_string()
                } else {
                    format!("{} {n}", self.t.update_verify_issues)
                });
                self.verify = Some(issues);
            }
            JobOutcome::Failed(msg) => {
                if self.silent_check {
                    push_log(&self.log, LogSource::System, format!("auto-check failed: {msg}"));
                } else {
                    self.err = Some(msg);
                }
            }
            JobOutcome::Cancelled => {
                self.info = Some(self.t.cancelled.to_string());
            }
        }
        self.silent_check = false;
    }

    /// Notice when the spawned game exits.
    fn poll_game(&mut self) {
        let Some(g) = &self.game else { return };
        if !g.exited.load(Ordering::SeqCst) {
            return;
        }
        let code = g.exit_code.lock().ok().and_then(|c| *c);
        let code_txt = match code {
            Some(0) => "0 (OK)".to_string(),
            Some(c) => format!("{c} (0x{:08X})", c as u32),
            None => self.t.unknown.to_string(),
        };
        push_log(
            &self.log,
            LogSource::Launcher,
            format!("{} '{}' — {} {code_txt}", self.t.launch_exited, g.label, self.t.launch_exit_code),
        );
        self.game = None;
    }

    // -----------------------------------------------------------------------
    // job starters
    // -----------------------------------------------------------------------

    /// Wrap a worker body result into a JobOutcome (cancel vs. failure).
    fn finish(r: anyhow::Result<JobOutcome>, rep: &jobs::Reporter) -> JobOutcome {
        match r {
            Ok(o) => o,
            Err(e) => {
                if jobs::is_cancelled_err(&e) {
                    rep.log("cancelled by user");
                    JobOutcome::Cancelled
                } else {
                    rep.log(format!("ERROR: {e:#}"));
                    JobOutcome::Failed(format!("{e:#}"))
                }
            }
        }
    }

    /// Check GitHub for the channel's release, fetch manifest.json and build
    /// the delta plan (hashing the local tree).
    pub fn start_check(&mut self, ctx: &egui::Context, silent: bool) {
        if self.job.busy() {
            return;
        }
        let Some(root) = self.root() else {
            if !silent {
                self.err = Some(self.t.err_no_root.to_string());
            }
            return;
        };
        if !self.settings.repo_valid() {
            self.err = Some(self.t.set_repo_invalid.to_string());
            return;
        }
        let repo = self.settings.repo.trim().to_string();
        let nightly = self.settings.channel == Channel::Nightly;
        self.silent_check = silent;
        self.job.start(ctx, self.log.clone(), JobPhase::Checking, move |rep| {
            let body = || -> anyhow::Result<JobOutcome> {
                rep.phase(JobPhase::Checking, format!("{repo} @ {}", if nightly { "nightly" } else { "stable" }));
                let release = github::fetch_release(&repo, nightly)?;
                rep.log(format!(
                    "release: {} — {}{}",
                    release.tag_name,
                    release.name,
                    if release.prerelease { " [pre-release]" } else { "" }
                ));
                let manifest = updater::fetch_manifest(&release, &rep)?;
                let plan = updater::build_plan(&root, &release, manifest.as_ref(), &rep)?;
                Ok(JobOutcome::Checked {
                    release: Box::new(release),
                    manifest: manifest.map(Box::new),
                    plan: Box::new(plan),
                })
            };
            Self::finish(body(), &rep)
        });
    }

    /// Apply the current plan (download/stage/verify/swap).
    pub fn start_update(&mut self, ctx: &egui::Context) {
        if self.job.busy() {
            return;
        }
        let (Some(root), Some(release), Some(plan)) =
            (self.root(), self.release.clone(), self.plan.clone())
        else {
            self.err = Some(self.t.update_need_check.to_string());
            return;
        };
        let manifest = self.manifest.clone();
        self.verify = None;
        self.report = None;
        let started = self
            .job
            .start(ctx, self.log.clone(), JobPhase::Downloading, move |rep| {
                let body = || -> anyhow::Result<JobOutcome> {
                    let report = updater::run_update(&root, &release, manifest.as_ref(), &plan, &rep)?;
                    Ok(JobOutcome::Applied(Box::new(report)))
                };
                Self::finish(body(), &rep)
            });
        if !started {
            self.err = Some(self.t.job_busy.to_string());
        }
    }

    /// Hash-scan the live tree against the best available manifest.
    pub fn start_verify(&mut self, ctx: &egui::Context) {
        if self.job.busy() {
            return;
        }
        let Some(root) = self.root() else {
            self.err = Some(self.t.err_no_root.to_string());
            return;
        };
        let Some(m) = self.verify_manifest() else {
            self.err = Some(self.t.update_verify_need.to_string());
            return;
        };
        self.job.start(ctx, self.log.clone(), JobPhase::Verifying, move |rep| {
            let body = || -> anyhow::Result<JobOutcome> {
                Ok(JobOutcome::Verified(manifest::verify_install(&root, &m, &rep)?))
            };
            Self::finish(body(), &rep)
        });
    }

    /// One-click repair of the verified issues. Without per-file manifest
    /// URLs this degrades into a full update run.
    pub fn start_repair(&mut self, ctx: &egui::Context) {
        if self.job.busy() {
            return;
        }
        let Some(root) = self.root() else {
            self.err = Some(self.t.err_no_root.to_string());
            return;
        };
        let Some(m) = self.verify_manifest() else {
            self.err = Some(self.t.update_verify_need.to_string());
            return;
        };
        let issues: Vec<Issue> = match &self.verify {
            Some(v) if !v.is_empty() => v.clone(),
            _ => return,
        };
        if manifest::urls_available(&m) {
            self.job.start(ctx, self.log.clone(), JobPhase::Downloading, move |rep| {
                let body = || -> anyhow::Result<JobOutcome> {
                    let report = updater::run_repair(&root, &m, &issues, &rep)?;
                    Ok(JobOutcome::Applied(Box::new(report)))
                };
                Self::finish(body(), &rep)
            });
        } else if self.release.is_some() && self.plan.is_some() {
            self.info = Some(self.t.update_repair_fallback.to_string());
            self.start_update(ctx);
        } else {
            self.err = Some(self.t.update_repair_fallback.to_string());
        }
    }

    // -----------------------------------------------------------------------
    // launch controls
    // -----------------------------------------------------------------------

    pub fn do_launch(&mut self, ctx: &egui::Context) {
        let Some(root) = self.root() else {
            self.err = Some(self.t.err_no_root.to_string());
            return;
        };
        let Some(prof) = self.profiles.get(self.selected_profile).cloned() else {
            self.err = Some(self.t.launch_no_profiles.to_string());
            return;
        };
        if self.game.is_some() {
            return;
        }
        match launcher::spawn(&root, &prof, self.log.clone(), ctx.clone()) {
            Ok(sp) => {
                push_log(
                    &self.log,
                    LogSource::Launcher,
                    format!(
                        "{} '{}' — {} (pid {})",
                        self.t.launch_started,
                        prof.label,
                        launcher::describe(&prof.kind),
                        sp.pid
                    ),
                );
                self.game = Some(RunningGame {
                    pid: sp.pid,
                    label: prof.label,
                    exited: sp.exited,
                    exit_code: sp.exit_code,
                });
                // Jump to the log tab so the user immediately sees output.
                self.page = Page::Log;
            }
            Err(e) => {
                self.err = Some(format!("{}: {e:#}", self.t.err_launch));
            }
        }
    }

    pub fn do_stop(&mut self) {
        let Some(g) = &self.game else { return };
        launcher::stop(g.pid, &self.log);
        // The exit watcher thread flips `exited`; poll_game() clears state.
    }

    // -----------------------------------------------------------------------
    // settings
    // -----------------------------------------------------------------------

    /// Commit edit buffers + combos into `settings`, persist, refresh
    /// everything derived from the root and re-check silently.
    pub fn commit_settings(&mut self, ctx: &egui::Context) {
        self.settings.install_root = self.root_edit.trim().to_string();
        self.settings.repo = self.repo_edit.trim().to_string();
        self.root_edit = self.settings.install_root.clone();
        self.repo_edit = self.settings.repo.clone();
        if let Err(e) = self.settings.save() {
            self.err = Some(format!("{e:#}"));
        }
        self.t = text_for(self.settings.lang);
        // Stale remote state (root/repo/channel may have changed).
        self.release = None;
        self.manifest = None;
        self.plan = None;
        self.report = None;
        self.verify = None;
        self.refresh_root_info();
        self.info = Some(self.t.set_saved.to_string());
        if self.settings.repo_valid() && self.root().is_some() {
            self.start_check(ctx, true);
        } else if !self.settings.repo_valid() {
            self.err = Some(self.t.set_repo_invalid.to_string());
        }
    }
}

impl eframe::App for VpApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.first_frame {
            self.first_frame = false;
            // Friendly startup: auto-check in the background when configured.
            if self.root().is_some() && self.settings.repo_valid() {
                self.start_check(ctx, true);
            }
        }
        self.poll_job();
        self.poll_game();

        ui::chrome(self, ctx);

        if self.job.busy() || self.game.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(80));
        }
    }
}

fn main() {
    let native = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1150.0, 740.0])
            .with_min_inner_size([920.0, 580.0])
            .with_title("Vice Pascal — Larp Launcher / Güncelleyici"),
        ..Default::default()
    };
    if let Err(e) = eframe::run_native(
        "Vice Pascal Launcher",
        native,
        Box::new(|cc| Ok(Box::new(VpApp::new(cc)))),
    ) {
        eprintln!("vp-launcher failed to start: {e}");
        std::process::exit(1);
    }
}
