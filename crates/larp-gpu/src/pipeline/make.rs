//! Host pipelines are made by workers, from the start on: every pipeline
//! the list of an earlier run names ([`listed`], `super::created`) and
//! every one the title creates is queued at once, and the title is kept at
//! its menu until the queue is empty ([`holding_input`]), with the count
//! across the top of the picture ([`progress`]). Translating a shader and
//! the host driver's compile take from milliseconds to seconds each, and
//! the title draws with any of its 84,000 pipelines with no word before:
//! made at the first draw, each held the title's thread for its making
//! (one run: 1,050 first uses in 19 minutes of driving, 809 made by
//! title threads).
//!
//! A draw or dispatch whose pipeline is still not made (a first run has no
//! list, and the title creates its second batch 23 s before its world)
//! asks for it ahead of the queue and waits ([`ready`]).
//!
//! A graphics pipeline made before any draw asked for it is released as
//! soon as it is made ([`Pending::make`]): what its making leaves is its
//! cached blob on disk (`super::blobs`), compiled if the host had none or
//! refused the one it had, and the first draw with it makes it again from
//! that blob, in milliseconds, on the thread that asks ([`claim`]). Kept
//! alive, each of the 95,000 held its own cache of the driver's code and
//! its SPIR-V in the host's memory for the whole run (11.7 GB resident in
//! one run, the size of the blobs on disk), for the few thousand a
//! session draws with.
//!
//! A compute pipeline is kept from its making on, as the title holds its
//! own: it creates each of its few thousand before its world. They are the
//! slowest to make again from a blob, a thread that dispatches with one not
//! made makes it itself, and a dispatch dropped meanwhile loses what later
//! passes and frames read ([`Pending::lasting`]).

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use super::Shader;
use super::host::{GraphicsState, HostPipeline};

/// Default cap on simultaneously resident non-lasting graphics PSOs in VRAM
/// (`LARP_MAX_RESIDENT_PSOS`; 0 disables eviction). Compute/lasting PSOs are never evicted.
const DEFAULT_MAX_RESIDENT_PSOS: usize = 4096;
/// Minimum idle frames before a resident graphics PSO becomes eligible for LRU eviction (`LARP_PSO_IDLE_FRAMES`).
const DEFAULT_PSO_IDLE_FRAMES: u64 = 600;
/// Maximum graphics PSOs evicted per sweep to avoid CPU/driver spikes or scene pop-in.
const MAX_EVICTIONS_PER_SWEEP: usize = 16;

/// Lifecycle state of a host pipeline inside [`Pending`].
enum MadeState {
    NotReady,
    /// Translation failed or the host driver refused the pipeline; not retried.
    Failed,
    /// Resident in VRAM and ready for binding.
    Resident(Arc<HostPipeline>),
    /// Evicted from VRAM under LRU budget; its cached blob remains on disk and
    /// the next draw/dispatch re-queues it at high priority.
    Evicted,
}

/// What a host pipeline is made from, and the host pipeline once made.
pub(crate) struct Pending {
    shaders: Vec<Arc<Shader>>,
    pub(crate) graphics: Option<Box<GraphicsState>>,
    queue_state: AtomicU8,
    made: RwLock<MadeState>,
    /// What identifies it across runs (shader containers and state).
    key: String,
    /// The frame a draw or dispatch first asked for it in ([`first_ask`]).
    asked: AtomicU64,
    /// The most recent frame a draw or dispatch bound this pipeline (for VRAM LRU eviction).
    last_used_frame: AtomicU64,
    /// It was made with nothing asking for it and released
    /// ([`Pending::make`]): the title's creation of it queues it no more
    /// ([`queue`]), the first draw or dispatch with it does.
    warmed: AtomicBool,
    /// Draws and dispatches dropped while it was being made: how many, the
    /// first and the last frame ([`note_dropped`]).
    #[cfg(feature = "diagnostics")]
    dropped: Mutex<Option<(u64, u64, u64)>>,
    /// A budgeted wait already dropped a draw or dispatch with this
    /// pipeline: never budget-drop it again (`ready` waits in full), so a
    /// one-time draw unknown to [`Pending::lasting`] can only be lost once
    /// per pipeline, not forever (#335).
    dropped_once: AtomicBool,
    /// The quad mask variant of this one's pipeline ([`Pending::quad_of`]),
    /// made with its graphics state.
    base: Option<Arc<Pending>>,
}

// SAFETY: D3D12 objects are free-threaded; the graphics state (whose input
// elements point into its own names) is only read after creation.
unsafe impl Send for Pending {}
// SAFETY: as above.
unsafe impl Sync for Pending {}

impl Pending {
    pub(crate) fn new(shaders: Vec<Arc<Shader>>, graphics: Option<Box<GraphicsState>>) -> Pending {
        let key = key_of(shaders.iter().map(|s| (s.stage, s.hash.as_str())), graphics.as_deref());
        Pending {
            shaders,
            graphics,
            queue_state: AtomicU8::new(NOT_QUEUED),
            made: RwLock::new(MadeState::NotReady),
            key,
            asked: AtomicU64::new(u64::MAX),
            last_used_frame: AtomicU64::new(0),
            warmed: AtomicBool::new(false),
            #[cfg(feature = "diagnostics")]
            dropped: Mutex::new(None),
            dropped_once: AtomicBool::new(false),
            base: None,
        }
    }

    /// What the quad mask variant of `base`'s host pipeline is made from
    /// (`super::quad_pipeline`): the same shaders and graphics state, and a key
    /// of its own.
    pub(crate) fn quad_of(base: &Arc<Pending>) -> Pending {
        Pending {
            shaders: base.shaders.clone(),
            graphics: None,
            queue_state: AtomicU8::new(NOT_QUEUED),
            made: RwLock::new(MadeState::NotReady),
            key: quad_key(&base.key),
            asked: AtomicU64::new(u64::MAX),
            last_used_frame: AtomicU64::new(0),
            warmed: AtomicBool::new(false),
            #[cfg(feature = "diagnostics")]
            dropped: Mutex::new(None),
            dropped_once: AtomicBool::new(false),
            base: Some(base.clone()),
        }
    }

    /// What identifies it across runs ([`key_of`]).
    pub(crate) fn key(&self) -> &str {
        &self.key
    }

    fn is_resolved(&self) -> bool {
        let state = self.made.read().unwrap_or_else(|e| e.into_inner());
        matches!(&*state, MadeState::Resident(_) | MadeState::Failed)
    }

    fn resident(&self) -> Option<Arc<HostPipeline>> {
        let state = self.made.read().unwrap_or_else(|e| e.into_inner());
        match &*state {
            MadeState::Resident(hp) => Some(Arc::clone(hp)),
            _ => None,
        }
    }

    /// Offline `larp precompile` path: skips any pipeline (including compute)
    /// whose blob is already on disk, and immediately drops newly compiled PSOs
    /// once their cached blob is queued so VRAM stays flat.
    pub(super) fn make_for_precompile(&self) {
        if left_out(&self.shaders).is_some() {
            return;
        }
        let host = || match &self.base {
            None => HostPipeline::new(&self.shaders, self.graphics.as_deref(), false),
            Some(base) => HostPipeline::new(&self.shaders, base.graphics.as_deref(), true),
        };
        let (made, _passed) = super::blobs::unless_on_disk_all(host);
        drop(made);
    }

    /// Makes the host pipeline, and keeps it if it is a compute pipeline,
    /// if a draw has asked for it or if it cannot be made (which is kept
    /// as the answer); a graphics pipeline nothing has asked for is
    /// released, its blob on disk, and stands as not queued again. That
    /// choice is made under the queue's lock, where a first ask queues it
    /// ([`start`]): an ask before the choice is seen by it, and one after
    /// finds the pipeline not queued.
    pub(super) fn make(self: &Arc<Self>) {
        if self.is_resolved() {
            return;
        }
        if let Some(why) = left_out(&self.shaders) {
            tracing::info!(pipeline = %self.key, reason = why, "pipeline: left out");
            *self.made.write().unwrap_or_else(|e| e.into_inner()) = MadeState::Failed;
            let (lock, done) = &DONE;
            let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
            done.notify_all();
            return;
        }
        let host = || match &self.base {
            None => HostPipeline::new(&self.shaders, self.graphics.as_deref(), false),
            Some(base) => {
                let made = HostPipeline::new(&self.shaders, base.graphics.as_deref(), true);
                if let Some(p) = &made {
                    tracing::debug!(shaders = ?self.shaders, pixel_stage_added = p.quad_stage, "quad mask variant: made");
                    #[cfg(feature = "diagnostics")]
                    crate::draw::quad_variant_made(p.quad_stage);
                }
                made
            }
        };
        // A graphics pipeline nothing has asked for is made only for its
        // blob (released below), so not at all when its blob is there
        // already (`super::blobs::unless_on_disk`): at a start after the
        // first, the listed ones were all read and created from their blobs
        // and released again, 102,687 in 43 to 47 s of the menu's hold
        // (two runs: 17 GB of blobs read). A draw asking for it
        // since makes it now; one asking later finds it released.
        let warming = !self.computes() && self.asked.load(Ordering::Acquire) == u64::MAX;
        let (mut made, passed) = super::blobs::unless_on_disk(warming, host);
        if passed {
            let released = {
                let _queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
                let asked = self.asked.load(Ordering::Acquire) != u64::MAX;
                if !asked {
                    self.warmed.store(true, Ordering::Release);
                    self.queue_state.store(NOT_QUEUED, Ordering::Release);
                }
                !asked
            };
            if released {
                let (lock, done) = &DONE;
                let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
                done.notify_all();
                return;
            }
            made = host();
        }
        let compute = made.is_some() && self.computes();
        let keep = made.is_none() || compute || {
            let _queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
            let asked = self.asked.load(Ordering::Acquire) != u64::MAX;
            if !asked {
                self.warmed.store(true, Ordering::Release);
                self.queue_state.store(NOT_QUEUED, Ordering::Release);
            }
            asked
        };
        if keep {
            match made {
                Some(hp) => {
                    let kept = if compute { &KEPT_COMPUTE } else { &KEPT_FOR_DRAWS };
                    kept.fetch_add(1, Ordering::Relaxed);
                    self.last_used_frame
                        .store(crate::frame::current(), Ordering::Release);
                    {
                        let mut state = self.made.write().unwrap_or_else(|e| e.into_inner());
                        *state = MadeState::Resident(Arc::new(hp));
                    }
                    // Only track non-lasting graphics PSOs for LRU eviction.
                    // Compute and bake pipelines stay resident permanently so they never
                    // trigger multi-second synchronous reload stalls (`wait_for`).
                    if !self.lasting() {
                        register_resident(self);
                    }
                }
                None => {
                    *self.made.write().unwrap_or_else(|e| e.into_inner()) = MadeState::Failed;
                }
            }
        } else {
            RELEASED.fetch_add(1, Ordering::Relaxed);
            drop(made);
        }
        {
            let (lock, done) = &DONE;
            let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
            done.notify_all();
        }
        #[cfg(feature = "diagnostics")]
        if let Some((count, first, last)) = self.dropped.lock().unwrap_or_else(|e| e.into_inner()).take() {
            tracing::debug!(
                count,
                first,
                last,
                shaders = %self.named(),
                "pipeline: made after draws or dispatches with it were dropped while it was being made"
            );
        }
    }

    /// Whether it is a compute pipeline.
    fn computes(&self) -> bool {
        matches!(self.shaders.as_slice(), [only] if only.stage == "compute")
    }


    /// Whether what a draw or dispatch with it would have written can be
    /// lost for good when it is dropped ([`wait_lasting`]): a dispatch's
    /// results are read by later passes and frames, and the title's
    /// decoration bake draws its characters' skin once, while it loads.
    fn lasting(&self) -> bool {
        self.computes()
            || self.shaders.iter().any(|s| crate::draw::BAKE_PIXEL_SHADERS.contains(&s.hash.as_str()))
    }

    /// Its shaders with the title's names for them, from their containers
    /// (diagnostics).
    #[cfg(feature = "diagnostics")]
    fn named(&self) -> String {
        let named: Vec<String> = self
            .shaders
            .iter()
            .map(|s| {
                let name = s.with_container(|c| entry_name(c).map(str::to_owned)).flatten();
                format!("{} {} {}", s.stage, s.hash, name.as_deref().unwrap_or("?"))
            })
            .collect();
        named.join(", ")
    }
}

