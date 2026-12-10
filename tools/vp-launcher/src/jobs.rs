//! Background job plumbing: at most one worker thread at a time; the UI polls
//! the shared progress state each frame. All slow work (network, hashing,
//! staging, swapping) runs off the egui thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use eframe::egui;

use crate::github::ReleaseInfo;
use crate::manifest::{Issue, Manifest, UpdatePlan};
use crate::updater::ApplyReport;
use crate::util;

/// Who produced a log line (drives its color in the Log tab).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LogSource {
    System,
    Updater,
    Launcher,
    Game,
}

#[derive(Clone)]
pub struct LogLine {
    pub src: LogSource,
    pub ts: String,
    pub text: String,
}

/// Append a line and keep the buffer bounded.
pub fn push_log(log: &Arc<Mutex<Vec<LogLine>>>, src: LogSource, text: impl Into<String>) {
    let mut v = log.lock().unwrap_or_else(|e| e.into_inner());
    v.push(LogLine {
        src,
        ts: util::clock_hhmmss(),
        text: text.into(),
    });
    if v.len() > 6000 {
        v.drain(0..1000);
    }
}

/// Coarse phase of the running job (drives the spinner label + bars).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum JobPhase {
    Idle,
    Checking,
    Hashing,
    Downloading,
    Extracting,
    Applying,
    Swapping,
    Verifying,
}

/// Terminal result of a job, consumed once by the UI thread.
pub enum JobOutcome {
    None,
    Checked {
        release: Box<ReleaseInfo>,
        manifest: Option<Box<Manifest>>,
        plan: Box<UpdatePlan>,
    },
    Applied(Box<ApplyReport>),
    Verified(Vec<Issue>),
    Failed(String),
    Cancelled,
}

/// Marker error used to unwind a worker cleanly when the user hits Cancel.
#[derive(Debug)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "cancelled")
    }
}

impl std::error::Error for Cancelled {}

pub fn is_cancelled_err(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Cancelled>().is_some()
}

/// Shared progress state, written by the worker and read by the UI.
pub struct JobState {
    pub busy: bool,
    pub phase: JobPhase,
    pub message: String,
    pub file_current: String,
    pub file_done: u64,
    pub file_total: u64,
    pub files_done: usize,
    pub files_total: usize,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub outcome: JobOutcome,
}

impl Default for JobState {
    fn default() -> Self {
        Self {
            busy: false,
            phase: JobPhase::Idle,
            message: String::new(),
            file_current: String::new(),
            file_done: 0,
            file_total: 0,
            files_done: 0,
            files_total: 0,
            bytes_done: 0,
            bytes_total: 0,
            outcome: JobOutcome::None,
        }
    }
}

/// Progress/reporting handle handed to every worker closure.
#[derive(Clone)]
pub struct Reporter {
    pub state: Arc<Mutex<JobState>>,
    pub cancel: Arc<AtomicBool>,
    pub log: Arc<Mutex<Vec<LogLine>>>,
    pub ctx: egui::Context,
}

impl Reporter {
    fn st(&self) -> MutexGuard<'_, JobState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn phase(&self, p: JobPhase, msg: impl Into<String>) {
        {
            let mut s = self.st();
            s.phase = p;
            s.message = msg.into();
        }
        self.ctx.request_repaint();
    }

    pub fn msg(&self, m: impl Into<String>) {
        self.st().message = m.into();
    }

    /// Log a line (Updater source) and ask for a repaint.
    pub fn log(&self, line: impl Into<String>) {
        push_log(&self.log, LogSource::Updater, line);
        self.ctx.request_repaint();
    }

    /// Reset counters for a new phase: `files` items, `bytes` total payload
    /// (0 when the phase counts items instead of bytes).
    pub fn set_totals(&self, files: usize, bytes: u64) {
        let mut s = self.st();
        s.files_total = files;
        s.bytes_total = bytes;
        s.files_done = 0;
        s.bytes_done = 0;
        s.file_done = 0;
        s.file_total = 0;
        s.file_current.clear();
    }

    pub fn begin_file(&self, rel: &str, size: u64) {
        let mut s = self.st();
        s.file_current = rel.to_string();
        s.file_total = size;
        s.file_done = 0;
    }

    pub fn file_progress(&self, rel: &str, done: u64, total: u64) {
        {
            let mut s = self.st();
            s.file_current = rel.to_string();
            s.file_done = done;
            s.file_total = total;
        }
        self.ctx.request_repaint();
    }

    pub fn end_file(&self, size: u64) {
        let mut s = self.st();
        s.files_done += 1;
        s.bytes_done += size;
        s.file_done = s.file_total;
    }

    /// Item-count progress for hash/extract scans (i of n, current name).
    pub fn scan_progress(&self, i: usize, n: usize, rel: &str) {
        {
            let mut s = self.st();
            s.file_current = rel.to_string();
            s.file_done = i as u64;
            s.file_total = n as u64;
            s.message = format!("{i}/{n}");
        }
        self.ctx.request_repaint();
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// Cooperatively abort the job when the user pressed Cancel.
    pub fn check_cancel(&self) -> anyhow::Result<()> {
        if self.is_cancelled() {
            Err(anyhow::Error::new(Cancelled))
        } else {
            Ok(())
        }
    }
}

/// Handle stored on the app: start jobs, poll state, request cancellation.
#[derive(Clone)]
pub struct Job {
    pub state: Arc<Mutex<JobState>>,
    pub cancel: Arc<AtomicBool>,
}

impl Job {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(JobState::default())),
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    fn st(&self) -> MutexGuard<'_, JobState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn busy(&self) -> bool {
        self.st().busy
    }

    pub fn phase(&self) -> JobPhase {
        self.st().phase
    }

    pub fn request_cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    /// Take the terminal outcome once the worker finished (None while busy or
    /// when it was already consumed).
    pub fn take_outcome(&self) -> JobOutcome {
        let mut s = self.st();
        if s.busy {
            return JobOutcome::None;
        }
        std::mem::replace(&mut s.outcome, JobOutcome::None)
    }

    /// Start `f` on a worker thread. Returns false when a job is still
    /// running (the UI disables buttons in that case anyway).
    pub fn start(
        &self,
        ctx: &egui::Context,
        log: Arc<Mutex<Vec<LogLine>>>,
        phase: JobPhase,
        f: impl FnOnce(Reporter) -> JobOutcome + Send + 'static,
    ) -> bool {
        {
            let mut s = self.st();
            if s.busy {
                return false;
            }
            *s = JobState {
                busy: true,
                phase,
                ..JobState::default()
            };
        }
        self.cancel.store(false, Ordering::SeqCst);
        let rep = Reporter {
            state: self.state.clone(),
            cancel: self.cancel.clone(),
            log,
            ctx: ctx.clone(),
        };
        let state = self.state.clone();
        let ctx2 = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("vp-job".into())
            .spawn(move || {
                let outcome = f(rep);
                {
                    let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
                    s.outcome = outcome;
                    s.busy = false;
                    s.phase = JobPhase::Idle;
                }
                ctx2.request_repaint();
            });
        if spawned.is_err() {
            self.st().busy = false;
            return false;
        }
        true
    }
}

impl Default for Job {
    fn default() -> Self {
        Self::new()
    }
}