/// What identifies a title pipeline across runs: its shaders, by stage and
/// container hash, and all its graphics state holds.
pub(crate) fn key_of<'a>(shaders: impl Iterator<Item = (&'a str, &'a str)>, graphics: Option<&GraphicsState>) -> String {
    let mut key = blake3::Hasher::new();
    for (stage, hash) in shaders {
        key.update(stage.as_bytes());
        key.update(hash.as_bytes());
    }
    key.update(graphics.map(|g| g.describe()).unwrap_or_default().as_bytes());
    key.finalize().to_hex()[..32].to_owned()
}

/// The title's name of a shader (`PS_<name>_<hash>_Wrapped`), as its
/// container holds it (diagnostics).
#[cfg(feature = "diagnostics")]
fn entry_name(container: &[u8]) -> Option<&str> {
    const END: &[u8] = b"_Wrapped";
    let end = container.windows(END.len()).position(|w| w == END)? + END.len();
    let start = container[..end]
        .iter()
        .rposition(|b| !(b.is_ascii_alphanumeric() || *b == b'_'))
        .map_or(0, |i| i + 1);
    std::str::from_utf8(&container[start..end]).ok()
}

/// A draw or dispatch with `p` was dropped while it was being made
/// (diagnostics): its first such drop is said at once, with the shaders'
/// names; how many there were, and in which frames, when it is made. (The
/// frame lines' counts of drops by reason cover one second in five.)
#[cfg(feature = "diagnostics")]
pub(crate) fn note_dropped(p: &Pending) {
    let frame = crate::frame::current();
    let mut dropped = p.dropped.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((count, _, last)) = dropped.as_mut() {
        *count += 1;
        *last = frame;
        return;
    }
    *dropped = Some((1, frame, frame));
    drop(dropped);
    tracing::debug!(
        frame,
        lasting = p.lasting(),
        shaders = %p.named(),
        "pipeline: a draw or dispatch dropped while it is being made (the first with this pipeline)"
    );
}

/// Why a pipeline has no host pipeline (diagnostics): its shaders that do
/// not translate, else "refused" or "being made"; `None` if it has one.
#[cfg(feature = "diagnostics")]
pub(crate) fn missing(p: &Pending) -> Option<String> {
    let state = p.made.read().unwrap_or_else(|e| e.into_inner());
    match &*state {
        MadeState::Resident(_) => None,
        MadeState::NotReady | MadeState::Evicted => Some("being made".into()),
        MadeState::Failed => {
            let failed: Vec<String> = p
                .shaders
                .iter()
                .filter(|s| matches!(s.translated.get(), Some(None)))
                .map(|s| format!("{} {}", s.stage, s.hash))
                .collect();
            Some(if failed.is_empty() {
                format!("refused {:?}", p.shaders)
            } else {
                failed.join(" + ")
            })
        }
    }
}

/// Graphics pipelines kept for the draws that asked for them, compute
/// pipelines (all kept), and the graphics pipelines released as soon as
/// made because nothing had asked ([`Pending::make`]).
static KEPT_FOR_DRAWS: AtomicU64 = AtomicU64::new(0);
static KEPT_COMPUTE: AtomicU64 = AtomicU64::new(0);
static RELEASED: AtomicU64 = AtomicU64::new(0);
static EVICTED_COUNT: AtomicU64 = AtomicU64::new(0);
static HAS_DEFERRED_RELEASE: AtomicBool = AtomicBool::new(false);

/// Tracks resident host PSOs in VRAM and defers COM release of evicted PSOs
/// until the GPU submission that may still reference them has completed.
struct VramPsoQueue {
    resident: HashMap<String, Arc<Pending>>,
    /// `(retire_submission, host_pipeline)` dropped once `completed_sub >= retire_submission`.
    deferred_release: VecDeque<(u64, Arc<HostPipeline>)>,
}

impl VramPsoQueue {
    fn new() -> Self {
        Self {
            resident: HashMap::new(),
            deferred_release: VecDeque::new(),
        }
    }
}

/// Lock ordering invariant: `VRAM_QUEUE` -> `QUEUE` -> `Pending::made`.
static VRAM_QUEUE: Mutex<Option<VramPsoQueue>> = Mutex::new(None);

fn parse_max_resident_psos(raw: Option<&str>) -> usize {
    raw.and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(DEFAULT_MAX_RESIDENT_PSOS)
}

fn max_resident_psos() -> usize {
    static CAP: OnceLock<usize> = OnceLock::new();
    *CAP.get_or_init(|| {
        let cap = parse_max_resident_psos(std::env::var("LARP_MAX_RESIDENT_PSOS").ok().as_deref());
        tracing::info!(
            max_resident_psos = cap,
            "pipelines: VRAM resident PSO budget configured (LARP_MAX_RESIDENT_PSOS; 0 disables eviction)"
        );
        cap
    })
}

fn parse_pso_idle_frames(raw: Option<&str>) -> u64 {
    raw.and_then(|v| v.trim().parse::<u64>().ok())
        .map_or(DEFAULT_PSO_IDLE_FRAMES, |f| f.max(1))
}

fn pso_idle_frames() -> u64 {
    static IDLE: OnceLock<u64> = OnceLock::new();
    *IDLE.get_or_init(|| {
        parse_pso_idle_frames(std::env::var("LARP_PSO_IDLE_FRAMES").ok().as_deref())
    })
}

fn register_resident(p: &Arc<Pending>) {
    if max_resident_psos() == 0 {
        return;
    }
    let mut guard = VRAM_QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    let vq = guard.get_or_insert_with(VramPsoQueue::new);
    vq.resident.insert(p.key.clone(), Arc::clone(p));
}

/// Reclaims fence-completed evicted PSOs and, when `run_eviction` is set,
/// enforces the VRAM resident PSO budget via LRU eviction.
pub(crate) fn tick_vram_queue(
    current_frame: u64,
    completed_sub: u64,
    started_sub: u64,
    run_eviction: bool,
) {
    // Zero-lock fast path on every submission when nothing awaits deferred drop.
    if !run_eviction && !HAS_DEFERRED_RELEASE.load(Ordering::Acquire) {
        return;
    }
    let base_cap = max_resident_psos();
    let idle_frames = pso_idle_frames();
    let mut to_drop: Vec<Arc<HostPipeline>> = Vec::new();

    {
        let Ok(mut guard) = VRAM_QUEUE.try_lock() else {
            return;
        };
        let Some(vq) = guard.as_mut() else {
            return;
        };

        while let Some((retire_sub, _)) = vq.deferred_release.front() {
            if *retire_sub <= completed_sub {
                if let Some((_, hp)) = vq.deferred_release.pop_front() {
                    to_drop.push(hp);
                }
            } else {
                break;
            }
        }
        if vq.deferred_release.is_empty() {
            HAS_DEFERRED_RELEASE.store(false, Ordering::Release);
        }

        if run_eviction && base_cap > 0 {
            let high_pressure = crate::host::host()
                .and_then(|h| h.video_memory())
                .is_some_and(|[budget, usage, _, _]| {
                    budget > 0 && usage.saturating_mul(100) >= budget.saturating_mul(85)
                });
            let effective_cap = if high_pressure { (base_cap / 2).max(256) } else { base_cap };
            let effective_idle = if high_pressure { (idle_frames / 3).max(30) } else { idle_frames };

            if vq.resident.len() > effective_cap {
                let excess = (vq.resident.len() - effective_cap).min(MAX_EVICTIONS_PER_SWEEP);
                let mut candidates: Vec<(bool, u64, String)> = vq
                    .resident
                    .iter()
                    .filter_map(|(k, p)| {
                        let last = p.last_used_frame.load(Ordering::Acquire);
                        if current_frame.saturating_sub(last) >= effective_idle {
                            // Evict non-lasting graphics PSOs before lasting/compute PSOs.
                            Some((p.lasting(), last, k.clone()))
                        } else {
                            None
                        }
                    })
                    .collect();

                candidates.sort_unstable_by_key(|&(lasting, last, _)| (lasting, last));

                for (_, _, key) in candidates.into_iter().take(excess) {
                    let Some(p) = vq.resident.get(&key).cloned() else {
                        continue;
                    };
                    // Lock order: VRAM_QUEUE -> QUEUE -> Pending::made
                    let _queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
                    let mut state = p.made.write().unwrap_or_else(|e| e.into_inner());
                    if current_frame.saturating_sub(p.last_used_frame.load(Ordering::Acquire)) < effective_idle {
                        continue;
                    }
                    if matches!(&*state, MadeState::Resident(_)) {
                        if let MadeState::Resident(hp) = std::mem::replace(&mut *state, MadeState::Evicted) {
                            p.warmed.store(true, Ordering::Release);
                            p.dropped_once.store(false, Ordering::Release);
                            p.queue_state.store(NOT_QUEUED, Ordering::Release);
                            vq.deferred_release.push_back((started_sub, hp));
                            HAS_DEFERRED_RELEASE.store(true, Ordering::Release);
                            vq.resident.remove(&key);
                            EVICTED_COUNT.fetch_add(1, Ordering::Relaxed);
                        }
                    } else {
                        vq.resident.remove(&key);
                    }
                }
            }
        }
    }

    // Release D3D12 COM objects outside all mutexes.
    drop(to_drop);
}

/// Signalled whenever a worker has made a pipeline.
static DONE: (Mutex<()>, Condvar) = (Mutex::new(()), Condvar::new());

/// Waiting allowed per title frame, over all threads.
const WAIT_BUDGET: Duration = Duration::from_millis(500);

/// Pipelines queued and not made yet.
static WAITING: AtomicU64 = AtomicU64::new(0);

/// Pipelines queued and not made yet (for the frame line).
pub(crate) fn waiting() -> u64 {
    WAITING.load(Ordering::Relaxed)
}

/// Whether non-lasting depth-tested colored 3D geometry pipelines compile
/// strictly asynchronously on background workers with 0 ms title-thread wait
/// (`LARP_ASYNC_PSO`, default on; `0`/`off`/`false` restores synchronous budget wait).
fn async_pso_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = !std::env::var("LARP_ASYNC_PSO")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"));
        if on {
            tracing::info!(
                "pipelines: zero-stall async PSO enabled for depth-tested colored 3D geometry (LARP_ASYNC_PSO=0 to disable)"
            );
        }
        on
    })
}

/// Eligible for zero-wait async compilation: non-compute, non-lasting (not a bake),
/// depth-tested colored geometry (`NumRenderTargets > 0`). Compute, bake, depth-only
/// shadow and 2D/UI/post-FX pipelines remain on the synchronous/budgeted path.
fn is_async_geometry(p: &Pending) -> bool {
    !p.computes()
        && !p.lasting()
        && p.graphics
            .as_deref()
            .is_some_and(|g| g.targets.NumRenderTargets > 0 && g.is_depth_tested_geometry())
}

/// The host pipeline if it is made (or is made within the frame's budget);
/// queues it on first use.
pub(crate) fn ready(p: &Arc<Pending>) -> Option<Arc<HostPipeline>> {
    let frame = crate::frame::current();
    // Fast path: already resident in VRAM; touch LRU only when the frame advances.
    if let Some(hp) = p.resident() {
        if p.last_used_frame.load(Ordering::Relaxed) != frame {
            p.last_used_frame.store(frame, Ordering::Release);
        }
        return Some(hp);
    }
    if p.asked.load(Ordering::Acquire) == u64::MAX
        && p.asked
            .compare_exchange(u64::MAX, frame, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        && let Some(base) = &p.base
    {
        // The next start makes the variant with its pipeline ([`listed`]).
        super::created::note_quad(&base.key);
    }
    if !p.is_resolved() {
        start(p, REQUESTED);
        if !holding_input() && async_pso_enabled() && is_async_geometry(p) {
            bump(p);
            return None;
        }
        if !p.lasting()
            && !p.dropped_once.load(Ordering::Acquire)
            && let Some(budget) = pipeline_wait_budget()
        {
            wait_budgeted(p, frame, budget);
            if !p.is_resolved() {
                // This pipeline has now lost a draw to the budget once;
                // the next ask waits in full (below; capped by
                // `LARP_PIPELINE_RETRY_WAIT_MS` when that is set, and left
                // to the workers then), so an unknown one-time draw can
                // only be lost once, never forever.
                p.dropped_once.store(true, Ordering::Release);
            }
        } else if let Some(cap) = pipeline_retry_cap().filter(|_| !p.lasting()) {
            wait_retry(p, frame, cap);
        } else if waits_for_all() {
            wait_for(p, frame);
        } else {
            wait(p, frame);
            if !p.is_resolved() && p.lasting() && p.asked.load(Ordering::Acquire) == frame {
                wait_lasting(p, frame);
            }
        }
    }
    let hp = p.resident()?;
    if p.last_used_frame.load(Ordering::Relaxed) != frame {
        p.last_used_frame.store(frame, Ordering::Release);
    }
    Some(hp)
}

/// The per-frame wait budget while `LARP_PIPELINE_WAIT_MS` is unset: 8 ms
/// of worker-only wait ([`wait_budgeted`]) for the non-lasting graphics
/// pipelines. A pipeline the budget dropped is waited for in full at its
/// next ask (`dropped_once`, fix #335) — by `wait_for` unless
/// `LARP_PIPELINE_RETRY_WAIT_MS` caps that wait ([`wait_retry`]) — so a draw
/// is lost to it at most once per pipeline, never forever.
const DEFAULT_PIPELINE_WAIT: Duration = Duration::from_millis(8);

/// The longest a later ask waits for a non-lasting graphics pipeline when
/// `LARP_PIPELINE_RETRY_WAIT_MS` is set — one cap for all of a frame's later
/// asks together ([`wait_retry`]); `0`/unset keeps the legacy unbounded
/// [`wait_for`], behavior unchanged.
///
/// A pipeline that missed the 8 ms budget was waited for in full at its
/// next ask, and [`wait_for`] makes it on the waiting title thread if no
/// worker has taken it: one driver compile of the title's graphics programs
/// is 0.45 s in 90 % of the cases and 2.1 s at most, so a single first-seen
/// program held the frame for that long (E65's run: one 3533 ms frame with
/// `2 being made`, all other frames of the window at a 16.6 ms median). With
/// a cap the pipeline is left to the workers — already at the front of the
/// queue, [`start`] having asked for it at the top of [`ready`] — and the
/// draw or dispatch is dropped for the frames it is still being made,
/// exactly as the first ask's budget already drops it once. Compute
/// pipelines and the bake draws ([`Pending::lasting`]) keep the unbounded
/// wait: their work is read by later passes and frames, and dropping it
/// stays wrong for minutes (the note on [`waits_for_all`]).
fn pipeline_retry_cap() -> Option<Duration> {
    static CAP: OnceLock<Option<Duration>> = OnceLock::new();
    *CAP.get_or_init(|| {
        let raw = std::env::var("LARP_PIPELINE_RETRY_WAIT_MS").ok();
        let asked = parse_wait_ms(raw.as_deref());
        if asked.is_none() && let Some(set) = raw.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            tracing::warn!(
                value = %set,
                "pipelines: LARP_PIPELINE_RETRY_WAIT_MS is not a number of ms; the unbounded wait stays"
            );
        }
        let cap = retry_cap_for(asked);
        if let Some(cap) = cap {
            tracing::info!(
                retry_wait_ms = cap.as_millis() as u64,
                "pipelines: a later ask for a non-lasting graphics pipeline waits for the workers within \
                 LARP_PIPELINE_RETRY_WAIT_MS and drops its draw rather than compiling on the title's thread"
            );
        }
        cap
    })
}

/// What `LARP_PIPELINE_RETRY_WAIT_MS` holds, as the cap: `0` and unset are
/// `None` (the legacy unbounded [`wait_for`]); any other count is itself.
fn retry_cap_for(asked: Option<u64>) -> Option<Duration> {
    match asked {
        Some(0) | None => None,
        Some(ms) => Some(Duration::from_millis(ms)),
    }
}

/// The frame `RETRY_SPENT` belongs to and what later asks took of it: one
/// budget for all threads and all pipelines of a frame ([`wait_retry`]), so a
/// frame thick with first-seen pipelines waits at most `cap` ms in all of
/// them together and drops the rest, as [`wait`] does with [`WAIT_BUDGET`].
/// A per-pipeline cap would stack (a frame of 100 dropped draws at 150 ms
/// each is worse than the stall it meant to remove).
static RETRY_SPENT: Mutex<(u64, Duration)> = Mutex::new((u64::MAX, Duration::ZERO));

/// Waits up to what is left of the frame's cap for `p` (queued at the front
/// by the caller's [`start`]) and leaves the compile to the workers: the
/// title's thread is never the one making it here, so a slow driver compile
/// costs a dropped draw and not a held frame. The watchdog is fed meanwhile
/// ([`feeder`]) as [`wait_for`] does; what a made pipeline did not use goes
/// back to the frame ([`wait_lasting`] banks its waits the same way).
fn wait_retry(p: &Arc<Pending>, frame: u64, cap: Duration) {
    let left = {
        let mut spent = RETRY_SPENT.lock().unwrap_or_else(|e| e.into_inner());
        if spent.0 != frame {
            *spent = (frame, Duration::ZERO);
        }
        let left = cap.saturating_sub(spent.1);
        spent.1 += left;
        left
    };
    if left.is_zero() {
        RETRIED[0].fetch_add(1, Ordering::Relaxed);
        return;
    }
    let _zone = larp_tracy::zone!("pipeline: capped retry wait");
    feeder();
    let _noted = crate::stall::doing(crate::stall::Doing::PipelineWait, frame);
    let started = Instant::now();
    until_made(p, left);
    let waited = started.elapsed().min(left);
    note_stall(p, frame, waited, false);
    if !p.is_resolved() {
        RETRIED[0].fetch_add(1, Ordering::Relaxed);
        RETRIED[2].fetch_add(waited.as_millis() as u64, Ordering::Relaxed);
        if RETRIED[0].load(Ordering::Relaxed) == 1 {
            tracing::info!(
                frame,
                waited_ms = waited.as_millis() as u64,
                cap_ms = cap.as_millis() as u64,
                shaders = ?p.shaders,
                "pipelines: a later ask left a pipeline to the workers and dropped its draw \
                 (LARP_PIPELINE_RETRY_WAIT_MS)"
            );
        }
    } else {
        RETRIED[1].fetch_add(1, Ordering::Relaxed);
        let mut spent = RETRY_SPENT.lock().unwrap_or_else(|e| e.into_inner());
        if spent.0 == frame {
            spent.1 = spent.1.saturating_sub(left - waited);
        }
    }
}

/// Later asks the cap dropped, later asks it ended with the pipeline made,
/// and the milliseconds the drops waited (each a lower bound of the frame
/// time it saved).
static RETRIED: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// What `LARP_PIPELINE_WAIT_MS` holds, in ms: `None` when the env is
/// unset, empty or not a number ([`pipeline_wait_budget`] then keeps the
/// default, with a warning for a value it could not read).
fn parse_wait_ms(raw: Option<&str>) -> Option<u64> {
    raw?.trim().parse::<u64>().ok()
}

/// The wait budget from what `LARP_PIPELINE_WAIT_MS` asks
/// ([`parse_wait_ms`]): `0` is off — the old selection returns, unbounded
/// [`wait_for`] where [`waits_for_all`] and the frame's shared
/// [`WAIT_BUDGET`] elsewhere — unset is the default
/// ([`DEFAULT_PIPELINE_WAIT`]) and any other count is itself.
fn wait_budget_for(asked: Option<u64>) -> Option<Duration> {
    match asked {
        Some(0) => None,
        Some(ms) => Some(Duration::from_millis(ms)),
        None => Some(DEFAULT_PIPELINE_WAIT),
    }
}

/// The per-frame wait budget (`LARP_PIPELINE_WAIT_MS=<ms>`) for
/// non-lasting graphics pipelines: they wait for a worker within it
/// ([`wait_budgeted`], never compiling on a title thread). The default is
/// 8 ms ([`DEFAULT_PIPELINE_WAIT`]); an env value overrides it and `0`
/// restores the old selection. Lasting pipelines — the computes and the
/// bake draws — are never budgeted: two cold runs that dropped their
/// first frames' work stayed wrong for minutes ([`waits_for_all`]).
fn pipeline_wait_budget() -> Option<Duration> {
    static BUDGET: OnceLock<Option<Duration>> = OnceLock::new();
    *BUDGET.get_or_init(|| {
        let raw = std::env::var("LARP_PIPELINE_WAIT_MS").ok();
        let asked = parse_wait_ms(raw.as_deref());
        if asked.is_none() && let Some(set) = raw.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            tracing::warn!(
                value = %set,
                "pipelines: LARP_PIPELINE_WAIT_MS is not a number of ms; the default wait budget applies"
            );
        }
        let budget = wait_budget_for(asked);
        match budget {
            Some(d) => tracing::info!(
                wait_ms = d.as_millis() as u64,
                from = if asked.is_some() { "LARP_PIPELINE_WAIT_MS" } else { "default" },
                "pipelines: non-lasting graphics pipelines wait for a worker within a per-frame budget"
            ),
            None => tracing::info!(
                shared_budget_ms = WAIT_BUDGET.as_millis() as u64,
                "pipelines: LARP_PIPELINE_WAIT_MS=0 keeps the old wait selection: unbounded where the \
                 title's watchdog is fed, the frame's shared budget elsewhere"
            ),
        }
        budget
    })
}

/// Whether a draw or dispatch whose pipeline is being made waits for it,
/// however long that takes: nothing is dropped for a pipeline that is
/// being made. On where the title's watchdog can be fed
/// ([`feed_watchdog_at`]: this build of the title); otherwise the frame's
/// budget ([`wait`]) and the waits past it ([`wait_lasting`]).
///
/// Two cold runs dropped the first frames of work the title
/// sets up once and then carries from frame to frame (hair strands, the
/// sky's and the lights' caches), and stayed wrong minutes after every
/// pipeline was made (hair broken, the scene darker); a warm run,
/// same build, dropped almost nothing and was right. A warm run's late
/// pipeline is rare (18 first drops in all of it) and costs one load or
/// compile (a tenth of a second mostly; graphics ones are made on the
/// waiting thread), so it is waited for too.
fn waits_for_all() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = HEARTBEAT.load(Ordering::Relaxed) != 0;
        tracing::info!(
            on,
            "pipelines: draws and dispatches wait for every pipeline being made, however long (where the title's \
             watchdog is fed)"
        );
        on
    })
}

/// The title's watchdog heartbeat (0: not known for this build).
static HEARTBEAT: AtomicUsize = AtomicUsize::new(0);

/// The title's watchdog heartbeat is at `at` (`larp_loader::watchdog_heartbeat`).
pub(crate) fn feed_watchdog_at(at: usize) {
    HEARTBEAT.store(at, Ordering::Relaxed);
    feeder();
}

/// Whether the watchdog is fed for the whole run and not only while a title
/// thread waits for a pipeline: with GPU-based validation on
/// (`LARP_D3D12_GBV` with the debug layer; `crate::host`). Validation
/// patches every shader, a pipeline's first use then takes a third of a
/// second to a second with no title thread in [`wait_for`], and the
/// world's first frame outlasts the watchdog's 30 seconds (one run
/// was ended by the watchdog). A frame's time under validation
/// says nothing the watchdog should judge.
fn feeds_always() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("LARP_D3D12_DEBUG").is_some()
            && std::env::var_os("LARP_D3D12_GBV").is_some()
    })
}

/// Title threads waiting in [`wait_for`] now.
static IN_WAIT: AtomicU64 = AtomicU64::new(0);

/// `LARP_STALL_MS`: the threshold, in ms, of [`note_stall`]. Unset, empty,
/// not a number and `0` are off (0).
fn stall_limit_for(value: Option<&str>) -> u64 {
    value.and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(0)
}

/// [`stall_limit_for`] of the environment, read once.
fn stall_limit_ms() -> u64 {
    static LIMIT: OnceLock<u64> = OnceLock::new();
    *LIMIT.get_or_init(|| {
        let limit = stall_limit_for(std::env::var("LARP_STALL_MS").ok().as_deref());
        if limit > 0 {
            tracing::info!(
                ms = limit,
                "pipelines: stall telemetry on (LARP_STALL_MS): every synchronous wait of a draw \
                 or dispatch for a pipeline at or above this many ms is said in one WARN line with \
                 its class, made_here, frame and draw count"
            );
        }
        limit
    })
}

/// The class a waited-for pipeline falls in: compute, lasting bake,
/// depth-tested colored geometry, or everything else.
fn stall_kind(computes: bool, lasting: bool, depth_tested: bool) -> &'static str {
    if computes {
        "compute"
    } else if lasting {
        "bake"
    } else if depth_tested {
        "graphics_depth"
    } else {
        "graphics_no_depth"
    }
}

/// The class and render-target count of the pipeline a wait was for.
fn stall_class(p: &Pending) -> (&'static str, u32) {
    let state = p.graphics.as_deref();
    let rts = state.map_or(0, |g| g.targets.NumRenderTargets);
    let depth_tested = state.is_some_and(GraphicsState::is_depth_tested_geometry);
    (stall_kind(p.computes(), p.lasting(), depth_tested), rts)
}

/// `LARP_STALL_MS` (default off, and then nothing below it is read): logs a
/// single WARN line whenever a synchronous pipeline wait reaches the threshold.
fn note_stall(p: &Pending, frame: u64, waited: Duration, made_here: bool) {
    let limit = stall_limit_ms();
    if limit == 0 || waited.as_millis() < u128::from(limit) {
        return;
    }
    let (kind, rts) = stall_class(p);
    tracing::warn!(
        "pipeline stall: {} ms synchronous wait for a pipeline: kind={} rts={} made_here={} \
         frame={} draws={} being_made={}",
        waited.as_millis(),
        kind,
        rts,
        made_here,
        frame,
        crate::draw::drawn(),
        making_now(),
    );
}

/// A stretch of time in which title threads waited for pipelines
/// ([`wait_for`]), from the first wait to the last one's end with less
/// than a second between waits.
struct Episode {
    began: Instant,
    frame: u64,
    /// Library loads and compiles so far when it began, and those made by
    /// title threads ([`MADE_HERE`]).
    made: u64,
    here: u64,
    waits: u64,
    longest: Duration,
    /// When the last wait ended (`None` while one is under way).
    ended: Option<Instant>,
    /// When it was last said while under way ([`tell_episode`]).
    told: Option<Instant>,
}

static EPISODE: Mutex<Option<Episode>> = Mutex::new(None);

/// Library loads and compiles so far.
fn made_so_far() -> u64 {
    super::blobs::MADE.load(Ordering::Relaxed) + super::blobs::LOADED.load(Ordering::Relaxed)
}

/// Episodes under a second, and their milliseconds (said in the
/// "host pipelines: all made" line).
static SHORT: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Waits for `p` until it is made: on this thread if no worker has taken
/// it, else until the worker is done. The watchdog is fed meanwhile
/// ([`feeder`]).
///
/// A compute pipeline is made here too, not put at the front of the queue
/// for a worker: in one cold run a thread that waited hid the title's next
/// dispatch, so one pipeline was made at a time (240 compute
/// pipelines, one or two in flight, 7 of the 8 workers idle). With every
/// pipeline queued at creation ([`created`]) the workers are all busy, and
/// a pipeline put at the front waited for one of them to come free; made
/// here, the title's next need is a compiler of its own beside the
/// workers. (The budgeted waits leave compute to the workers: a compile
/// can take many seconds, and those waits can end.)
fn wait_for(p: &Arc<Pending>, frame: u64) {
    let _zone = larp_tracy::zone!("pipeline: wait until made");
    feeder();
    {
        let mut episode = EPISODE.lock().unwrap_or_else(|e| e.into_inner());
        if IN_WAIT.fetch_add(1, Ordering::AcqRel) == 0 {
            match episode.as_mut() {
                Some(e) => e.ended = None,
                None => {
                    *episode = Some(Episode {
                        began: Instant::now(),
                        frame,
                        made: made_so_far(),
                        here: MADE_HERE.load(Ordering::Relaxed),
                        waits: 0,
                        longest: Duration::ZERO,
                        ended: None,
                        told: None,
                    })
                }
            }
        }
    }
    let started = Instant::now();
    let made_here = claim(p);
    if made_here {
        let _noted = crate::stall::doing(crate::stall::Doing::PipelineMake, frame);
        make_here(p);
    } else {
        let _noted = crate::stall::doing(crate::stall::Doing::PipelineWait, frame);
        let (lock, done) = &DONE;
        let mut held = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut said = Duration::from_secs(60);
        while !p.is_resolved() {
            held = done.wait_timeout(held, Duration::from_secs(1)).unwrap_or_else(|e| e.into_inner()).0;
            if started.elapsed() >= said {
                said *= 2;
                tracing::warn!(
                    s = started.elapsed().as_secs(),
                    being_made = waiting(),
                    shaders = ?p.shaders,
                    "pipeline: a draw or dispatch is still waiting for it"
                );
            }
        }
    }
    let waited = started.elapsed();
    note_stall(p, frame, waited, made_here);
    let mut episode = EPISODE.lock().unwrap_or_else(|e| e.into_inner());
    let prev = IN_WAIT.fetch_sub(1, Ordering::AcqRel);
    if let Some(e) = episode.as_mut() {
        e.waits += 1;
        e.longest = e.longest.max(waited);
        if prev == 1 {
            e.ended = Some(Instant::now());
        }
    }
}

/// Ends the episode if no wait is under way and the last ended a second
/// ago or more: said in a line if it took a second or more.
fn end_episode() {
    let mut episode = EPISODE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(e) = episode.as_ref() else { return };
    let Some(ended) = e.ended else { return };
    if IN_WAIT.load(Ordering::Acquire) != 0 || ended.elapsed() < Duration::from_secs(1) {
        return;
    }
    let took = ended.duration_since(e.began);
    if took >= Duration::from_secs(1) {
        tracing::debug!(
            frames_begun_meanwhile = crate::frame::current().saturating_sub(e.frame),
            first_frame = e.frame,
            s = format_args!("{:.1}", took.as_secs_f64()),
            pipelines_made_meanwhile = made_so_far().saturating_sub(e.made),
            made_by_title_threads = MADE_HERE.load(Ordering::Relaxed).saturating_sub(e.here),
            waits = e.waits,
            longest_s = format_args!("{:.1}", e.longest.as_secs_f64()),
            still_being_made = waiting(),
            "pipelines: title threads waited for pipelines being made"
        );
    } else {
        SHORT[0].fetch_add(1, Ordering::Relaxed);
        SHORT[1].fetch_add(took.as_millis() as u64, Ordering::Relaxed);
    }
    *episode = None;
}

/// Says an episode under way every 30 s (its end is said by
/// [`end_episode`]; in one run it never ended, and no single wait reached
/// the minute that [`wait_for`] warns at): how long so far, the pipelines
/// made meanwhile (by anyone: loaded or compiled), and who is making what.
fn tell_episode() {
    const EVERY: Duration = Duration::from_secs(30);
    let mut episode = EPISODE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(e) = episode.as_mut() else { return };
    if e.told.unwrap_or(e.began).elapsed() < EVERY {
        return;
    }
    e.told = Some(Instant::now());
    let workers = WORKERS.load(Ordering::Relaxed);
    let busy = BUSY.load(Ordering::Relaxed);
    tracing::debug!(
        s = e.began.elapsed().as_secs(),
        first_frame = e.frame,
        frames_begun_meanwhile = crate::frame::current().saturating_sub(e.frame),
        pipelines_made_meanwhile = made_so_far().saturating_sub(e.made),
        made_by_title_threads = MADE_HERE.load(Ordering::Relaxed).saturating_sub(e.here),
        waits_ended = e.waits,
        title_threads_waiting = IN_WAIT.load(Ordering::Relaxed),
        title_threads_making = HERE_NOW.load(Ordering::Relaxed),
        workers_making = busy,
        workers_idle = workers.saturating_sub(busy),
        being_made = waiting(),
        "pipelines: title threads are waiting for pipelines being made (every 30 s while it lasts)"
    );
}

/// Starts, once, the thread that feeds the title's watchdog twice a second
/// while pipelines are queued or being made ([`WAITING`]) or a title thread
/// waits for one, or all the time ([`feeds_always`]) (its heartbeat changes,
/// as when the title advances: the watchdog ends the title after 30 seconds
/// without a change), and ends the wait episodes ([`end_episode`]).
///
/// While the queue is not empty, and not only while a title thread waits
/// in here: at its start the title maps its memory pool for some hundred
/// frames' worth of time without ending a frame, in no call of ours, and
/// that stretch grows with what the workers compile beside it (2.3 s with
/// every pipeline loaded from its blob in one run; with the blobs refused
/// and compiled anew, 88 s in another, and three more were ended by
/// the watchdog 30 s into it with no wait of ours under way).
fn feeder() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let spawned = std::thread::Builder::new().name("larp-watchdog-feed".into()).spawn(|| {
            let mut fed = false;
            loop {
                std::thread::sleep(Duration::from_millis(500));
                let at = HEARTBEAT.load(Ordering::Relaxed);
                if at != 0
                    && (WAITING.load(Ordering::Relaxed) != 0
                        || IN_WAIT.load(Ordering::Relaxed) != 0
                        || AT_PHASES.load(Ordering::Relaxed)
                        || feeds_always())
                {
                    // SAFETY: the heartbeat of this build of the title
                    // (`larp_loader::watchdog_heartbeat`), an aligned
                    // 8-byte value in its mapped data; the title only
                    // stores times there and compares them.
                    unsafe { (*(at as *const AtomicU64)).fetch_add(1, Ordering::Relaxed) };
                    FEEDS.fetch_add(1, Ordering::Relaxed);
                    if !fed {
                        fed = true;
                        if feeds_always() {
                            tracing::info!("title's watchdog: fed for the whole run (GPU-based validation is on)");
                        } else {
                            tracing::info!("title's watchdog: fed while pipelines are being made");
                        }
                    }
                }
                end_episode();
                tell_episode();
            }
        });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "title's watchdog: no thread to feed it");
        }
    });
}

/// Times the watchdog was fed ([`feeder`]).
static FEEDS: AtomicU64 = AtomicU64::new(0);

/// The waits past the frame's budget ([`wait_lasting`]) go only to work
/// the title asks for once (as first made they did not):
///
/// - Only in the frame a pipeline is first asked for. A program the title
///   runs every frame asks again in the next one and loses one frame's
///   output; one it runs once has no next frame. At world entry in one cold run
///   753 pipelines' lasting work and 562 others
///   were dropped in one frame; "made after drops" showed most of them
///   running every frame (CS_ComputeImposterTransform: 16,294 dispatches
///   dropped over 54 frames), and 15 of the 17 waits were lost, at
///   4 s a frame, until the 60 s the run had were gone.
/// - The pipeline waited for goes to the front of the queue: it waited
///   behind the 1,145 asked for before it, which a 4 s wait cannot outlast.
/// - In place of 60 s per run: waits bank a quarter of the time that
///   passes, up to this, so later once-work (a character baked as it
///   streams in) still finds some, and frames are held for no more than a
///   quarter of any long stretch.
const LASTING_BANK: Duration = Duration::from_secs(8);

/// Puts `p`, asked for and not taken by a worker yet, at the front of the queue.
fn bump(p: &Arc<Pending>) {
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if p.queue_state.load(Ordering::Acquire) == REQUESTED
        && !queue.requested.front().is_some_and(|front| Arc::ptr_eq(front, p))
    {
        // The entry further back is passed over once a worker has taken it.
        queue.requested.push_front(p.clone());
    }
}

/// A draw or dispatch keeps what it would write when its pipeline is still
/// being made:
///
/// - A graphics pipeline no worker has taken yet is made by the title's
///   thread that waits for it, within the frame's wait ([`wait`]), not
///   behind the queued ones. In one run the workers were
///   at the compute programs a change had made new (1,757 queued), and the
///   decoration bake's first draw (`PS_BakeDecorations`) waited
///   its 500 ms for one of them to come free and was dropped: its pipeline
///   was made 0.8 s after its first bind, the driver's part in 11 ms.
///   Graphics pipelines took a driver at most 2.1 s in those runs
///   (90% under 0.45 s); compute pipelines up to 14 s (90% under 2.6 s),
///   and are left to the workers.
/// - A draw or dispatch whose loss lasts ([`Pending::lasting`]) waits on
///   past the frame's wait ([`wait_lasting`]).
///
/// Takes `p` from the queue for the calling thread to make, if it is queued
/// and no worker has taken it ([`Queue::pop`] passes it over then); whether
/// it did.
fn claim(p: &Pending) -> bool {
    let _queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    let state = p.queue_state.load(Ordering::Relaxed);
    if state != QUEUED && state != REQUESTED {
        return false;
    }
    p.queue_state.store(MAKING, Ordering::Relaxed);
    true
}

/// Makes `p` on this thread ([`claim`]ed): counted as a worker counts it,
/// and the last one made says the queue ran out as a worker would (in one run
/// title threads made the last ones of world entry, and the "all
/// made" line after it never came).
fn make_here(p: &Arc<Pending>) {
    HERE_NOW.fetch_add(1, Ordering::Relaxed);
    p.make();
    HERE_NOW.fetch_sub(1, Ordering::Relaxed);
    MADE_HERE.fetch_add(1, Ordering::Relaxed);
    finished();
}

/// Pipelines made by the title's threads that waited for them ([`claim`]).
pub(crate) static MADE_HERE: AtomicU64 = AtomicU64::new(0);
/// Title threads making a pipeline now ([`make_here`]), workers making one
/// now, and workers started ([`workers`]).
static HERE_NOW: AtomicU64 = AtomicU64::new(0);
static BUSY: AtomicU64 = AtomicU64::new(0);
static WORKERS: AtomicU64 = AtomicU64::new(0);

/// Pipelines being made now, by workers and by title threads.
pub(crate) fn making_now() -> u64 {
    BUSY.load(Ordering::Relaxed) + HERE_NOW.load(Ordering::Relaxed)
}

/// What all of a frame's waits past its budget may take ([`wait_lasting`]).
const LASTING_FRAME: Duration = Duration::from_secs(4);

/// Waits on for `p` after the frame's budget ([`wait`]) when what its draw
/// or dispatch writes would be lost for good: up to [`LASTING_FRAME`] for
/// all of a frame's such waits together, and what is banked
/// ([`LASTING_BANK`]), so no frame is held anywhere near the title's watchdog (about 30 s
/// without its main thread advancing, `larp-loader` `hooks`). A compute
/// pipeline is waited for, not made here: one can take a driver many
/// seconds, and a wait can end.
fn wait_lasting(p: &Arc<Pending>, frame: u64) {
    let _zone = larp_tracy::zone!("pipeline: wait past the frame's budget");
    /// The frame `frame_spent` is of; what was taken of it; what is
    /// banked ([`LASTING_BANK`]) and when that was last counted.
    struct Spent {
        frame: u64,
        frame_spent: Duration,
        bank: Option<(Duration, Instant)>,
    }
    static SPENT: Mutex<Spent> = Mutex::new(Spent {
        frame: u64::MAX,
        frame_spent: Duration::ZERO,
        bank: None,
    });
    let left = {
        let mut spent = SPENT.lock().unwrap_or_else(|e| e.into_inner());
        if spent.frame != frame {
            (spent.frame, spent.frame_spent) = (frame, Duration::ZERO);
        }
        let now = Instant::now();
        let (banked, at) = spent.bank.unwrap_or((LASTING_BANK, now));
        let room = (banked + now.duration_since(at) / 4).min(LASTING_BANK);
        spent.bank = Some((room, now));
        let left = LASTING_FRAME.saturating_sub(spent.frame_spent).min(room);
        spent.frame_spent += left;
        if let Some((banked, _)) = spent.bank.as_mut() {
            *banked = banked.saturating_sub(left);
        }
        left
    };
    if left.is_zero() {
        return;
    }
    let started = Instant::now();
    let made_here = !p.computes() && claim(p);
    if made_here {
        make_here(p);
    } else {
        bump(p);
        until_made(p, left);
    }
    let waited = started.elapsed().min(left);
    note_stall(p, frame, waited, made_here);
    {
        let mut spent = SPENT.lock().unwrap_or_else(|e| e.into_inner());
        if spent.frame == frame {
            spent.frame_spent = spent.frame_spent.saturating_sub(left - waited);
        }
        if let Some((banked, _)) = spent.bank.as_mut() {
            *banked = (*banked + (left - waited)).min(LASTING_BANK);
        }
    }
    let kept = p.is_resolved();
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        tracing::debug!(
            frame,
            ms = waited.as_millis() as u64,
            kept,
            "pipeline: a draw or dispatch whose loss would last waited for it past the frame's budget (the first)"
        );
    });
    KEPT[usize::from(!kept)].fetch_add(1, Ordering::Relaxed);
    KEPT_MS.fetch_add(waited.as_millis() as u64, Ordering::Relaxed);
}

/// Waits past the frames' budgets ([`wait_lasting`]) that ended with the
/// pipeline made, and those that did not; and their milliseconds.
static KEPT: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static KEPT_MS: AtomicU64 = AtomicU64::new(0);

/// Waits until `p` is made or `left` has passed.
fn until_made(p: &Pending, left: Duration) {
    let started = Instant::now();
    let (lock, done) = &DONE;
    let mut held = lock.lock().unwrap_or_else(|e| e.into_inner());
    while !p.is_resolved() {
        let rest = left.saturating_sub(started.elapsed());
        if rest.is_zero() {
            break;
        }
        held = done.wait_timeout(held, rest).unwrap_or_else(|e| e.into_inner()).0;
    }
}

/// The key of the quad mask variant of the pipeline with `key`.
fn quad_key(key: &str) -> String {
    blake3::hash(format!("{key} quad mask").as_bytes()).to_hex()[..32].to_owned()
}

/// Title pipelines by key: the title's creation of one the list named
/// gets the one queued or made already, and so does a second creation of
/// the same.
static SHARED: Mutex<Option<HashMap<String, Arc<Pending>>>> = Mutex::new(None);

/// The one pipeline with `p`'s key.
pub(crate) fn shared(p: Pending) -> Arc<Pending> {
    let mut shared = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    shared.get_or_insert_with(HashMap::new).entry(p.key.clone()).or_insert_with(|| Arc::new(p)).clone()
}

/// Hands `p` to the workers unless it is queued or made, or one of its
/// shaders is skipped (`LARP_SKIP_PIPELINES`).
fn queue(p: &Arc<Pending>) {
    // One made and released already has its blob: its first draw makes it.
    if p.warmed.load(Ordering::Relaxed) {
        return;
    }
    if super::skipped_shader(&p.shaders).is_none() && !p.shaders.is_empty() {
        start(p, QUEUED);
    }
}

/// At the title's creation of a pipeline: the one with its key, queued for
/// the workers. The first creation starts the listed ones ([`listed`]).
pub(crate) fn created(p: Pending) -> Arc<Pending> {
    static LISTED: std::sync::Once = std::sync::Once::new();
    LISTED.call_once(listed);
    CREATED[usize::from(p.computes())].fetch_add(1, Ordering::Relaxed);
    let p = shared(p);
    queue(&p);
    p
}

/// Queues every pipeline the list of earlier runs names
/// (`super::created`), on a thread of its own, and starts the progress
/// ([`progress`]). The title creates its first pipelines in its first
/// seconds, before its menu; from then the workers have the whole set, the
/// second batch included, which the title itself creates only when its
/// world loads.
///
/// Prewarm quad mask variants ([`Pending::quad_of`]) only for pipeline
/// keys a previous draw requested. Many pipelines share render targets
/// with fading draws but never use the mask. A first request for a new
/// variant is handled by [`ready`], including its usual cache lookup.
fn listed() {
    HOLD.store(true, Ordering::Relaxed);
    let spawned = std::thread::Builder::new().name("larp-pipelines-listed".into()).spawn(|| {
        let began = Instant::now();
        let list = super::created::list();
        let bytes = super::created::container_bytes();
        let mut stored = super::created::ListedShaders::new(&bytes);
        let with_variant = super::created::quads();
        let [mut queued, mut variants, mut without_shader] = [0u64; 3];
        for listed in &list {
            let shaders: Option<Vec<Arc<Shader>>> = listed
                .shaders
                .iter()
                .map(|(stage, hash)| stored.resolve(stage, hash))
                .collect();
            let Some(shaders) = shaders else {
                without_shader += 1;
                continue;
            };
            let p = shared(Pending::new(shaders, listed.graphics()));
            queue(&p);
            queued += 1;
            if p.graphics.is_some() && with_variant.contains(p.key()) {
                queue(&shared(Pending::quad_of(&p)));
                variants += 1;
            }
        }
        tracing::info!(
            listed = list.len(),
            queued,
            quad_mask_variants = variants,
            without_a_stored_shader = without_shader,
            ms = began.elapsed().as_millis() as u64,
            "pipelines: those of the title's creations in earlier runs are queued"
        );
        LISTED_QUEUED.store(true, Ordering::Relaxed);
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "pipelines: no thread to queue the listed ones");
        LISTED_QUEUED.store(true, Ordering::Relaxed);
    }
    progress();
}

/// Whether [`listed`] has queued all it had.
static LISTED_QUEUED: AtomicBool = AtomicBool::new(false);

/// Whether the title is kept at its menu ([`holding_input`]).
static HOLD: AtomicBool = AtomicBool::new(false);

/// Whether the title gets no input yet: from its first creation of a
/// pipeline until the workers' queue has been empty for [`HOLD_EMPTY`]
/// with the listed pipelines queued. The title's menu shows and its world
/// does not start; the menu's own first batch is created within 4 s of
/// the first creation (58,003 graphics pipelines), far
/// faster than the workers make it, so a queue that long empty has no
/// more coming before a button is pressed. Held once: the pipelines the title creates
/// later (the second batch of a first run, with no list; tens in play)
/// are made beside the title.
pub fn holding_input() -> bool {
    HOLD.load(Ordering::Relaxed)
}

const HOLD_EMPTY: Duration = Duration::from_secs(3);

/// Whether the title stands in [`wait_until_all_made`] (its watchdog is
/// fed meanwhile, [`feeder`]).
static AT_PHASES: AtomicBool = AtomicBool::new(false);

/// Returns when no pipeline is queued or being made: called on the
/// title's thread where the title itself waits for all its pipeline jobs,
/// at the end of the routine that builds its render phases
/// (`frame_render_phases_create`).
/// That routine's constructors create the
/// title's second batch, some 23,500 pipelines, after the start is
/// pressed, and then wait with no limit for the console's compiles; here
/// a creation returns at once, so that wait is over at once and the world
/// started 23 s later with the batch still being made. In a run whose
/// list named the batch ([`listed`]) the queue is empty by then, and this
/// returns at once; in a first run the title stands on its loading screen
/// until the batch is made, the count at the top ([`progress`]).
pub fn wait_until_all_made() {
    let began = Instant::now();
    let waiting = WAITING.load(Ordering::Acquire);
    feeder();
    AT_PHASES.store(true, Ordering::Release);
    {
        let (lock, done) = &DONE;
        let mut held = lock.lock().unwrap_or_else(|e| e.into_inner());
        while (HOLD.load(Ordering::Acquire) && !LISTED_QUEUED.load(Ordering::Acquire))
            || WAITING.load(Ordering::Acquire) > 0
        {
            held = done
                .wait_timeout(held, Duration::from_millis(50))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
    AT_PHASES.store(false, Ordering::Release);
    tracing::info!(
        queued_at_its_start = waiting,
        ms = began.elapsed().as_millis() as u64,
        "pipelines: the title's render phases are built, it was held until every queued pipeline was made"
    );
}

/// Pipelines made of those ever queued (by workers and by title threads).
static FINISHED: AtomicU64 = AtomicU64::new(0);

/// One left the queue made.
fn finished() {
    FINISHED.fetch_add(1, Ordering::Relaxed);
    if WAITING.fetch_sub(1, Ordering::Relaxed) == 1 {
        say_drained();
    }
}

/// Starts the thread that shows the queue's progress across the top of
/// the picture while pipelines are being made, a bar and "made / of" for
/// the batch since the queue was last empty (while the title is held, and
/// later for a batch of [`SHOWN_FROM`] or more), and that ends the hold.
fn progress() {
    /// A batch smaller than this after the hold is not shown: small background
    /// bursts finish quietly on the worker pool without flashing the toast in play.
    const SHOWN_FROM: u64 = 256;
    let spawned = std::thread::Builder::new().name("larp-pipelines-progress".into()).spawn(|| {
        // What was finished when the batch began, and since when the queue is empty.
        let mut batch_from = FINISHED.load(Ordering::Relaxed);
        let mut batch_made_from = super::blobs::MADE.load(Ordering::Relaxed);
        let mut batch_loaded_from = super::blobs::LOADED.load(Ordering::Relaxed);
        let mut empty_since: Option<Instant> = None;
        let mut shown: Option<(u64, u64, bool)> = None;
        loop {
            std::thread::sleep(Duration::from_millis(250));
            let waiting = WAITING.load(Ordering::Relaxed);
            let made = FINISHED.load(Ordering::Relaxed).saturating_sub(batch_from);
            let of = made + waiting;
            let compiled = super::blobs::MADE.load(Ordering::Relaxed).saturating_sub(batch_made_from);
            let loaded = super::blobs::LOADED.load(Ordering::Relaxed).saturating_sub(batch_loaded_from);
            let loading_cache = loaded > 0 && loaded >= compiled;
            let hold = HOLD.load(Ordering::Relaxed);
            if waiting == 0 {
                let since = *empty_since.get_or_insert_with(Instant::now);
                if hold && LISTED_QUEUED.load(Ordering::Acquire) && since.elapsed() >= HOLD_EMPTY {
                    HOLD.store(false, Ordering::Release);
                    // Wake extra hold-only workers so they exit cleanly instead of staying parked.
                    AVAILABLE.notify_all();
                    tracing::info!(
                        made,
                        loaded_with_blob = super::blobs::LOADED.load(Ordering::Relaxed),
                        skipped_with_blob = super::blobs::PASSED_OVER.load(Ordering::Relaxed),
                        created_without_blob = super::blobs::MADE.load(Ordering::Relaxed),
                        "pipelines: every queued one is made, the title gets its input"
                    );
                    if std::env::var_os("LARP_PRELOAD").is_some_and(|v| v != "0") {
                        preload_done(made);
                    }
                }
                if !HOLD.load(Ordering::Relaxed) {
                    batch_from = FINISHED.load(Ordering::Relaxed);
                    batch_made_from = super::blobs::MADE.load(Ordering::Relaxed);
                    batch_loaded_from = super::blobs::LOADED.load(Ordering::Relaxed);
                    if shown.take().is_some() {
                        crate::overlay::hide_bottom_right();
                    }
                    continue;
                }
            } else {
                empty_since = None;
            }
            if (hold || of >= SHOWN_FROM) && shown != Some((made, of, loading_cache)) {
                shown = Some((made, of, loading_cache));
                crate::overlay::show_at_bottom_right(progress_panel(made, of, loading_cache));
            }
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "pipelines: no thread for their progress, the title is not held at its menu");
        HOLD.store(false, Ordering::Release);
        AVAILABLE.notify_all();
    }
}

/// The progress panel: percentage, count, and a bar under it.
fn progress_panel(made: u64, of: u64, loading_cache: bool) -> crate::overlay::Panel {
    use crate::overlay::{Band, Panel, Row, Span, Tone};
    let key = if loading_cache { "overlay.loading_pipelines" } else { "overlay.compiling_pipelines" };
    let title = larp_core::i18n::text(key);
    let pct = if of == 0 { 100 } else { ((made * 100) / of).min(100) };
    let count = format!("{pct}%  {made}/{of}");
    let title_w = larp_core::i18n::display_width(title) as u16;
    let count_w = larp_core::i18n::display_width(&count) as u16;
    let columns = (title_w.saturating_add(2).saturating_add(count_w)).max(42);
    let filled = if of == 0 { u16::MAX } else { (made * u64::from(u16::MAX) / of) as u16 };
    let bar_colour = if loading_cache { [34, 211, 238] } else { [255, 46, 136] };
    Panel {
        columns,
        rows: vec![
            Row {
                band: Band::Plain,
                spans: vec![
                    Span { column: 0, text: title.into(), tone: Tone::Text },
                    Span { column: columns.saturating_sub(count_w), text: count, tone: Tone::Value },
                ],
            },
            Row { band: Band::Meter { parts: vec![(filled, bar_colour)], mark: None, thick: 4 }, spans: Vec::new() },
        ],
    }
}

/// Title pipelines created (with shaders): graphics and mesh, compute.
static CREATED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Waits for `p` while frame `frame` has budget left ([`WAIT_BUDGET`]).
///
/// The frame's budget is one for all threads together: a thread that
/// waits takes what is left of it and gives back what it did not use.
/// Counted only when a wait had ended, the budget was one per thread: each
/// of the title's five recording threads began its first wait of a frame
/// with nothing counted yet and waited the whole half second, 2.5 s of
/// waiting in every frame in which pipelines were being made (several runs:
/// "2504 ms waiting for pipelines" in each such frame).
fn run_with_frame_budget(
    spent_lock: &Mutex<(u64, Duration)>,
    budget: Duration,
    frame: u64,
    f: impl FnOnce(Duration),
) {
    let left = {
        let mut spent = spent_lock.lock().unwrap_or_else(|e| e.into_inner());
        if spent.0 != frame {
            *spent = (frame, Duration::ZERO);
        }
        let left = budget.saturating_sub(spent.1);
        spent.1 += left;
        left
    };
    if left.is_zero() {
        return;
    }
    let started = Instant::now();
    f(left);
    let waited = started.elapsed().min(left);
    {
        let mut spent = spent_lock.lock().unwrap_or_else(|e| e.into_inner());
        // A frame that began meanwhile has its own budget.
        if spent.0 == frame {
            spent.1 = spent.1.saturating_sub(left - waited);
        }
    }
    #[cfg(feature = "diagnostics")]
    crate::copystat::add(
        crate::copystat::C::PipelineWaitUs,
        started.elapsed().as_micros() as u64,
    );
}

fn wait(p: &Arc<Pending>, frame: u64) {
    let _zone = larp_tracy::zone!("pipeline: wait in the frame's budget");
    // The frame the budget belongs to, and what was waited of it (or is
    // taken by a thread waiting now).
    static SPENT: Mutex<(u64, Duration)> = Mutex::new((u64::MAX, Duration::ZERO));
    run_with_frame_budget(&SPENT, WAIT_BUDGET, frame, |left| {
        // (A graphics pipeline takes a driver well under the budget mostly;
        // one made here can take longer, and the frame's budget is spent then.)
        if !p.computes() && claim(p) {
            make_here(p);
        } else {
            until_made(p, left);
        }
    });
}

/// Waits up to `budget` per title frame (shared across all threads) for a
/// worker to finish `p`, never calling `make_here()` on the title thread.
fn wait_budgeted(p: &Pending, frame: u64, budget: Duration) {
    let _zone = larp_tracy::zone!("pipeline: budgeted worker wait");
    static SPENT: Mutex<(u64, Duration)> = Mutex::new((u64::MAX, Duration::ZERO));
    run_with_frame_budget(&SPENT, budget, frame, |left| {
        until_made(p, left);
    });
}

/// Where a pipeline stands with the makers.
const NOT_QUEUED: u8 = 0;
/// Listed, or created by the title, and asked for by nothing yet.
const QUEUED: u8 = 1;
/// A draw or dispatch asks for it now ([`ready`]): ahead of the queued.
const REQUESTED: u8 = 2;
const MAKING: u8 = 3;

struct Queue {
    /// Compute pipelines, made ahead of the graphics variants: the slowest
    /// to make start with every worker free, not as the last few. (Each
    /// lane in the order queued: largest shaders first took a quarter
    /// longer, 2,164 s against 1,731 s for the whole set made anew.)
    compute_queued: VecDeque<Arc<Pending>>,
    queued: VecDeque<Arc<Pending>>,
    requested: VecDeque<Arc<Pending>>,
}

impl Queue {
    const fn new() -> Self {
        Self {
            compute_queued: VecDeque::new(),
            queued: VecDeque::new(),
            requested: VecDeque::new(),
        }
    }

    /// Queues a pipeline, or puts a queued one among those asked for.
    /// Returns whether it is new to the queue, or `None` if nothing changed.
    fn push(&mut self, p: &Arc<Pending>, priority: u8) -> Option<bool> {
        let prev = p.queue_state.load(Ordering::Relaxed);
        if prev >= priority {
            return None;
        }
        p.queue_state.store(priority, Ordering::Relaxed);
        if priority == REQUESTED {
            self.requested.push_back(p.clone());
        } else if p.computes() {
            self.compute_queued.push_back(p.clone());
        } else {
            self.queued.push_back(p.clone());
        }
        Some(prev == NOT_QUEUED)
    }

    fn pop(&mut self) -> Option<Arc<Pending>> {
        // A requested entry can have been claimed by a title thread ([`claim`]).
        let requested = std::iter::from_fn(|| self.requested.pop_front())
            .find(|p| p.queue_state.load(Ordering::Relaxed) == REQUESTED);
        // A queued entry can have been asked for since, and claimed.
        let p = requested
            .or_else(|| {
                std::iter::from_fn(|| self.compute_queued.pop_front())
                    .find(|p| p.queue_state.load(Ordering::Relaxed) == QUEUED)
            })
            .or_else(|| {
                std::iter::from_fn(|| self.queued.pop_front())
                    .find(|p| p.queue_state.load(Ordering::Relaxed) == QUEUED)
            })?;
        p.queue_state.store(MAKING, Ordering::Relaxed);
        Some(p)
    }
}
static QUEUE: Mutex<Queue> = Mutex::new(Queue::new());
static AVAILABLE: Condvar = Condvar::new();

/// Queues `p`, or puts it ahead of the queued for a draw that asks. Queue
/// changes and worker claims happen under the same lock.
fn start(p: &Arc<Pending>, priority: u8) {
    // An ask looks under the lock ([`Queue::push`]): a worker may be about
    // to release the pipeline it is making ([`Pending::make`]).
    if priority != REQUESTED && p.queue_state.load(Ordering::Relaxed) >= priority {
        return;
    }
    if !workers() {
        if p.queue_state.swap(MAKING, Ordering::Relaxed) == NOT_QUEUED {
            p.make();
        }
        return;
    }
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(new) = queue.push(p, priority) {
        if new {
            PEAK.fetch_max(WAITING.fetch_add(1, Ordering::Relaxed) + 1, Ordering::Relaxed);
        }
        AVAILABLE.notify_one();
    }
}

fn next(index: usize, steady: usize) -> Option<Arc<Pending>> {
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if leaves(index, steady, holding_input()) {
            return None;
        }
        if let Some(p) = queue.pop() {
            return Some(p);
        }
        queue = AVAILABLE.wait(queue).unwrap_or_else(|e| e.into_inner());
    }
}

/// How many workers make pipelines: three quarters of the logical
/// processors, 2 to 24. A worker is busy for the whole of a compile (the
/// driver's compiler runs on the calling thread), and the whole set is
/// made while the title stands at its menu ([`holding_input`]), where it
/// has little to do itself. On a 32-thread PC (16 cores) the
/// driver's compiles run side by side, at a cost each: the 176 compute
/// pipelines over 0.2 s that one run made one or two at a time took 344 s
/// there, 427 s with eight in flight (1.24 times as long each)
/// and 710 s with 24 (an offline warm of that time on an empty cache, our
/// translation on the same threads, 2.06 times): 8 / 1.24 = 6.5 and
/// 24 / 2.06 = 11.7 compiles' worth at once. Offline, 32 threads made the
/// 83,579 listed pipelines anew in 253 s.
///
/// Fewer on a PC with less memory ([`default_workers_for`]), and more
/// while the title is held at its menu ([`hold_workers_for`]): the second
/// count, of which those past the first leave when the hold ends.
/// `LARP_PRELOAD_THREADS` (or `LARP_PRELOAD_CPU`) sets the steady
/// (in-game) count: `low`, `medium`, `high`, `max` or a number. The
/// menu-hold count keeps its formula — a steady count forced down for a
/// driver that hangs on parallel in-game compiles still gets the full
/// prewarm at the menu — unless `LARP_HOLD_THREADS` (the same words)
/// sets it.
fn worker_count() -> (usize, usize) {
    let logical = std::thread::available_parallelism().map_or(4, |n| n.get());
    let ram_gib = total_ram_gib();
    let (preload_name, preload) = match std::env::var("LARP_PRELOAD_THREADS") {
        Ok(v) => ("LARP_PRELOAD_THREADS", Some(v)),
        Err(_) => ("LARP_PRELOAD_CPU", std::env::var("LARP_PRELOAD_CPU").ok()),
    };
    let asked = parse_thread_count(preload.as_deref(), logical);
    let hold_asked = parse_thread_count(std::env::var("LARP_HOLD_THREADS").ok().as_deref(), logical);
    let (workers, while_held) = worker_counts_for(asked, hold_asked, logical, ram_gib);
    let steady_from = if asked.is_some() { preload_name } else { "formula" };
    let hold_from = match hold_asked {
        Some(n) if n >= workers => "LARP_HOLD_THREADS",
        Some(_) => "LARP_HOLD_THREADS, raised to the steady count",
        None if hold_workers_for(logical, ram_gib) >= workers => "hold formula",
        None => "hold formula, raised to the steady count",
    };
    tracing::info!(
        workers,
        while_held,
        logical,
        ram_gib = ?ram_gib,
        steady_from,
        hold_from,
        "host pipeline workers: started"
    );
    (workers, while_held)
}

/// What a worker-count env asks for: `low`, `medium`, `high` or `max`
/// (scaled to `logical` processors), or a number, 1 to 32. `None` when it
/// is unset or none of those (the formula applies).
fn parse_thread_count(raw: Option<&str>, logical: usize) -> Option<usize> {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("low") => Some((logical / 4).max(1)),
        Some("medium" | "med") => Some((logical / 2).max(2)),
        Some("high") => Some((logical * 3 / 4).clamp(2, 24)),
        Some("max" | "full") => Some(logical.clamp(2, 32)),
        Some(n) => n.parse::<usize>().ok().map(|v| v.clamp(1, 32)),
        None => None,
    }
}

/// Installed physical RAM in GiB (rounded down), or `None` if unavailable.
fn total_ram_gib() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut mem = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..unsafe { std::mem::zeroed() }
    };
    // SAFETY: `dwLength` is initialized to the struct's exact size.
    if unsafe { GlobalMemoryStatusEx(&mut mem) } != 0 && mem.ullTotalPhys > 0 {
        Some(mem.ullTotalPhys >> 30)
    } else {
        None
    }
}

/// Default pipeline compiler worker count: scaled to CPU threads AND capped by
/// physical RAM so concurrent D3D12 driver compiles (~400–600 MB working set each)
/// do not exhaust system memory or thrash the pagefile on 16–32 GiB PCs.
///
/// Measured on 12 threads with 32 GiB, the whole set made anew (83,961
/// pipelines, the driver's own cache empty): 8 workers 2,104 s and 9.9 GB
/// private at most, 9 workers 1,854 s and 9.5 GB, 12 workers 1,723 s and
/// 11.5 GB with 13 GB of the PC's memory still free.
fn default_workers_for(logical: usize, ram_gib: Option<u64>) -> usize {
    let cpu_target = (logical * 3 / 4).clamp(2, 24);
    cpu_target.min(memory_cap(ram_gib)).max(2)
}

/// The most workers a PC's memory lets compile at once.
fn memory_cap(ram_gib: Option<u64>) -> usize {
    // (A PC sold with n GiB reports a little under it: 31 for 32.)
    match ram_gib {
        Some(gb) if gb <= 16 => 4,
        Some(gb) if gb <= 24 => 6,
        Some(gb) if gb <= 32 => 12,
        Some(gb) if gb <= 64 => 16,
        Some(_) => 24,
        None => 8,
    }
}

/// How many workers make pipelines while the title is held at its menu
/// ([`holding_input`]): one for each logical processor, up to 24 and to what
/// the memory lets ([`memory_cap`]). The title draws its menu and nothing
/// else then, and the workers stay below its threads' priority.
fn hold_workers_for(logical: usize, ram_gib: Option<u64>) -> usize {
    logical.clamp(2, 24).min(memory_cap(ram_gib)).max(default_workers_for(logical, ram_gib))
}

/// The steady and the menu-hold worker counts from what the two envs ask
/// ([`parse_thread_count`]): each unset count keeps its formula
/// ([`default_workers_for`], [`hold_workers_for`]), and the hold count is
/// never below the steady one — only the workers past the steady count
/// leave when the hold ends ([`leaves`]), and spawning fewer than it would
/// silently lower it.
fn worker_counts_for(
    asked: Option<usize>,
    hold_asked: Option<usize>,
    logical: usize,
    ram_gib: Option<u64>,
) -> (usize, usize) {
    let steady = asked.unwrap_or_else(|| default_workers_for(logical, ram_gib));
    let while_held = hold_asked.unwrap_or_else(|| hold_workers_for(logical, ram_gib)).max(steady);
    (steady, while_held)
}

/// Whether worker `index` leaves: one of those only the hold has
/// ([`hold_workers_for`]), once the hold is over.
fn leaves(index: usize, steady: usize, holding: bool) -> bool {
    index >= steady && !holding
}

/// The pipeline workers' stack size, if not the default (2 MiB).
///
/// The host driver compiles on these threads: under Wine, vkd3d-proton's
/// DXIL to SPIR-V translation recurses deep enough to pass 2 MiB on some of
/// the title's programs (taken from the Darner fork, `0a7cc751e`).
/// `LARP_WORKER_STACK_MB=<n>` sets it (`0`: the default); unset, 64 MiB
/// under Wine, the default elsewhere. Reserved, not committed: it costs
/// address space, not memory.
fn worker_stack() -> Option<usize> {
    let mb = std::env::var("LARP_WORKER_STACK_MB").ok().and_then(|v| v.trim().parse::<usize>().ok());
    match mb {
        Some(0) => None,
        Some(mb) => Some(mb.min(1024) << 20),
        None => crate::host::on_wine().then_some(64 << 20),
    }
}

/// Starts the workers ([`worker_count`]) on first use.
fn workers() -> bool {
    static RUNNING: OnceLock<bool> = OnceLock::new();
    *RUNNING.get_or_init(|| {
        let mut running = false;
        let (steady, while_held) = worker_count();
        for i in 0..while_held {
            let mut builder = std::thread::Builder::new().name(format!("larp-pipelines-{i}"));
            if let Some(stack) = worker_stack() {
                builder = builder.stack_size(stack);
            }
            let spawned = builder.spawn(move || {
                    let mut raised: Option<bool> = None;
                    loop {
                        let asked = Instant::now();
                        let Some(p) = next(i, steady) else {
                            WORKERS.fetch_sub(1, Ordering::Relaxed);
                            return;
                        };
                        // Below the title's own threads (loading, recording),
                        // but not while it is held at its menu, where it has
                        // little to do ([`raise_in_hold`]).
                        let raise = raised_now(holding_input(), raise_in_hold());
                        if raised != Some(raise) {
                            raised = Some(raise);
                            // SAFETY: a plain call on our own thread.
                            unsafe {
                                use windows::Win32::System::Threading::*;
                                let priority =
                                    if raise { THREAD_PRIORITY_NORMAL } else { THREAD_PRIORITY_BELOW_NORMAL };
                                let _ = SetThreadPriority(GetCurrentThread(), priority);
                            }
                        }
                        let began = Instant::now();
                        BUSY.fetch_add(1, Ordering::Relaxed);
                        p.make();
                        BUSY.fetch_sub(1, Ordering::Relaxed);
                        let ns = |d: Duration| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX);
                        WORKER_NS[0].fetch_add(ns(began - asked), Ordering::Relaxed);
                        WORKER_NS[1].fetch_add(ns(began.elapsed()), Ordering::Relaxed);
                        finished();
                    }
                });
            if let Err(e) = spawned {
                tracing::warn!(error = %e, "host pipeline workers: one not started");
            } else {
                WORKERS.fetch_add(1, Ordering::Relaxed);
                running = true;
            }
        }
        running
    })
}

/// Whether the workers run at normal priority while the title is held at
/// its menu ([`holding_input`]), and below normal only from then on.
/// `LARP_PIPELINE_HOLD_PRIORITY=normal|below`.
fn raise_in_hold() -> bool {
    static RAISE: OnceLock<bool> = OnceLock::new();
    *RAISE.get_or_init(|| parse_raise_in_hold(std::env::var("LARP_PIPELINE_HOLD_PRIORITY").ok().as_deref()))
}

fn parse_raise_in_hold(value: Option<&str>) -> bool {
    match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("normal" | "1") => true,
        Some("below" | "below_normal" | "0") => false,
        _ => RAISE_IN_HOLD_DEFAULT,
    }
}

const RAISE_IN_HOLD_DEFAULT: bool = false;

/// Whether a worker runs at normal priority for the pipeline it makes next.
fn raised_now(holding: bool, raise_in_hold: bool) -> bool {
    holding && raise_in_hold
}

/// The workers' time since the start, in ns: waiting for a pipeline to
/// make, and making them (of which the translations' and the host's are
/// `TRANSLATION_NS` and the blobs' counts). Read by [`say_drained`].
static WORKER_NS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The most pipelines waiting at once since the workers last ran out.
static PEAK: AtomicU64 = AtomicU64::new(0);

/// The workers ran out of work: the "host pipelines: all made" line, after
/// a batch of 10 or more.
fn say_drained() {
    use super::blobs::{LOADED, MADE};
    if PEAK.swap(0, Ordering::Relaxed) >= 10 {
        tracing::debug!(
            made = MADE.load(Ordering::Relaxed),
            loaded = LOADED.load(Ordering::Relaxed),
            made_by_title_threads = MADE_HERE.load(Ordering::Relaxed),
            kept_for_draws = KEPT_FOR_DRAWS.load(Ordering::Relaxed),
            kept_compute = KEPT_COMPUTE.load(Ordering::Relaxed),
            released_unasked = RELEASED.load(Ordering::Relaxed),
            evicted_from_vram = EVICTED_COUNT.load(Ordering::Relaxed),
            not_made_blob_on_disk = super::blobs::PASSED_OVER.load(Ordering::Relaxed),
            lasting_waits_kept = KEPT[0].load(Ordering::Relaxed),
            lasting_waits_lost = KEPT[1].load(Ordering::Relaxed),
            lasting_wait_ms = KEPT_MS.load(Ordering::Relaxed),
            retry_dropped = RETRIED[0].load(Ordering::Relaxed),
            retry_kept = RETRIED[1].load(Ordering::Relaxed),
            retry_wait_ms = RETRIED[2].load(Ordering::Relaxed),
            created_graphics = CREATED[0].load(Ordering::Relaxed),
            created_compute = CREATED[1].load(Ordering::Relaxed),
            short_wait_episodes = SHORT[0].load(Ordering::Relaxed),
            short_wait_episode_ms = SHORT[1].load(Ordering::Relaxed),
            watchdog_feeds = FEEDS.load(Ordering::Relaxed),
            resident_gb = format_args!("{:.1}", crate::host::private_resident() as f64 / 1e9),
            workers_waiting_s = WORKER_NS[0].load(Ordering::Relaxed) / 1_000_000_000,
            workers_making_s = WORKER_NS[1].load(Ordering::Relaxed) / 1_000_000_000,
            translating_s = super::TRANSLATION_NS[0].load(Ordering::Relaxed) / 1_000_000_000,
            waiting_for_translations_s =
                super::TRANSLATION_NS[1].load(Ordering::Relaxed) / 1_000_000_000,
            "host pipelines: all made"
        );
    }
}

/// Breakable-glass alpha prepass pixel shader that crashes AMD's `amdxc64`
/// shader compiler on RX 9060 XT / 9070 XT (RDNA 3/4). Skipped automatically
/// on AMD GPUs unless `LARP_AMD_GLASS_PREPASS=1`.
const AMD_GLASS_PREPASS: &str = "cad3ecfdcdcf2a7d";

/// Shader hashes whose pipelines are skipped via `LARP_LEAVE_OUT=<hash>[,...]`.
fn leave_out() -> &'static [String] {
    static HASHES: OnceLock<Vec<String>> = OnceLock::new();
    HASHES.get_or_init(|| {
        std::env::var("LARP_LEAVE_OUT")
            .unwrap_or_default()
            .split(',')
            .map(|h| h.trim().to_ascii_lowercase())
            .filter(|h| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()))
            .collect()
    })
}

fn amd_glass_left_out(shaders: &[Arc<Shader>]) -> bool {
    static KEEP: OnceLock<bool> = OnceLock::new();
    if *KEEP.get_or_init(|| std::env::var_os("LARP_AMD_GLASS_PREPASS").is_some_and(|v| v == "1")) {
        return false;
    }
    static IS_AMD: OnceLock<bool> = OnceLock::new();
    let is_amd = *IS_AMD.get_or_init(|| crate::host::host().is_some_and(|h| h.is_amd()));
    is_amd && shaders.iter().any(|s| s.hash.eq_ignore_ascii_case(AMD_GLASS_PREPASS))
}

fn left_out(shaders: &[Arc<Shader>]) -> Option<&'static str> {
    if !leave_out().is_empty() && shaders.iter().any(|s| leave_out().contains(&s.hash)) {
        return Some("named in LARP_LEAVE_OUT");
    }
    if amd_glass_left_out(shaders) {
        return Some("AMD amdxc64 breakable-glass prepass crash workaround (LARP_AMD_GLASS_PREPASS=1 keeps it)");
    }
    None
}

/// `LARP_PRELOAD=1` (off unless set): the run only makes the pipelines the
/// list of earlier runs names, then leaves before any input, once the
/// list and the blobs are on disk; the next start finds them all and its
/// hold at the menu is short. `LARP_PRELOAD_FLUSH_S` (default 120): how long
/// it waits at most for the blob writer before leaving.
fn preload_done(made: u64) {
    super::blobs::save_created();
    // The blobs are written by their own thread: until it has none left.
    let limit = Duration::from_secs(
        std::env::var("LARP_PRELOAD_FLUSH_S").ok().and_then(|s| s.parse().ok()).unwrap_or(PRELOAD_FLUSH_S),
    );
    let began = Instant::now();
    while !flushed(super::blobs::queued_writes(), began.elapsed(), limit) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let not_written = super::blobs::queued_writes();
    tracing::info!(made, blobs_not_written = not_written, "pipelines: preload done, leaving");
    std::process::exit(0);
}

const PRELOAD_FLUSH_S: u64 = 120;

/// Whether a preload run leaves: the blob writer has none queued (and had
/// a moment to be handed the last), or `limit` has passed. With a fixed
/// wait of 10 s a run of 12 workers left 5,722 of 74,632 blobs unwritten.
fn flushed(queued: u64, waited: Duration, limit: Duration) -> bool {
    waited >= limit || (queued == 0 && waited >= Duration::from_secs(1).min(limit))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_budget_defaults_to_eight_ms_and_zero_keeps_the_old_selection() {
        assert_eq!(parse_wait_ms(None), None);
        assert_eq!(parse_wait_ms(Some("")), None);
        assert_eq!(parse_wait_ms(Some("-5")), None);
        assert_eq!(parse_wait_ms(Some("invalid")), None);
        assert_eq!(parse_wait_ms(Some("0")), Some(0));
        assert_eq!(parse_wait_ms(Some(" 12 ")), Some(12));
        // Unset (or a value nothing could read): the default; 0: off; a count: itself.
        assert_eq!(DEFAULT_PIPELINE_WAIT, Duration::from_millis(8));
        assert_eq!(wait_budget_for(None), Some(DEFAULT_PIPELINE_WAIT));
        assert_eq!(wait_budget_for(Some(0)), None);
        assert_eq!(wait_budget_for(Some(8)), Some(Duration::from_millis(8)));
        assert_eq!(wait_budget_for(Some(500)), Some(Duration::from_millis(500)));
        // The later ask's cap is off unless asked for: nothing changes by default.
        assert_eq!(retry_cap_for(None), None);
        assert_eq!(retry_cap_for(Some(0)), None);
        assert_eq!(retry_cap_for(Some(150)), Some(Duration::from_millis(150)));
    }

    #[test]
    fn default_workers_are_capped_by_memory_and_never_exceed_the_processors_share() {
        // 12 threads: 9 by the processors, 8 with 32 GiB (reported as 31).
        assert_eq!(default_workers_for(12, Some(31)), 9);
        assert_eq!(default_workers_for(12, Some(32)), 9);
        assert_eq!(default_workers_for(24, Some(31)), 12);
        assert_eq!(default_workers_for(12, Some(15)), 4);
        assert_eq!(default_workers_for(12, Some(23)), 6);
        assert_eq!(default_workers_for(12, Some(63)), 9);
        assert_eq!(default_workers_for(12, None), 8);
        // A large PC keeps what it had without the cap.
        assert_eq!(default_workers_for(32, Some(63)), 16);
        assert_eq!(default_workers_for(32, Some(127)), 24);
        assert_eq!(default_workers_for(64, Some(255)), 24);
        // Never fewer than 2, and memory never raises the count.
        assert_eq!(default_workers_for(1, Some(7)), 2);
        assert_eq!(default_workers_for(4, Some(127)), 3);
    }

    fn pending(stage: &'static str, name: &str) -> Arc<Pending> {
        let shader = Arc::new(Shader {
            stage,
            hash: name.to_owned(),
            container_len: 0,
            container: std::sync::RwLock::new(None),
            on_disk: std::sync::atomic::AtomicBool::new(true),
            is_builder: false,
            translated: OnceLock::new(),
            quad: OnceLock::new(),
        });
        Arc::new(Pending::new(vec![shader], None))
    }

    fn drained(queue: &mut Queue) -> Vec<String> {
        std::iter::from_fn(|| queue.pop()).map(|p| p.shaders[0].hash.clone()).collect()
    }

    #[test]
    fn queue_makes_asked_first_then_compute_then_graphics() {
        let mut queue = Queue::new();
        let [v1, c1, v2, c2] =
            [pending("vertex", "v1"), pending("compute", "c1"), pending("vertex", "v2"), pending("compute", "c2")];
        for p in [&v1, &c1, &v2, &c2] {
            assert_eq!(queue.push(p, QUEUED), Some(true));
        }
        // Queued again changes nothing; asked for, it goes ahead of all.
        assert_eq!(queue.push(&v1, QUEUED), None);
        assert_eq!(queue.push(&v2, REQUESTED), Some(false));
        assert_eq!(drained(&mut queue), ["v2", "c1", "c2", "v1"]);
        assert_eq!(v1.queue_state.load(Ordering::Relaxed), MAKING);
    }

    #[test]
    fn queue_passes_over_one_a_title_thread_claimed() {
        let mut queue = Queue::new();
        let [a, b] = [pending("compute", "a"), pending("compute", "b")];
        queue.push(&a, QUEUED);
        queue.push(&b, QUEUED);
        a.queue_state.store(MAKING, Ordering::Relaxed);
        assert_eq!(drained(&mut queue), ["b"]);
    }

    #[test]
    fn hold_priority_switch_parses() {
        assert!(parse_raise_in_hold(Some("normal")));
        assert!(parse_raise_in_hold(Some(" 1 ")));
        assert_eq!(parse_raise_in_hold(Some("other")), RAISE_IN_HOLD_DEFAULT);
        assert!(!parse_raise_in_hold(Some("Below")));
        assert_eq!(parse_raise_in_hold(None), RAISE_IN_HOLD_DEFAULT);
    }

    #[test]
    fn the_hold_has_a_worker_for_each_processor_within_the_memory_and_the_extra_leave_after() {
        assert_eq!(hold_workers_for(12, Some(31)), 12);
        assert_eq!(hold_workers_for(12, Some(15)), 4);
        assert_eq!(hold_workers_for(12, Some(23)), 6);
        assert_eq!(hold_workers_for(16, Some(31)), 12);
        assert_eq!(hold_workers_for(32, Some(63)), 16);
        assert_eq!(hold_workers_for(64, Some(255)), 24);
        assert_eq!(hold_workers_for(1, None), 2);
        for (logical, ram) in [(1, None), (4, Some(7)), (12, Some(31)), (32, Some(127)), (128, Some(15))] {
            assert!(hold_workers_for(logical, ram) >= default_workers_for(logical, ram), "{logical} {ram:?}");
        }
        // Workers 0..9 stay; 9..12 leave once the hold is over, not before.
        assert!(!leaves(8, 9, false));
        assert!(!leaves(9, 9, true));
        assert!(leaves(9, 9, false));
        assert!(leaves(11, 9, false));
    }

    #[test]
    fn preload_threads_sets_the_steady_count_and_the_menu_hold_keeps_its_formula() {
        assert_eq!(parse_thread_count(None, 32), None);
        assert_eq!(parse_thread_count(Some("low"), 32), Some(8));
        assert_eq!(parse_thread_count(Some(" Medium "), 32), Some(16));
        assert_eq!(parse_thread_count(Some("high"), 32), Some(24));
        assert_eq!(parse_thread_count(Some("max"), 32), Some(32));
        assert_eq!(parse_thread_count(Some("2"), 32), Some(2));
        assert_eq!(parse_thread_count(Some("40"), 32), Some(32));
        assert_eq!(parse_thread_count(Some("nonsense"), 32), None);
        // A 32-thread PC with 31 GiB: both formulas give 12.
        assert_eq!(worker_counts_for(None, None, 32, Some(31)), (12, 12));
        // A steady count forced to 2 (a driver that hangs on parallel in-game
        // compiles) keeps the menu-hold formula; LARP_HOLD_THREADS overrides
        // it, never below the steady count.
        assert_eq!(worker_counts_for(Some(2), None, 32, Some(31)), (2, 12));
        assert_eq!(worker_counts_for(Some(2), Some(4), 32, Some(31)), (2, 4));
        assert_eq!(worker_counts_for(Some(2), Some(1), 32, Some(31)), (2, 2));
        // A steady count past the hold formula raises the hold with it.
        assert_eq!(worker_counts_for(Some(24), None, 32, Some(31)), (24, 24));
    }

    #[test]
    fn a_preload_run_leaves_when_the_writer_has_none_queued_or_at_its_limit() {
        let s = Duration::from_secs;
        assert!(!flushed(5, s(0), s(120)));
        assert!(!flushed(5, s(119), s(120)));
        assert!(flushed(5, s(120), s(120)));
        // Not in its first second: the last blobs may not be queued yet.
        assert!(!flushed(0, Duration::from_millis(500), s(120)));
        assert!(flushed(0, s(1), s(120)));
        assert!(flushed(0, s(0), s(0)));
    }

    #[test]
    fn workers_are_raised_only_while_the_title_is_held_and_only_if_asked() {
        assert!(raised_now(true, true));
        assert!(!raised_now(false, true));
        assert!(!raised_now(true, false));
        assert!(!raised_now(false, false));
    }

    #[test]
    fn vram_pso_budget_and_idle_frame_parsers_handle_defaults_and_overrides() {
        assert_eq!(parse_max_resident_psos(None), DEFAULT_MAX_RESIDENT_PSOS);
        assert_eq!(parse_max_resident_psos(Some("invalid")), DEFAULT_MAX_RESIDENT_PSOS);
        assert_eq!(parse_max_resident_psos(Some("0")), 0);
        assert_eq!(parse_max_resident_psos(Some(" 1024 ")), 1024);

        assert_eq!(parse_pso_idle_frames(None), DEFAULT_PSO_IDLE_FRAMES);
        assert_eq!(parse_pso_idle_frames(Some("0")), 1);
        assert_eq!(parse_pso_idle_frames(Some("240")), 240);
    }
}
