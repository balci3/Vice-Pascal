//! Shared fixed-cap VRAM ring buffer for Mesh Shader compute emulation on GPUs
//! without hardware mesh shader support (e.g. NVIDIA Pascal).
//!
//! Allocated lazily only when `!host.caps().mesh_shaders`, and accounted under
//! `Pool::MeshEmul` in `crate::hostmem` / `crate::cardmem`. GPUs with native
//! mesh shaders allocate 0 bytes here.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R32_UINT, DXGI_SAMPLE_DESC};
use windows::core::{s, Interface};

use crate::barriers::{
    ACCESS_COPY_DEST, ACCESS_INDEX_BUFFER, ACCESS_INDIRECT_ARGUMENT, ACCESS_SHADER_RESOURCE,
    ACCESS_UNORDERED_ACCESS, Buffer as BarrierBuffer, SYNC_COMPUTE_SHADING, SYNC_COPY,
    SYNC_EXECUTE_INDIRECT, SYNC_INDEX_INPUT, SYNC_VERTEX_SHADING,
};
use crate::host::{Host, HostList, host};
use crate::hostmem::Pool;

/// 8 GB cards (~7.2-8.0 GiB DXGI budget) use 80 MiB; 10-11 GB+ cards (~9.0-10.1 GiB)
/// get the full 160 MiB ring to halve epoch resets and GPU stalls.
const LOW_VRAM_BUDGET_BYTES: u64 = 8_704 << 20; // 8.5 GiB
const LOW_VRAM_RING_MB: u64 = 80; // 64 MiB vertex + 16 MiB index
const HIGH_VRAM_RING_MB: u64 = 160; // 128 MiB vertex + 32 MiB index
const MIN_RING_MB: u64 = 32;
const MAX_RING_MB: u64 = 1536;
const ALIGNMENT_BYTES: u64 = 64 * 1024;
const SLICE_ALIGN_BYTES: u64 = 16;
const DEFAULT_VERTEX_SHARE_PCT: u64 = 85;
const LEGACY_VERTEX_SHARE_PCT: u64 = 80;
const MIN_VERTEX_SHARE_PCT: u64 = 50;
const MAX_VERTEX_SHARE_PCT: u64 = 92;
const SLOTS: u32 = 8192;
pub(crate) const BANKS: usize = 2;
const SLOTS_PER_BANK: u32 = SLOTS / (BANKS as u32); // 4096 slots per bank (8192 total)
const CHUNK_SLOTS: u32 = 512; // matches MESH_BATCH_MAX; 8 chunks per bank
/// Slots one block of the shared epoch owns under
/// [`epoch_share_enabled`]: a list's typical batch is tens of draws, so one
/// block (4 KiB of arguments, 1 KiB of counters) is usually a list's whole
/// reset, and the block pool traverses once every `SLOTS / BLOCK` lists.
const SHARE_BLOCK_SLOTS: u32 = 64;
const SHARE_BLOCKS: u32 = SLOTS / SHARE_BLOCK_SLOTS;
const SHARE_BLOCK_ARGS_BYTES: u64 = SHARE_BLOCK_SLOTS as u64 * DRAW_ARGS_STRIDE_BYTES;
const SHARE_BLOCK_COUNTERS_BYTES: u64 = SHARE_BLOCK_SLOTS as u64 * COUNTERS_STRIDE_BYTES;
/// One argument set per ring slot: the title's `D3D12_DRAW_ARGUMENTS`
/// (`0..16`) or the legacy indexed replay's `D3D12_DRAW_INDEXED_ARGUMENTS`
/// (`0..20`), then the optional compaction pass's own indexed arguments at
/// [`COMPACT_INDEX_ARGS_OFFSET`] (`32..52`). The two never overlap, so a
/// semantic draw can fall back to its non-indexed arguments in place.
const DRAW_ARGS_STRIDE_BYTES: u64 = 64;
/// Byte offset of the compaction pass's `D3D12_DRAW_INDEXED_ARGUMENTS` inside
/// one slot's argument set. Word 8 (`+32`) is the index count, seeded to zero
/// and accumulated by the compact shader; word 9 (`+36`) is `InstanceCount`,
/// seeded to one.
pub(crate) const COMPACT_INDEX_ARGS_OFFSET: u64 = 32;
const COUNTERS_STRIDE_BYTES: u64 = 16;
const CHUNK_ARGS_BYTES: u64 = (CHUNK_SLOTS as u64) * DRAW_ARGS_STRIDE_BYTES;
const CHUNK_COUNTERS_BYTES: u64 = (CHUNK_SLOTS as u64) * COUNTERS_STRIDE_BYTES;
const INDIRECT_GROUPS_DEFAULT: u32 = 512;

/// Assumed thread-group budget of one record of an indirect mesh dispatch.
/// The real group counts live in GPU-side records the CPU never reads, so an
/// indirect draw's slice is sized by this assumption (per record, scaled by
/// the record count); the emulated compute clamps its writes to the slice and
/// silently drops groups past it. `LARP_MESH_EMUL_INDIRECT_GROUPS` overrides.
pub(crate) fn indirect_groups() -> u32 {
    static GROUPS: OnceLock<u32> = OnceLock::new();
    *GROUPS.get_or_init(|| {
        std::env::var("LARP_MESH_EMUL_INDIRECT_GROUPS")
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .filter(|g| *g > 0)
            .unwrap_or(INDIRECT_GROUPS_DEFAULT)
    })
}

/// Optional separate per-record group cap for depth-only shadow-map indirect
/// mesh dispatches (`LARP_SHADOW_INDIRECT_GROUPS`). Keeps main/color/water
/// passes at full `indirect_groups()` (e.g. 512) while cutting shadow-pass
/// ring reservation and wrap frequency by ~4x (e.g. 128).
pub(crate) fn shadow_indirect_groups_for(value: Option<&str>) -> Option<u32> {
    value
        .and_then(|s| s.trim().parse::<u32>().ok())
        .filter(|g| *g > 0)
}

pub(crate) fn shadow_indirect_groups() -> Option<u32> {
    static GROUPS: OnceLock<Option<u32>> = OnceLock::new();
    *GROUPS.get_or_init(|| {
        let cap = shadow_indirect_groups_for(
            std::env::var("LARP_SHADOW_INDIRECT_GROUPS").ok().as_deref(),
        );
        if let Some(g) = cap {
            tracing::info!(
                groups = g,
                "mesh-emul shadow indirect group cap enabled (LARP_SHADOW_INDIRECT_GROUPS)"
            );
        }
        cap
    })
}

/// Optional tighter per-record group cap for far sun-shadow cascades (>= 2)
/// and small local-light shadow arrays (`LARP_SHADOW_FAR_INDIRECT_GROUPS`).
/// Cuts ring reservation and wrap frequency on the ~74% of shadow draws that
/// target distant cascades or 256x256 local lights while keeping near cascades
/// (0 and 1) at full `LARP_SHADOW_INDIRECT_GROUPS`.
pub(crate) fn shadow_far_indirect_groups_for(value: Option<&str>) -> Option<u32> {
    shadow_indirect_groups_for(value)
}

pub(crate) fn shadow_far_indirect_groups() -> Option<u32> {
    static GROUPS: OnceLock<Option<u32>> = OnceLock::new();
    *GROUPS.get_or_init(|| {
        let cap = shadow_far_indirect_groups_for(
            std::env::var("LARP_SHADOW_FAR_INDIRECT_GROUPS").ok().as_deref(),
        );
        if let Some(g) = cap {
            tracing::info!(
                groups = g,
                "mesh-emul far-shadow indirect group cap enabled (LARP_SHADOW_FAR_INDIRECT_GROUPS)"
            );
        }
        cap
    })
}

/// `LARP_MESH_EMU_COMPACT` policy. Off is the legacy, byte-for-byte path:
/// the semantic draw replays every primitive slot non-indexed and the unpack
/// VS sends the culled words off-screen. On adds one GPU stream-compaction
/// dispatch per eligible draw, writing only live triangles into the ring's
/// (otherwise idle) index partition and swapping the replay for
/// `DrawIndexedInstanced`; 60-80% culled triangles then never enter IA/VS.
///
/// The mechanism is NVIDIA-validated (a discrete NVIDIA adapter is required;
/// AMD's position guard is not part of it) and every draw it cannot take
/// safely keeps the legacy replay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CompactPolicy {
    Off,
    NotNvidia,
    On,
}

pub(crate) fn compact_policy_for(value: Option<&str>, nvidia: bool) -> CompactPolicy {
    match value.map(str::trim) {
        Some("1") if nvidia => CompactPolicy::On,
        Some("1") => CompactPolicy::NotNvidia,
        _ => CompactPolicy::Off,
    }
}

pub(crate) fn compact_policy() -> CompactPolicy {
    static POLICY: OnceLock<CompactPolicy> = OnceLock::new();
    *POLICY.get_or_init(|| {
        let nvidia = host().is_some_and(|h| h.is_discrete_nvidia());
        let policy =
            compact_policy_for(std::env::var("LARP_MESH_EMU_COMPACT").ok().as_deref(), nvidia);
        match policy {
            CompactPolicy::On => tracing::info!(
                "mesh-emul compaction: enabled (LARP_MESH_EMU_COMPACT=1, discrete NVIDIA; \
                 GPU-compacted DrawIndexedInstanced replay, legacy non-indexed fallback kept)"
            ),
            CompactPolicy::NotNvidia => tracing::info!(
                "mesh-emul compaction: off (LARP_MESH_EMU_COMPACT=1 but the adapter is not a \
                 discrete NVIDIA GPU; the validated legacy replay is used)"
            ),
            CompactPolicy::Off => tracing::info!(
                "mesh-emul compaction: off (legacy non-indexed replay; set \
                 LARP_MESH_EMU_COMPACT=1 on a discrete NVIDIA GPU to opt in)"
            ),
        }
        policy
    })
}

pub(crate) fn compact_enabled() -> bool {
    compact_policy() == CompactPolicy::On
}

/// `LARP_MESH_EMU_EPOCH_SHARE`: share the args/counters epoch across the
/// title's lists instead of zeroing all `SLOTS` entries once per list. Off is
/// today's behaviour byte for byte (`record_epoch_reset` at every list start).
///
/// **S37 is killed: the gate is locked off ([`epoch_share_enabled`] returns
/// false for every value).** Both field runs with the gate on died at the
/// title's first emulated-mesh compute bind, deterministically, at
/// `nvwgf2umx.dll+0x6c0aea` (read of `0x18` through a null). The layer stack
/// of the `larp-next` crash (symbolised against its own PDB; the SHA
/// `577B960D` executable is the one shipped in `bin\`) is
/// `draw::Sent::set` → `ID3D12GraphicsCommandList::SetComputeRootDescriptorTable`
/// at `draw.rs:3603`, called from the first `bind` of the emulated compute
/// (`run_mesh_emul`, `draw.rs:5825`). The faulting instruction is
/// `mov ecx, [rcx+0x18]` where `rcx` is the UMD's own descriptor-table object
/// taken from its root-signature state (`[rs+0x7588]`, non-sampler tables):
/// that object is null, i.e. the UMD's command-list state for tables was never
/// established. Every value this call carries (root parameter, root signature,
/// heap id, GPU descriptor handle) is identical with the gate on and off, and
/// the reset templates (`args_reset_src`, `make_reset_templates`) predate the
/// gate and are exercised by the working per-list path, so the crash is not
/// produced by them; it is produced by the different command stream the gate
/// records ahead of that bind, and nothing in this crate can repair or even
/// observe that driver-side state. A half-fix cannot be verified without
/// another crash, so the shared path is quarantined: the machinery is kept
/// reachable only by a future, separately proven change.
///
/// On, the epoch's slot space is a process-wide pool of [`SHARE_BLOCK_SLOTS`]
/// slot blocks: a block is owned by one recording until it is used up, and
/// the owner records a *targeted* reset of that block (its 4 KiB of arguments
/// and 1 KiB of counters, four narrow buffer barriers) before its first
/// compute writes it. A list that starts after another began its own block
/// therefore never writes a slot whose previous owner's reset could land
/// between its compute and its replay: every list carries the reset of every
/// slot it uses, so the order the lists are submitted in cannot lose a draw
/// (`experiments`, `epoch_share_*`). The 640 KiB full-range copy and the four
/// full-range args/counters barriers a list used to record are gone; only the
/// vertex/index transitions remain (they were per batch before and after too).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EpochShare {
    Off,
    On,
}

pub(crate) fn epoch_share_for(value: Option<&str>) -> EpochShare {
    match value.map(str::trim) {
        Some(v) if matches!(v.to_ascii_lowercase().as_str(), "1" | "on" | "true") => EpochShare::On,
        _ => EpochShare::Off,
    }
}

/// The gate, **locked closed**: S37 is killed (see the module's `EpochShare`
/// note). The block-pool machinery below stays in the tree, type-checked and
/// unit-tested, but no environment value can reach it: every run takes the
/// per-list path byte for byte. The one startup line still reports which path
/// runs, and a value that asks for the shared one is told it is ignored, so an
/// owner who kept `LARP_MESH_EMU_EPOCH_SHARE=1` in a launcher is not misled.
pub(crate) fn epoch_share_enabled() -> bool {
    static POLICY: OnceLock<bool> = OnceLock::new();
    *POLICY.get_or_init(|| {
        let asked = epoch_share_for(std::env::var("LARP_MESH_EMU_EPOCH_SHARE").ok().as_deref());
        if asked == EpochShare::On {
            tracing::warn!(
                "mesh-emul epoch: LARP_MESH_EMU_EPOCH_SHARE is ignored (S37 quarantined: with the \
                 shared epoch the title's first emulated-mesh compute bind crashed in nvwgf2umx, \
                 a null read inside a root-descriptor-table call; the per-list epoch runs \
                 instead). The field A/B that reopens it needs a driver-side fix, not this gate."
            );
        }
        tracing::info!(
            "mesh-emul epoch: per list (byte for byte; the args/counters ring is re-zeroed once \
             per title list; the {}-slot shared block pool is quarantined, \
             LARP_MESH_EMU_EPOCH_SHARE=1 is ignored)",
            SHARE_BLOCK_SLOTS,
        );
        false
    })
}

/// `LARP_MESH_EMU_MEMO` policy: the within-batch memo of an emulated mesh
/// compute's *output* (the ring slice a draw's compute wrote). Off is the
/// legacy path byte for byte: a draw always runs its own compute dispatch.
///
/// On reuses the slice of an earlier draw of the same batch when that draw's
/// compute bind was bit-identical (the same lowered compute pipeline, the same
/// group budget, the same ring slice capacities, the same descriptor heaps and
/// the same title root state). The compute of a mesh shader is a function of
/// its bindings alone (it writes positions and packed primitive words into its
/// own ring slice; the render target, viewport and pass play no part), so an
/// identical bind is an identical output, and only the replay has to run.
/// The memo lives exactly as long as the batch it was built in: one flush
/// ([`crate::draw::State::flush_mesh_batch`]) or ring epoch reset ends it, so a
/// cached slice is never read after the epoch that filled it could have reused
/// its VRAM.
///
/// This is deliberately *not* a cross-frame cache: the mesh shader's own
/// culling and its vertex transform read the view's constants (the packed
/// primitive word's bit 31 is set by the title's shader from its own
/// visibility tests, `lower.rs` `emit_indices`), so a camera move changes
/// every output and a cross-frame cache would have to prove otherwise per draw.
pub(crate) fn memo_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        let on = std::env::var("LARP_MESH_EMU_MEMO")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true"));
        if on {
            tracing::info!(
                "mesh-emul memo: enabled (LARP_MESH_EMU_MEMO=1; within-batch compute-output \
                 reuse: an identical compute bind in the same batch reuses its ring slice and \
                 skips its dispatch; every miss keeps the validated legacy dispatch)"
            );
        } else {
            tracing::info!(
                "mesh-emul memo: off (every emulated mesh draw runs its own compute dispatch; \
                 set LARP_MESH_EMU_MEMO=1 to reuse an identical bind's output within a batch)"
            );
        }
        on
    })
}

/// `LARP_MESH_EMU_TIGHT_RESERVE`: size a legacy emulated-mesh ring slice by
/// the emitter's own per-group write ceiling instead of the D3D12 spec maxima
/// (256 vertices / 256 primitives). Off is today's reservation, byte for byte.
///
/// The emitter writes at most `min(declared, threads)` vertices per group
/// (`lower.rs:2789-2798`) and `mesh_prologue` refuses a group past 128 threads
/// (`lower.rs:6340`), so no legacy group can write more than 128 vertex slots.
/// Its legacy index replay appends three index words per exported primitive
/// (`lower.rs:14960-15048`), and the mesh program's own declared primitive
/// maximum is the hardware bound on those exports (`lower.rs:6340` refuses one
/// past 256). Sized by those two numbers, a slice still covers every write the
/// emitter can prove, and the ring's epoch lasts more draws.
pub(crate) fn tight_reserve_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        let on = std::env::var("LARP_MESH_EMU_TIGHT_RESERVE")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true"));
        if on {
            tracing::info!(
                "mesh-emul ring: tight reservation on (LARP_MESH_EMU_TIGHT_RESERVE=1; legacy \
                 slices sized by the emitter's proven per-group write ceiling + one step of \
                 slack, instead of the 256/256 D3D12 spec maxima)"
            );
        } else {
            tracing::info!(
                "mesh-emul ring: tight reservation off (legacy slices keep the 256/256 D3D12 \
                 spec maxima byte for byte; set LARP_MESH_EMU_TIGHT_RESERVE=1 to size them by \
                 the emitter's proven write ceiling)"
            );
        }
        on
    })
}

/// One step of headroom over the proven per-group ceiling, and the D3D12 spec
/// ceiling the tight value may never exceed (so it never grows today's slice).
const TIGHT_RESERVE_SLACK: u32 = 8;
const GROUP_CAP_CEILING: u32 = 256;

/// The legacy (non-semantic) emulation's per-group reservation caps, from the
/// emitter's own formulas (read only):
///
/// - vertices: the emitter writes `min(declared, threads)` slots per group
///   (`lower.rs:2789-2798`; one lane owns one slot), and it refuses a mesh
///   program past 128 threads (`lower.rs:6340`), so 128 is the hard ceiling.
/// - primitives: the legacy index replay appends three words per exported
///   primitive across the group's lanes (`lower.rs:14960-15048`), so the bound
///   is the program's own declared maximum (`lower.rs:6340` refuses past 256).
///
/// Both add [`TIGHT_RESERVE_SLACK`] and clamp to [`GROUP_CAP_CEILING`]: one
/// step of headroom, never below the proven write and never above today's.
pub(crate) fn legacy_group_caps(
    threads: u32,
    max_vertices: u32,
    max_primitives: u32,
) -> (u32, u32) {
    let threads = threads.max(1);
    let vertex_written = max_vertices.max(1).min(threads);
    let vertices = vertex_written
        .saturating_add(TIGHT_RESERVE_SLACK)
        .min(GROUP_CAP_CEILING)
        .max(1);
    let primitives = max_primitives
        .max(1)
        .saturating_add(TIGHT_RESERVE_SLACK)
        .min(GROUP_CAP_CEILING);
    (vertices, primitives)
}

/// The ring's wraps/flushes/draws oracle (always on: the A/B runs the same
/// binary with the tight reserve toggled, so both sides must report).
/// `mesh-emul ring: wraps=W flushes=F draws=D (avg D/F a flush)` tells whether
/// an epoch lasted longer; the wrap cause says which partition bound it.
static RING_WRAPS: AtomicU64 = AtomicU64::new(0);
static RING_WRAP_VERTEX: AtomicU64 = AtomicU64::new(0);
static RING_WRAP_INDEX: AtomicU64 = AtomicU64::new(0);
static RING_WRAP_SLOTS: AtomicU64 = AtomicU64::new(0);
static RING_EPOCHS: AtomicU64 = AtomicU64::new(0);
static RING_FLUSHES: AtomicU64 = AtomicU64::new(0);
static RING_DRAWS: AtomicU64 = AtomicU64::new(0);
static RING_SAID_DRAWS: AtomicU64 = AtomicU64::new(0);
static RING_SAID_FLUSHES: AtomicU64 = AtomicU64::new(0);
static RING_SAID_WRAPS: AtomicU64 = AtomicU64::new(0);
/// The epoch-share oracle ([`epoch_share_enabled`]): `RING_EPOCHS` counts the
/// args namespace's epochs in both paths (one per list when off, one per block
/// pool traversal when on), and the rest count the targeted resets and the
/// bytes and barrier records the ring's epoch machinery spent (in both paths,
/// so an A/B on the same binary compares them).
static RING_BLOCK_RESETS: AtomicU64 = AtomicU64::new(0);
static RING_RESET_COPY_BYTES: AtomicU64 = AtomicU64::new(0);
static RING_RESET_BARRIERS: AtomicU64 = AtomicU64::new(0);
static RING_SAID_EPOCHS: AtomicU64 = AtomicU64::new(0);
static RING_SAID_BLOCK_RESETS: AtomicU64 = AtomicU64::new(0);
static RING_SAID_COPY_BYTES: AtomicU64 = AtomicU64::new(0);
static RING_SAID_BARRIERS: AtomicU64 = AtomicU64::new(0);
/// Draws per report line: eight memo windows, so a frame's several thousand
/// draws do not flood the log while a horizon run still shows the trend.
const RING_REPORT_EVERY: u64 = 65_536;

/// `LARP_MESH_EMU_KEEP_SLOTS`: preserve untouched args/counters slots across
/// vertex/index wraps instead of resetting `slot = 0` and forcing a 40 KiB
/// `CopyBufferRegion` + 6 barriers on every wrap. Defaults ON; set `0`/`off` to
/// restore legacy per-wrap chunk resets for A/B testing.
pub(crate) fn keep_slots_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        let on = !std::env::var("LARP_MESH_EMU_KEEP_SLOTS")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false"));
        tracing::info!(
            on,
            "mesh-emul ring: keep slots across vertex/index wraps (LARP_MESH_EMU_KEEP_SLOTS)"
        );
        on
    })
}

/// `LARP_MESH_EMU_DEFER_FIXED`: record graphics-only fixed-function state
/// changes (viewports, scissors, blend factor, stencil ref, depth bounds) inside
/// the deferred mesh batch instead of flushing the entire compute->graphics batch
/// on each change. Defaults ON; set `0`/`off` to restore per-change flushes for A/B.
pub(crate) fn defer_fixed_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        let on = !std::env::var("LARP_MESH_EMU_DEFER_FIXED")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false"));
        tracing::info!(
            on,
            "mesh-emul ring: defer fixed-function state changes in batch (LARP_MESH_EMU_DEFER_FIXED)"
        );
        on
    })
}

/// `LARP_MESH_EMU_DEFER_PS_STORES`: do not force a compute->graphics batch flush
/// after every mesh draw whose pixel shader writes a UAV (e.g. streaming feedback).
/// Legal in D3D12 because graphics replays preserve exact 0..N order and every
/// title `ResourceBarrier`/copy/clear in `list.rs` already flushes the batch first.
/// Defaults ON; set `0`/`off` to restore per-draw `ps_stores` flushes for A/B.
pub(crate) fn defer_ps_stores_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        let on = !std::env::var("LARP_MESH_EMU_DEFER_PS_STORES")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false"));
        tracing::info!(
            on,
            "mesh-emul ring: batch pixel-shader UAV store draws until barrier (LARP_MESH_EMU_DEFER_PS_STORES)"
        );
        on
    })
}

/// Primary reason a deferred emulated-mesh batch was flushed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum FlushReason {
    Wrap = 0,
    PsStores = 1,
    BatchMax = 2,
    Heaps = 3,
    Targets = 4,
    FixedState = 5,
    NonMeshDraw = 6,
    Dispatch = 7,
    ListBoundary = 8,
}

const FLUSH_REASON_COUNT: usize = 9;
static FLUSH_REASONS: [AtomicU64; FLUSH_REASON_COUNT] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];
static FLUSH_REASONS_SAID: [AtomicU64; FLUSH_REASON_COUNT] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];
static ALLOC_DIRECT_COUNT: AtomicU64 = AtomicU64::new(0);
static ALLOC_INDIRECT_COUNT: AtomicU64 = AtomicU64::new(0);
static ALLOC_RESERVE_BYTES: AtomicU64 = AtomicU64::new(0);
static ALLOC_SAID_DIRECT: AtomicU64 = AtomicU64::new(0);
static ALLOC_SAID_INDIRECT: AtomicU64 = AtomicU64::new(0);
static ALLOC_SAID_RESERVE: AtomicU64 = AtomicU64::new(0);
static RING_SAID_FRAME: AtomicU64 = AtomicU64::new(0);

/// Records direct vs indirect allocation counts and reserved vertex+index bytes.
pub(crate) fn note_alloc(indirect: bool, vertex_bytes: u64, index_bytes: u64) {
    if indirect {
        ALLOC_INDIRECT_COUNT.fetch_add(1, Ordering::Relaxed);
    } else {
        ALLOC_DIRECT_COUNT.fetch_add(1, Ordering::Relaxed);
    }
    ALLOC_RESERVE_BYTES.fetch_add(vertex_bytes.saturating_add(index_bytes), Ordering::Relaxed);
}

/// Counts one flushed emulated-mesh batch of `draws` deferred draws with its trigger reason.
pub(crate) fn note_flush(draws: u64, reason: FlushReason) {
    FLUSH_REASONS[reason as usize].fetch_add(1, Ordering::Relaxed);
    RING_FLUSHES.fetch_add(1, Ordering::Relaxed);
    let total = RING_DRAWS.fetch_add(draws, Ordering::Relaxed) + draws;
    let said = RING_SAID_DRAWS.load(Ordering::Relaxed);
    if total < said + RING_REPORT_EVERY {
        return;
    }
    if RING_SAID_DRAWS
        .compare_exchange(said, total, Ordering::Relaxed, Ordering::Relaxed)
        .is_err()
    {
        return;
    }
    let flushes = RING_FLUSHES.load(Ordering::Relaxed);
    let wraps = RING_WRAPS.load(Ordering::Relaxed);
    let said_flushes = RING_SAID_FLUSHES.swap(flushes, Ordering::Relaxed);
    let said_wraps = RING_SAID_WRAPS.swap(wraps, Ordering::Relaxed);
    let window_draws = total - said;
    let window_flushes = flushes.saturating_sub(said_flushes);
    let window_wraps = wraps.saturating_sub(said_wraps);
    let epochs = RING_EPOCHS.load(Ordering::Relaxed);
    let block_resets = RING_BLOCK_RESETS.load(Ordering::Relaxed);
    let copy_bytes = RING_RESET_COPY_BYTES.load(Ordering::Relaxed);
    let barriers = RING_RESET_BARRIERS.load(Ordering::Relaxed);
    let window_epochs = epochs.saturating_sub(RING_SAID_EPOCHS.swap(epochs, Ordering::Relaxed));
    let window_block_resets =
        block_resets.saturating_sub(RING_SAID_BLOCK_RESETS.swap(block_resets, Ordering::Relaxed));
    let window_copy_kb = copy_bytes.saturating_sub(RING_SAID_COPY_BYTES.swap(copy_bytes, Ordering::Relaxed))
        / 1024;
    let window_barriers =
        barriers.saturating_sub(RING_SAID_BARRIERS.swap(barriers, Ordering::Relaxed));
    let mut r = [0u64; FLUSH_REASON_COUNT];
    for i in 0..FLUSH_REASON_COUNT {
        let cur = FLUSH_REASONS[i].load(Ordering::Relaxed);
        r[i] = cur.saturating_sub(FLUSH_REASONS_SAID[i].swap(cur, Ordering::Relaxed));
    }
    let cur_dir = ALLOC_DIRECT_COUNT.load(Ordering::Relaxed);
    let cur_ind = ALLOC_INDIRECT_COUNT.load(Ordering::Relaxed);
    let cur_res = ALLOC_RESERVE_BYTES.load(Ordering::Relaxed);
    let w_dir = cur_dir.saturating_sub(ALLOC_SAID_DIRECT.swap(cur_dir, Ordering::Relaxed));
    let w_ind = cur_ind.saturating_sub(ALLOC_SAID_INDIRECT.swap(cur_ind, Ordering::Relaxed));
    let w_res = cur_res.saturating_sub(ALLOC_SAID_RESERVE.swap(cur_res, Ordering::Relaxed));
    let avg_res_kb = w_res.checked_div((w_dir + w_ind).max(1) * 1024).unwrap_or(0);
    let cur_frame = crate::frame::current();
    let prev_frame = RING_SAID_FRAME.swap(cur_frame, Ordering::Relaxed);
    let w_frames = cur_frame.saturating_sub(prev_frame).max(1);
    let f_div = w_frames as f64;
    let window_nonwrap = window_flushes.saturating_sub(r[FlushReason::Wrap as usize]);
    let avg = |draws: u64, flushes: u64| {
        if flushes > 0 {
            draws as f64 / flushes as f64
        } else {
            0.0
        }
    };
    tracing::warn!(
        "mesh-emul ring: wraps={} (vertex={} index={} slots={}) flushes={} draws={} \
         (avg {:.1} draws/flush; window {} draws / {} flushes = {:.1}, {} wraps) \
         per_frame(frames={} draws={:.0} flushes={:.1} wraps={:.1} nonwrap={:.1} barriers={:.0}) \
         epochs={} shared={} (window epochs={} blockresets={} copy_kb={} barriers={}) tight={} keep_slots={} \
         reasons(wrap={} ps={} max={} heap={} rtv={} fixed={} draw={} disp={} list={}) \
         alloc(dir={} ind={} avg_res_kb={})",
        wraps,
        RING_WRAP_VERTEX.load(Ordering::Relaxed),
        RING_WRAP_INDEX.load(Ordering::Relaxed),
        RING_WRAP_SLOTS.load(Ordering::Relaxed),
        flushes,
        total,
        avg(total, flushes),
        window_draws,
        window_flushes,
        avg(window_draws, window_flushes),
        window_wraps,
        w_frames,
        window_draws as f64 / f_div,
        window_flushes as f64 / f_div,
        window_wraps as f64 / f_div,
        window_nonwrap as f64 / f_div,
        window_barriers as f64 / f_div,
        epochs,
        epoch_share_enabled(),
        window_epochs,
        window_block_resets,
        window_copy_kb,
        window_barriers,
        tight_reserve_enabled(),
        keep_slots_enabled(),
        r[FlushReason::Wrap as usize],
        r[FlushReason::PsStores as usize],
        r[FlushReason::BatchMax as usize],
        r[FlushReason::Heaps as usize],
        r[FlushReason::Targets as usize],
        r[FlushReason::FixedState as usize],
        r[FlushReason::NonMeshDraw as usize],
        r[FlushReason::Dispatch as usize],
        r[FlushReason::ListBoundary as usize],
        w_dir,
        w_ind,
        avg_res_kb,
    );
}

/// Counts one ring wrap by the partition(s) that bound it.
fn note_wrap(vertex: bool, index: bool, slots: bool) {
    RING_WRAPS.fetch_add(1, Ordering::Relaxed);
    if vertex {
        RING_WRAP_VERTEX.fetch_add(1, Ordering::Relaxed);
    }
    if index {
        RING_WRAP_INDEX.fetch_add(1, Ordering::Relaxed);
    }
    if slots {
        RING_WRAP_SLOTS.fetch_add(1, Ordering::Relaxed);
    }
}

static MEMO_HITS: AtomicU64 = AtomicU64::new(0);
static MEMO_MISSES: AtomicU64 = AtomicU64::new(0);
/// The totals the previous report line saw, so each line carries its window
/// (and only one recording thread claims a window).
static MEMO_SAID_TOTAL: AtomicU64 = AtomicU64::new(0);
static MEMO_SAID_HITS: AtomicU64 = AtomicU64::new(0);
static MEMO_SAID_MISSES: AtomicU64 = AtomicU64::new(0);
/// Host nanoseconds a memo miss spent in the compute bind + dispatch, and the
/// draws those samples came from ([`note_memo`]'s estimate of what a hit saves).
static MEMO_HOST_NANOS: AtomicU64 = AtomicU64::new(0);
static MEMO_HOST_SAMPLES: AtomicU64 = AtomicU64::new(0);
/// Classified draws per report line; every window emits one WARN so a run's
/// log shows the rate through a horizon window, not only its first moments.
const MEMO_REPORT_EVERY: u64 = 8192;

/// Counts one emulated mesh draw's memo outcome while the policy is on.
/// `host_nanos` is the compute bind + dispatch time of a miss (0 for a hit):
/// `hits * average` is the host time the memo kept off the title's thread.
pub(crate) fn note_memo(hit: bool, host_nanos: u64) {
    if hit {
        MEMO_HITS.fetch_add(1, Ordering::Relaxed);
    } else {
        MEMO_MISSES.fetch_add(1, Ordering::Relaxed);
        if host_nanos > 0 {
            MEMO_HOST_NANOS.fetch_add(host_nanos, Ordering::Relaxed);
            MEMO_HOST_SAMPLES.fetch_add(1, Ordering::Relaxed);
        }
    }
    let hits = MEMO_HITS.load(Ordering::Relaxed);
    let misses = MEMO_MISSES.load(Ordering::Relaxed);
    let total = hits + misses;
    let said_total = MEMO_SAID_TOTAL.load(Ordering::Relaxed);
    if total < said_total + MEMO_REPORT_EVERY {
        return;
    }
    if MEMO_SAID_TOTAL
        .compare_exchange(
            said_total,
            total,
            Ordering::Relaxed,
            Ordering::Relaxed,
        )
        .is_err()
    {
        return;
    }
    let said_hits = MEMO_SAID_HITS.swap(hits, Ordering::Relaxed);
    let said_misses = MEMO_SAID_MISSES.swap(misses, Ordering::Relaxed);
    let (window_hits, window_misses) = (
        hits.saturating_sub(said_hits),
        misses.saturating_sub(said_misses),
    );
    let samples = MEMO_HOST_SAMPLES.load(Ordering::Relaxed).max(1);
    let avg_nanos = MEMO_HOST_NANOS.load(Ordering::Relaxed) / samples;
    let rate = (hits * 100).checked_div(total).unwrap_or(0);
    // What the window's hits would have cost as misses at the run's measured
    // per-miss host cost: how much host time they kept off the title thread.
    let window_saved_us = window_hits.saturating_mul(avg_nanos) / 1000;
    tracing::warn!(
        "mesh-emul memo summary: draws={} (window {} hits / {} misses) cumulative hits={} ({}%) \
         | compute-program ms in the LARP_CARD_TIMES report loses the hits' share; misses \
         average {} us of host bind+dispatch, so the window kept about {} us of that off the \
         title thread",
        total,
        window_hits,
        window_misses,
        hits,
        rate,
        avg_nanos / 1000,
        window_saved_us,
    );
}

/// Why one emulated mesh draw could not take the compaction replay. Counted
/// only while [`CompactPolicy::On`], so an off run records nothing.
#[derive(Clone, Copy, Debug)]
pub(crate) enum CompactSkip {
    /// A pipeline without the semantic group layout (`group_bytes == 0`):
    /// the legacy scheme already draws a compacted index buffer.
    Legacy,
    /// The ring's index partition cannot hold every primitive slot's three
    /// indices for this draw's group budget.
    Capacity,
    /// The compact compute pipeline could not be made on this device.
    Pipeline,
}

static COMPACTED_DRAWS: AtomicU64 = AtomicU64::new(0);
static SKIPPED_LEGACY: AtomicU64 = AtomicU64::new(0);
static SKIPPED_CAPACITY: AtomicU64 = AtomicU64::new(0);
static SKIPPED_PIPELINE: AtomicU64 = AtomicU64::new(0);
static COMPACT_REPORTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Counts one draw's compaction outcome; after 2048 classified draws emits a
/// one-time WARN summary so a run's log states how many draws compacted and
/// why the rest fell back.
pub(crate) fn note_compact(compacted: bool, skip: Option<CompactSkip>) {
    let done = COMPACTED_DRAWS.fetch_add(u64::from(compacted), Ordering::Relaxed)
        + u64::from(compacted);
    let legacy = SKIPPED_LEGACY
        .fetch_add(
            u64::from(!compacted && matches!(skip, Some(CompactSkip::Legacy))),
            Ordering::Relaxed,
        )
        + u64::from(!compacted && matches!(skip, Some(CompactSkip::Legacy)));
    let capacity = SKIPPED_CAPACITY
        .fetch_add(
            u64::from(!compacted && matches!(skip, Some(CompactSkip::Capacity))),
            Ordering::Relaxed,
        )
        + u64::from(!compacted && matches!(skip, Some(CompactSkip::Capacity)));
    let pipeline = SKIPPED_PIPELINE
        .fetch_add(
            u64::from(!compacted && matches!(skip, Some(CompactSkip::Pipeline))),
            Ordering::Relaxed,
        )
        + u64::from(!compacted && matches!(skip, Some(CompactSkip::Pipeline)));
    let total = done + legacy + capacity + pipeline;
    if total >= 2048 && !COMPACT_REPORTED.swap(true, Ordering::Relaxed) {
        tracing::warn!(
            "mesh-emul compaction summary (first {} draws): compacted={} fallback={} \
             (legacy_indexed={}, capacity={}, pipeline={})",
            total,
            done,
            legacy + capacity + pipeline,
            legacy,
            capacity,
            pipeline,
        );
    }
}

/// Bytes of compacted indices a draw can ever emit: three `u32` per primitive
/// slot of every claimed group.
pub(crate) fn compact_needed_bytes(groups: u32, max_primitives: u32) -> Option<u64> {
    u64::from(groups)
        .checked_mul(u64::from(max_primitives))?
        .checked_mul(12)
}

/// The compact dispatch's upper bound (one thread per primitive slot) and
/// whether the slice can hold the worst case. `None` keeps the legacy replay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CompactPlan {
    pub(crate) total_prims: u64,
    pub(crate) dispatch_groups: u32,
}

pub(crate) fn compact_plan(
    groups: u32,
    max_primitives: u32,
    index_capacity: u64,
) -> Option<CompactPlan> {
    if groups == 0 || max_primitives == 0 {
        return None;
    }
    let total_prims = u64::from(groups).checked_mul(u64::from(max_primitives))?;
    let needed = compact_needed_bytes(groups, max_primitives)?;
    if needed > index_capacity {
        return None;
    }
    let dispatch_groups = u32::try_from(total_prims.div_ceil(128)).ok()?;
    if dispatch_groups == 0 || dispatch_groups > 65_535 {
        return None;
    }
    Some(CompactPlan {
        total_prims,
        dispatch_groups,
    })
}

/// Phase-2.5 GPU stream compaction: scans the semantic scheme's packed
/// primitive words (bit 31 = culled), performs a 128-thread groupshared
/// prefix sum (1 atomic per 128 primitives) and writes only live triangles'
/// non-indexed `SV_VertexID` triples into the slice's index partition while
/// accumulating `D3D12_DRAW_INDEXED_ARGUMENTS.IndexCount` at
/// `args[COMPACT_INDEX_ARGS_OFFSET]`.
///
/// The index values are the very ids the non-indexed replay would hand the
/// unpack VS (`tri * 3 + corner`), so the existing unpack VS is unchanged:
/// `SV_VertexID` recovers the same group/primitive/corner.
const COMPACT_SOURCE: &str = r#"
cbuffer CompactArgs : register(b0) {
    uint max_primitives;
    uint group_bytes;
    uint max_compact_indices;
};

ByteAddressBuffer   mesh_out : register(t0);
RWByteAddressBuffer args     : register(u0);
RWByteAddressBuffer out_ind  : register(u1);

groupshared uint sh_bits[4];
groupshared uint sh_base;

[numthreads(128, 1, 1)]
void main(uint3 gtid : SV_DispatchThreadID, uint tid : SV_GroupIndex) {
    // The prologue's non-indexed vertex count: 3 * (groups that fit) *
    // written_prims. Words past it were never written this epoch and must
    // not be scanned.
    uint total_verts = args.Load(0);
    uint total_prims = total_verts / 3u;
    uint limit = (max_compact_indices / 3u) * 3u;
    uint tri = gtid.x;
    uint active = 0u;
    if (tri < total_prims) {
        uint g = tri / max_primitives;
        uint p = tri - g * max_primitives;
        int packed = asint(mesh_out.Load(g * group_bytes + p * 4u));
        active = (packed >= 0) ? 1u : 0u;
    }
    if (tid < 4u) sh_bits[tid] = 0u;
    GroupMemoryBarrierWithGroupSync();
    uint word = tid >> 5u;
    uint bit = 1u << (tid & 31u);
    if (active != 0u) {
        uint ignored;
        InterlockedOr(sh_bits[word], bit, ignored);
    }
    GroupMemoryBarrierWithGroupSync();
    if (tid == 0u) {
        uint total = countbits(sh_bits[0]) + countbits(sh_bits[1])
                   + countbits(sh_bits[2]) + countbits(sh_bits[3]);
        sh_base = 0u;
        if (total > 0u) {
            args.InterlockedAdd(32u, total * 3u, sh_base);
            if (sh_base + total * 3u > limit) {
                uint ignored;
                args.InterlockedMin(32u, limit, ignored);
            }
        }
    }
    GroupMemoryBarrierWithGroupSync();
    if (active != 0u) {
        uint local_off = countbits(sh_bits[word] & (bit - 1u));
        [unroll]
        for (uint i = 0u; i < 3u; ++i) {
            if (i < word) local_off += countbits(sh_bits[i]);
        }
        uint dst = sh_base + local_off * 3u;
        if (dst + 3u <= limit) {
            uint v0 = tri * 3u;
            out_ind.Store3(dst * 4u, uint3(v0, v0 + 1u, v0 + 2u));
        }
    }
}
"#;

pub(crate) struct CompactPipeline {
    pub(crate) root: ID3D12RootSignature,
    pub(crate) pso: ID3D12PipelineState,
}

// SAFETY: D3D12 root signatures and pipeline states are free-threaded.
unsafe impl Send for CompactPipeline {}
// SAFETY: as above.
unsafe impl Sync for CompactPipeline {}

/// The shared compaction compute pipeline, made on first eligible flush.
pub(crate) fn compact_pipeline() -> Option<&'static CompactPipeline> {
    static PIPE: OnceLock<Option<CompactPipeline>> = OnceLock::new();
    PIPE.get_or_init(|| {
        if !compact_enabled() {
            return None;
        }
        match make_compact_pipeline() {
            Some(p) => {
                tracing::info!("mesh-emul compaction pipeline ready (cs_5_1 stream compaction)");
                Some(p)
            }
            None => {
                tracing::warn!(
                    "mesh-emul compaction pipeline unavailable; every draw keeps the legacy \
                     non-indexed replay"
                );
                None
            }
        }
    })
    .as_ref()
}

fn make_compact_pipeline() -> Option<CompactPipeline> {
    let h = host()?;
    let root = crate::host::root_signature_from_params(
        &h.device,
        &[
            crate::host::root_param_constants(0, 3),
            crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV, 0),
            crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 0),
            crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 1),
        ],
    )
    .ok()?;
    let mut code: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
    let mut errors: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
    // SAFETY: the source and names live through the call; out pointers ours.
    let compiled = unsafe {
        D3DCompile(
            COMPACT_SOURCE.as_ptr().cast(),
            COMPACT_SOURCE.len(),
            s!("mesh_emul_compact"),
            None,
            None,
            s!("main"),
            s!("cs_5_1"),
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(e) = compiled {
        if let Some(errors) = errors {
            // SAFETY: the blob's own bytes.
            let text = unsafe {
                std::slice::from_raw_parts(
                    errors.GetBufferPointer().cast::<u8>(),
                    errors.GetBufferSize(),
                )
            };
            tracing::warn!(
                "mesh-emul compaction shader did not compile: {}",
                String::from_utf8_lossy(text)
            );
        }
        tracing::warn!(error = %e, "mesh-emul compaction shader: D3DCompile failed");
        return None;
    }
    let code = code?;
    // SAFETY: the blob's bytes live until pipeline creation returns (D3D12
    // copies the bytecode); the root signature is cloned into a
    // `ManuallyDrop` so the description neither adds nor drops a reference.
    unsafe {
        let bytes =
            std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
        let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::ManuallyDrop::new(Some(root.clone())),
            CS: D3D12_SHADER_BYTECODE {
                pShaderBytecode: bytes.as_ptr().cast(),
                BytecodeLength: bytes.len(),
            },
            ..Default::default()
        };
        let pso = h.device.CreateComputePipelineState(&desc).ok()?;
        let _ = std::mem::ManuallyDrop::into_inner(desc.pRootSignature);
        Some(CompactPipeline { root, pso })
    }
}

/// Aligned VRAM byte partition for the unified mesh-emulation ring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MeshEmulBudget {
    pub(crate) vertex_bytes: u64,
    pub(crate) index_bytes: u64,
    pub(crate) args_bytes: u64,
    pub(crate) counters_bytes: u64,
    pub(crate) total_bytes: u64,
}

/// Optional percentage of the mesh-emul ring reserved for the vertex partition
/// (`LARP_MESH_EMUL_VERTEX_PCT`, clamped to `50..=92`, default `85`).
/// Field telemetry on GTX 1080 Ti shows ~89% of all ring wraps hit the vertex
/// partition while index wraps are ~11%, so 85/15 reduces vertex wraps without
/// starving the index partition at >=768 MiB ring sizes.
pub(crate) fn vertex_share_pct() -> u64 {
    static PCT: OnceLock<u64> = OnceLock::new();
    *PCT.get_or_init(|| {
        std::env::var("LARP_MESH_EMUL_VERTEX_PCT")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map(|p| p.clamp(MIN_VERTEX_SHARE_PCT, MAX_VERTEX_SHARE_PCT))
            .unwrap_or(DEFAULT_VERTEX_SHARE_PCT)
    })
}

impl MeshEmulBudget {
    /// Computes 64 KiB-aligned unified ring UAV buffer sizes from `mb` MiB
    /// using the legacy 80/20 vertex/index partition.
    pub(crate) fn from_mb(mb: u64) -> Self {
        Self::from_mb_with_vertex_pct(mb, LEGACY_VERTEX_SHARE_PCT)
    }

    /// Computes 64 KiB-aligned unified ring UAV buffer sizes from `mb` MiB
    /// with `vertex_pct` (clamped to `50..=92`) assigned to the vertex partition.
    pub(crate) fn from_mb_with_vertex_pct(mb: u64, vertex_pct: u64) -> Self {
        let clamped_mb = mb.clamp(MIN_RING_MB, MAX_RING_MB);
        let pct = vertex_pct.clamp(MIN_VERTEX_SHARE_PCT, MAX_VERTEX_SHARE_PCT);
        let ring_bytes = clamped_mb << 20;
        let vertex_bytes = ((ring_bytes * pct) / 100)
            .max(ALIGNMENT_BYTES)
            .next_multiple_of(ALIGNMENT_BYTES);
        let index_bytes = ring_bytes
            .saturating_sub(vertex_bytes)
            .max(ALIGNMENT_BYTES)
            .next_multiple_of(ALIGNMENT_BYTES);
        let args_bytes =
            (u64::from(SLOTS) * DRAW_ARGS_STRIDE_BYTES).next_multiple_of(ALIGNMENT_BYTES);
        let counters_bytes =
            (u64::from(SLOTS) * COUNTERS_STRIDE_BYTES).next_multiple_of(ALIGNMENT_BYTES);
        let total_bytes = vertex_bytes + index_bytes + args_bytes + counters_bytes;
        Self {
            vertex_bytes,
            index_bytes,
            args_bytes,
            counters_bytes,
            total_bytes,
        }
    }

    /// Splits a total ring budget into one bank of a [`BANKS`]-way ping-pong ring
    /// (same total VRAM footprint, two independent compute/graphics resource banks).
    pub(crate) fn per_bank(self) -> Self {
        let vertex_bytes = (self.vertex_bytes / BANKS as u64)
            .max(ALIGNMENT_BYTES)
            .next_multiple_of(ALIGNMENT_BYTES);
        let index_bytes = (self.index_bytes / BANKS as u64)
            .max(ALIGNMENT_BYTES)
            .next_multiple_of(ALIGNMENT_BYTES);
        let args_bytes =
            (u64::from(SLOTS_PER_BANK) * DRAW_ARGS_STRIDE_BYTES).next_multiple_of(ALIGNMENT_BYTES);
        let counters_bytes =
            (u64::from(SLOTS_PER_BANK) * COUNTERS_STRIDE_BYTES).next_multiple_of(ALIGNMENT_BYTES);
        let total_bytes = vertex_bytes + index_bytes + args_bytes + counters_bytes;
        Self {
            vertex_bytes,
            index_bytes,
            args_bytes,
            counters_bytes,
            total_bytes,
        }
    }

    /// Number of indirect-draw slots that fit inside `args_bytes`.
    fn slot_capacity(self) -> u32 {
        ((self.args_bytes / DRAW_ARGS_STRIDE_BYTES).min(u64::from(SLOTS))) as u32
    }

    /// Chooses default ring size for a given GPU VRAM budget (`<= 12 GiB` -> 80 MiB, else 160 MiB).
    pub(crate) fn default_for_budget(budget_bytes: Option<u64>) -> Self {
        let mb = match budget_bytes {
            Some(b) if b <= LOW_VRAM_BUDGET_BYTES => LOW_VRAM_RING_MB,
            _ => HIGH_VRAM_RING_MB,
        };
        Self::from_mb(mb)
    }

    /// Reads optional `LARP_MESH_EMUL_RING_MB` and `LARP_MESH_EMUL_VERTEX_PCT`
    /// overrides or falls back to budget-scaled defaults.
    pub(crate) fn from_env() -> Self {
        let pct = vertex_share_pct();
        if let Some(mb) = std::env::var("LARP_MESH_EMUL_RING_MB")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
        {
            return Self::from_mb_with_vertex_pct(mb, pct);
        }
        let card_budget = crate::cardmem::figures().map(|f| f.budget);
        let mb = match card_budget {
            Some(b) if b <= LOW_VRAM_BUDGET_BYTES => LOW_VRAM_RING_MB,
            _ => HIGH_VRAM_RING_MB,
        };
        Self::from_mb_with_vertex_pct(mb, pct)
    }
}

/// Disjoint sub-allocated GPU slice within the unified mesh-emulation ring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MeshSlice {
    pub(crate) vertex_gpu: u64,
    pub(crate) index_gpu: u64,
    pub(crate) index_bytes: u32,
    pub(crate) args_gpu: u64,
    pub(crate) counters_gpu: u64,
    pub(crate) args_offset: u64,
    pub(crate) max_verts: u32,
    pub(crate) max_indices: u32,
    /// 512-slot chunk index (`0..8`) inside the bank for on-demand chunk reset.
    pub(crate) chunk: u8,
    pub(crate) wrapped: bool,
    /// True only when the bank's `SLOTS_PER_BANK` args/counters slots wrapped back to 0.
    pub(crate) slots_wrapped: bool,
    /// Total vertex bytes reserved by this slice (for diagnostics).
    pub(crate) vertex_bytes_reserved: u64,
    /// The shared epoch's block this slice's slot belongs to
    /// ([`epoch_share_enabled`]; 0 in the per-list path).
    pub(crate) block: u32,
    /// This slice is the first the recording takes from `block`: the block's
    /// arguments and counters need the targeted reset before the compute.
    pub(crate) fresh_block: bool,
    /// The block pool traversed to a new epoch when `block` was taken.
    pub(crate) epoch_wrapped: bool,
}

/// The block a recording currently owns under [`epoch_share_enabled`], and
/// how many of its slots it has taken. Owned by one [`crate::draw::State`] for
/// one recording; a block is never handed out twice before the pool traverses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct ShareBlock {
    pub(crate) block: u32,
    pub(crate) used: u32,
}

/// The process-wide owner of the shared epoch's slot blocks: hands every block
/// of `SLOTS` out once per traversal, then starts the next traversal (the
/// oracle's `slotepochs`, ~1-2 a frame) and hands block 0 out again. A block
/// is reset by whoever takes it, so a reuse can never lose another list's
/// args: every list carries its own reset inside its own command list, and
/// command lists do not interleave on a queue.
#[derive(Debug, Default)]
pub(crate) struct EpochBlocks {
    next: AtomicU32,
    epoch: AtomicU64,
}

impl EpochBlocks {
    /// Takes the next block: `(block, traversed)`, `traversed` when this take
    /// started a new traversal.
    pub(crate) fn take(&self) -> (u32, bool) {
        loop {
            let n = self.next.load(Ordering::Acquire);
            if n < SHARE_BLOCKS {
                if self
                    .next
                    .compare_exchange_weak(n, n + 1, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    return (n, false);
                }
            } else if self
                .next
                .compare_exchange_weak(n, 1, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                // This take owns block 0 of the next traversal; `next` is 1 so
                // no second thread can be handed the same block.
                self.epoch.fetch_add(1, Ordering::AcqRel);
                return (0, true);
            }
        }
    }

    /// Traversals the pool has started (the oracle's `slotepochs`
    /// reports the same count through `RING_SLOT_EPOCHS`).
    #[cfg(test)]
    pub(crate) fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    /// The slot one draw of the recording `share` takes: `(slot, block,
    /// fresh, traversed)`. `fresh` is true for the first slot of a block this
    /// call acquired — the draw that must record the block's targeted reset;
    /// `traversed` is true when the take started a new traversal. A recording
    /// never takes a block another recording holds, and a block it abandoned
    /// is only taken again after the pool traversed (and is reset then).
    pub(crate) fn slot(&self, share: &mut Option<ShareBlock>) -> (u32, u32, bool, bool) {
        if let Some(sb) = share
            && sb.used < SHARE_BLOCK_SLOTS
        {
            let slot = sb.block * SHARE_BLOCK_SLOTS + sb.used;
            sb.used += 1;
            let block = sb.block;
            return (slot, block, false, false);
        }
        let (block, traversed) = self.take();
        *share = Some(ShareBlock { block, used: 1 });
        if traversed {
            // A traversal is one epoch of the args namespace here, the same
            // quantity the per-list path counts once per list (`epochs`).
            RING_EPOCHS.fetch_add(1, Ordering::Relaxed);
        }
        (block * SHARE_BLOCK_SLOTS, block, true, traversed)
    }
}

/// Bump-allocation cursors inside the unified ring.
/// Owned per command-list [`crate::draw::State`] so concurrent recording threads
/// never collide on ring offsets or miss an epoch wrap/reset.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct RingCursor {
    vertex: u64,
    index: u64,
    slot: u32,
}

/// The vertex and index bytes one direct slice request takes in `budget`.
/// Shared by [`RingCursor::alloc_direct`] and [`RingCursor::peek_direct`] so a
/// memo probe and the allocation it precedes can never disagree.
fn direct_sizes(
    budget: MeshEmulBudget,
    groups: u32,
    max_verts_per_group: u32,
    max_prims_per_group: u32,
    stride: u32,
) -> (u64, u64) {
    let stride = stride.max(4);
    let groups_u64 = u64::from(groups.max(1));
    let req_vertex = groups_u64
        .saturating_mul(u64::from(max_verts_per_group.max(1)))
        .saturating_mul(u64::from(stride));
    let req_index = groups_u64
        .saturating_mul(u64::from(max_prims_per_group.max(1)))
        .saturating_mul(12); // 3 u32 indices per triangle
    (
        req_vertex
            .next_multiple_of(SLICE_ALIGN_BYTES)
            .clamp(SLICE_ALIGN_BYTES, budget.vertex_bytes),
        req_index
            .next_multiple_of(SLICE_ALIGN_BYTES)
            .clamp(SLICE_ALIGN_BYTES, budget.index_bytes),
    )
}

impl RingCursor {
    /// What [`RingCursor::alloc_direct`] would grant for the same request,
    /// without advancing (and so without consuming ring space): the slice's
    /// vertex and index capacities, and whether that allocation would wrap the
    /// epoch. A memo probe uses it to key on the capacities the compute's
    /// `USER_MESH_MAX_VERTS`/`INDICES` would see.
    pub(crate) fn peek_direct(
        &self,
        budget: MeshEmulBudget,
        groups: u32,
        max_verts_per_group: u32,
        max_prims_per_group: u32,
        stride: u32,
        shared: bool,
    ) -> (u32, u32, bool) {
        let stride = stride.max(4);
        let (vertex_bytes, index_bytes) =
            direct_sizes(budget, groups, max_verts_per_group, max_prims_per_group, stride);
        // Under the shared epoch the slot comes from the process-wide block
        // pool, not from this cursor: only the vertex/index partitions can
        // recycle a slice, so the probe reports only their wrap.
        let max_slots = budget.slot_capacity();
        let wrapped = self.vertex + vertex_bytes > budget.vertex_bytes
            || self.index + index_bytes > budget.index_bytes
            || (!shared && self.slot >= max_slots);
        (
            (vertex_bytes / u64::from(stride)).min(u64::from(u32::MAX)) as u32,
            (index_bytes / 4).min(u64::from(u32::MAX)) as u32,
            wrapped,
        )
    }

    pub(crate) fn slot(&self) -> u32 {
        self.slot
    }

    /// Resets only vertex and index offsets (keeping untouched slots ready in the bank).
    pub(crate) fn reset_vi_keep_slot(&mut self, slot: u32) {
        self.vertex = 0;
        self.index = 0;
        self.slot = slot;
    }

    #[allow(clippy::too_many_arguments)]
    fn alloc_direct(
        &mut self,
        budget: MeshEmulBudget,
        base_vertex: u64,
        base_index: u64,
        base_args: u64,
        base_counters: u64,
        groups: u32,
        max_verts_per_group: u32,
        max_prims_per_group: u32,
        stride: u32,
        shared_slot: Option<u32>,
    ) -> MeshSlice {
        self.alloc_direct_mode(
            budget,
            base_vertex,
            base_index,
            base_args,
            base_counters,
            groups,
            max_verts_per_group,
            max_prims_per_group,
            stride,
            shared_slot,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn alloc_direct_mode(
        &mut self,
        budget: MeshEmulBudget,
        base_vertex: u64,
        base_index: u64,
        base_args: u64,
        base_counters: u64,
        groups: u32,
        max_verts_per_group: u32,
        max_prims_per_group: u32,
        stride: u32,
        shared_slot: Option<u32>,
        keep_slots: bool,
    ) -> MeshSlice {
        let stride = stride.max(4);
        let (vertex_bytes, index_bytes) = direct_sizes(
            budget,
            groups,
            max_verts_per_group,
            max_prims_per_group,
            stride,
        );

        let max_slots = budget.slot_capacity();
        let vi_wrapped = self.vertex + vertex_bytes > budget.vertex_bytes
            || self.index + index_bytes > budget.index_bytes;
        let slots_wrapped = shared_slot.is_none() && self.slot >= max_slots;
        let wrapped = vi_wrapped || slots_wrapped;
        if wrapped {
            self.vertex = 0;
            self.index = 0;
            if !keep_slots || slots_wrapped {
                self.slot = 0;
            }
        }

        let v_off = self.vertex;
        let i_off = self.index;
        // The shared epoch's slot is chosen by the process-wide block pool
        // (`MeshEmulRing::next_shared_slot`): this cursor only bumps the
        // per-list slot in the byte-for-byte per-list path.
        let slot = match shared_slot {
            Some(slot) => slot,
            None => {
                let slot = self.slot;
                self.slot += 1;
                slot
            }
        };

        self.vertex += vertex_bytes;
        self.index += index_bytes;

        let args_offset = u64::from(slot) * DRAW_ARGS_STRIDE_BYTES;
        let counters_offset = u64::from(slot) * COUNTERS_STRIDE_BYTES;
        let max_verts = (vertex_bytes / u64::from(stride)).min(u64::from(u32::MAX)) as u32;
        let max_indices = (index_bytes / 4).min(u64::from(u32::MAX)) as u32;

        MeshSlice {
            vertex_gpu: base_vertex + v_off,
            index_gpu: base_index + i_off,
            index_bytes: index_bytes as u32,
            args_gpu: base_args + args_offset,
            counters_gpu: base_counters + counters_offset,
            args_offset,
            max_verts,
            max_indices,
            chunk: (slot / CHUNK_SLOTS) as u8,
            wrapped,
            slots_wrapped: if keep_slots { slots_wrapped } else { wrapped },
            vertex_bytes_reserved: vertex_bytes,
            block: shared_slot.map_or(0, |slot| slot / SHARE_BLOCK_SLOTS),
            fresh_block: false,
            epoch_wrapped: false,
        }
    }

}

/// One independent VRAM bank of the ping-pong mesh-emulation ring.
struct MeshBank {
    vertex_uav: ID3D12Resource,
    index_uav: ID3D12Resource,
    args_uav: ID3D12Resource,
    counters_uav: ID3D12Resource,
    vertex_gpu: u64,
    index_gpu: u64,
    args_gpu: u64,
    counters_gpu: u64,
}

impl MeshBank {
    fn create(h: &Host, budget: MeshEmulBudget) -> Option<Self> {
        let vertex_uav = h.uav_buffer(Pool::MeshEmul, budget.vertex_bytes)?;
        let index_uav = h.uav_buffer(Pool::MeshEmul, budget.index_bytes)?;
        let args_uav = h.uav_buffer(Pool::MeshEmul, budget.args_bytes)?;
        let counters_uav = h.uav_buffer(Pool::MeshEmul, budget.counters_bytes)?;

        // SAFETY: all four buffers are live device-local D3D12 buffer resources.
        let (vertex_gpu, index_gpu, args_gpu, counters_gpu) = unsafe {
            (
                vertex_uav.GetGPUVirtualAddress(),
                index_uav.GetGPUVirtualAddress(),
                args_uav.GetGPUVirtualAddress(),
                counters_uav.GetGPUVirtualAddress(),
            )
        };
        Some(Self {
            vertex_uav,
            index_uav,
            args_uav,
            counters_uav,
            vertex_gpu,
            index_gpu,
            args_gpu,
            counters_gpu,
        })
    }
}

/// Double-buffered (ping-pong) device-local ring shared across all emulated mesh dispatches.
/// Splitting into 2 disjoint banks lets the GPU execute compute emulation for batch N+1
/// while rasterizing graphics draws from batch N, with zero extra VRAM overhead.
pub(crate) struct MeshEmulRing {
    banks: [MeshBank; BANKS],
    args_reset_src: ID3D12Resource,
    counters_reset_src: ID3D12Resource,
    bank_budget: MeshEmulBudget,
    /// The shared epoch's slot-block pool ([`epoch_share_enabled`]). Unused
    /// (and never taken from) while the gate is off.
    blocks: EpochBlocks,
}

// SAFETY: D3D12 resource interfaces are free-threaded; all fields are immutable after init.
unsafe impl Send for MeshEmulRing {}
// SAFETY: as above.
unsafe impl Sync for MeshEmulRing {}

impl MeshEmulRing {
    /// Returns the shared ping-pong ring, initializing it lazily only when mesh emulation is active.
    pub(crate) fn ring() -> Option<&'static Self> {
        static RING: OnceLock<Option<MeshEmulRing>> = OnceLock::new();
        RING.get_or_init(|| {
            let h = host()?;
            if !h.emulates_mesh() {
                return None;
            }
            let total_budget = MeshEmulBudget::from_env();
            let bank_budget = total_budget.per_bank();
            let bank0 = MeshBank::create(h, bank_budget)?;
            let bank1 = MeshBank::create(h, bank_budget)?;
            let (args_reset_src, counters_reset_src) = make_reset_templates(h)?;

            tracing::info!(
                total_mb = (bank_budget.total_bytes * BANKS as u64) >> 20,
                banks = BANKS,
                bank_vertex_mb = bank_budget.vertex_bytes >> 20,
                bank_index_mb = bank_budget.index_bytes >> 20,
                vertex_pct = vertex_share_pct(),
                slots_per_bank = SLOTS_PER_BANK,
                chunk_slots = CHUNK_SLOTS,
                "mesh emulation: double-buffered ping-pong VRAM ring allocated"
            );
            // State the compaction policy once per run (opt-in, NVIDIA-only,
            // legacy replay whenever it is not taken), and the epoch policy.
            let _ = compact_policy();
            let _ = epoch_share_enabled();
            Some(Self {
                banks: [bank0, bank1],
                args_reset_src,
                counters_reset_src,
                bank_budget,
                blocks: EpochBlocks::default(),
            })
        })
        .as_ref()
    }

    /// Bump-allocates a 16-byte-aligned disjoint slice inside `bank`
    /// using the command list's private per-bank [`RingCursor`]. With
    /// [`epoch_share_enabled`], the slice's slot comes from the process-wide
    /// block pool (`share`) instead of the cursor's per-list slot.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn alloc_direct(
        &self,
        bank: usize,
        cursor: &mut RingCursor,
        share: &mut Option<ShareBlock>,
        groups: u32,
        max_verts: u32,
        max_prims: u32,
        stride: u32,
    ) -> MeshSlice {
        // A wrap resets the cursor, so the pre-allocation positions are kept to
        // classify its cause. The copy is one 24-byte `RingCursor`; the
        // re-derivation below runs only on a wrap, never on the common path.
        let b = &self.banks[bank % BANKS];
        let before = *cursor;
        let shared = epoch_share_enabled().then(|| self.next_shared_slot(share));
        let slice = cursor.alloc_direct_mode(
            self.bank_budget,
            b.vertex_gpu,
            b.index_gpu,
            b.args_gpu,
            b.counters_gpu,
            groups,
            max_verts,
            max_prims,
            stride,
            shared.map(|(slot, ..)| slot),
            keep_slots_enabled(),
        );
        let mut slice = slice;
        if let Some((_, block, fresh, traversed)) = shared {
            slice.block = block;
            slice.fresh_block = fresh;
            slice.epoch_wrapped = traversed;
        }
        if slice.wrapped {
            let (vertex_bytes, index_bytes) =
                direct_sizes(self.bank_budget, groups, max_verts, max_prims, stride);
            note_wrap(
                before.vertex + vertex_bytes > self.bank_budget.vertex_bytes,
                before.index + index_bytes > self.bank_budget.index_bytes,
                !epoch_share_enabled() && before.slot >= self.bank_budget.slot_capacity(),
            );
        }
        slice
    }

    /// The slot this draw takes from the shared block pool (the recording's
    /// `share`): `(slot, block, fresh, traversed)`. `fresh` is true for the
    /// first slot of a block this take acquired — the draw that must record
    /// the block's targeted reset; `traversed` is true when the take started a
    /// new pool traversal (the oracle's `slotepochs`).
    fn next_shared_slot(&self, share: &mut Option<ShareBlock>) -> (u32, u32, bool, bool) {
        self.blocks.slot(share)
    }

    /// [`Self::alloc_direct`]'s answer without advancing the cursor (its
    /// capacities and whether it would wrap): the memo probe.
    pub(crate) fn peek_direct(
        &self,
        cursor: &RingCursor,
        groups: u32,
        max_verts: u32,
        max_prims: u32,
        stride: u32,
    ) -> (u32, u32, bool) {
        cursor.peek_direct(
            self.bank_budget,
            groups,
            max_verts,
            max_prims,
            stride,
            epoch_share_enabled(),
        )
    }

    pub(crate) fn args_uav(&self, bank: usize) -> &ID3D12Resource {
        &self.banks[bank % BANKS].args_uav
    }

    /// Bytes of the bank's index partition (the per-slice compaction capacity
    /// cannot exceed it).
    pub(crate) fn index_capacity_bytes(&self) -> u64 {
        self.bank_budget.index_bytes
    }

    /// Returns the D3D12 index buffer view covering `slice`'s disjoint index range.
    pub(crate) fn index_buffer_view(&self, slice: &MeshSlice) -> D3D12_INDEX_BUFFER_VIEW {
        D3D12_INDEX_BUFFER_VIEW {
            BufferLocation: slice.index_gpu,
            SizeInBytes: slice.index_bytes,
            Format: DXGI_FORMAT_R32_UINT,
        }
    }

    /// Resets the `SHARE_BLOCK_SLOTS`-slot block `block` under
    /// [`epoch_share_enabled`]: seeds its arguments (`InstanceCount = 1`,
    /// `IndexCount = 0`) and zeroes its counters with two *targeted* copies
    /// (4 KiB + 1 KiB) and four narrow buffer barriers, whose sync scope is
    /// the block alone — no list's draws or computes elsewhere in the ring
    /// are waited for. The recording that owns the block records this ahead of
    /// its first compute into it, so a block the pool hands out again is
    /// re-zeroed inside the new owner's own list: command lists do not
    /// interleave, so no order of submissions can lose a draw.
    ///
    /// **Unreachable: the gate is locked off (S37 killed; see [`EpochShare`]).**
    /// Kept type-checked beside the proof that its ranges are in bounds; do
    /// not reach it without a hardware run of the field A/B.
    ///
    /// `args_read` says the arguments were last left as indirect input (the
    /// previous batch's replays, or the previous list's) rather than as this
    /// batch's UAV writes, so the barrier names the accesses it really has.
    pub(crate) fn record_block_reset(&self, list: &HostList, bank: usize, block: u32, args_read: bool) {
        let b = &self.banks[bank % BANKS];
        let args_offset = u64::from(block) * SHARE_BLOCK_ARGS_BYTES;
        let counters_offset = u64::from(block) * SHARE_BLOCK_COUNTERS_BYTES;
        let args_sync = if args_read {
            SYNC_EXECUTE_INDIRECT | SYNC_COMPUTE_SHADING
        } else {
            SYNC_COMPUTE_SHADING
        };
        let args_access = if args_read {
            ACCESS_INDIRECT_ARGUMENT | ACCESS_UNORDERED_ACCESS
        } else {
            ACCESS_UNORDERED_ACCESS
        };
        let before = [
            BarrierBuffer {
                sync: [args_sync, SYNC_COPY],
                access: [args_access, ACCESS_COPY_DEST],
                resource: b.args_uav.as_raw() as usize,
                offset: args_offset,
                size: SHARE_BLOCK_ARGS_BYTES,
            },
            BarrierBuffer {
                sync: [SYNC_COMPUTE_SHADING, SYNC_COPY],
                access: [ACCESS_UNORDERED_ACCESS, ACCESS_COPY_DEST],
                resource: b.counters_uav.as_raw() as usize,
                offset: counters_offset,
                size: SHARE_BLOCK_COUNTERS_BYTES,
            },
        ];
        crate::barriers::buffers(list, &before, "mesh-emul block-before");

        // SAFETY: `list` is an open graphics command list, the block's range is
        // inside both live templates and both live ring buffers, and the copy
        // sizes are multiples of 4.
        unsafe {
            list.list.CopyBufferRegion(
                &b.args_uav,
                args_offset,
                &self.args_reset_src,
                0,
                SHARE_BLOCK_ARGS_BYTES,
            );
            list.list.CopyBufferRegion(
                &b.counters_uav,
                counters_offset,
                &self.counters_reset_src,
                0,
                SHARE_BLOCK_COUNTERS_BYTES,
            );
        }

        let after = [
            BarrierBuffer {
                sync: [SYNC_COPY, SYNC_COMPUTE_SHADING],
                access: [ACCESS_COPY_DEST, ACCESS_UNORDERED_ACCESS],
                resource: b.args_uav.as_raw() as usize,
                offset: args_offset,
                size: SHARE_BLOCK_ARGS_BYTES,
            },
            BarrierBuffer {
                sync: [SYNC_COPY, SYNC_COMPUTE_SHADING],
                access: [ACCESS_COPY_DEST, ACCESS_UNORDERED_ACCESS],
                resource: b.counters_uav.as_raw() as usize,
                offset: counters_offset,
                size: SHARE_BLOCK_COUNTERS_BYTES,
            },
        ];
        crate::barriers::buffers(list, &after, "mesh-emul block-after");
        RING_BLOCK_RESETS.fetch_add(1, Ordering::Relaxed);
        RING_RESET_COPY_BYTES.fetch_add(
            SHARE_BLOCK_ARGS_BYTES + SHARE_BLOCK_COUNTERS_BYTES,
            Ordering::Relaxed,
        );
        RING_RESET_BARRIERS.fetch_add(4, Ordering::Relaxed);
    }

    /// The vertex/index half of a list's first write under
    /// [`epoch_share_enabled`]: the previous list's batch left both partitions
    /// as graphics reads, and this list's compute writes them. The arguments'
    /// half is the owning block's targeted reset ([`Self::record_block_reset`]).
    pub(crate) fn barrier_share_head(&self, list: &HostList, bank: usize) {
        let b = &self.banks[bank % BANKS];
        let barriers = [
            BarrierBuffer {
                sync: [SYNC_VERTEX_SHADING | SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING],
                access: [ACCESS_SHADER_RESOURCE | ACCESS_UNORDERED_ACCESS, ACCESS_UNORDERED_ACCESS],
                resource: b.vertex_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
            BarrierBuffer {
                sync: [SYNC_INDEX_INPUT | SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING],
                access: [ACCESS_INDEX_BUFFER | ACCESS_UNORDERED_ACCESS, ACCESS_UNORDERED_ACCESS],
                resource: b.index_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
        ];
        crate::barriers::buffers(list, &barriers, "mesh-emul share-head");
        RING_RESET_BARRIERS.fetch_add(2, Ordering::Relaxed);
    }

    /// Resets a single `CHUNK_SLOTS` (512-slot) chunk of `bank` instead of copying
    /// the entire args/counters buffer on every list start/wrap. When `transition_vi`
    /// is true, also transitions `bank`'s vertex and index buffers back to compute UAV access.
    pub(crate) fn record_chunk_reset(
        &self,
        list: &HostList,
        bank: usize,
        chunk: u8,
        transition_vi: bool,
    ) {
        let b = &self.banks[bank % BANKS];
        let chunk_idx = u64::from(chunk).min(u64::from(SLOTS_PER_BANK / CHUNK_SLOTS - 1));
        let args_dst_off = chunk_idx * CHUNK_ARGS_BYTES;
        let counters_dst_off = chunk_idx * CHUNK_COUNTERS_BYTES;

        RING_EPOCHS.fetch_add(1, Ordering::Relaxed);
        RING_RESET_COPY_BYTES
            .fetch_add(CHUNK_ARGS_BYTES + CHUNK_COUNTERS_BYTES, Ordering::Relaxed);
        RING_RESET_BARRIERS.fetch_add(if transition_vi { 6 } else { 4 }, Ordering::Relaxed);
        let before = [
            BarrierBuffer {
                sync: [SYNC_EXECUTE_INDIRECT | SYNC_COMPUTE_SHADING, SYNC_COPY],
                access: [ACCESS_INDIRECT_ARGUMENT | ACCESS_UNORDERED_ACCESS, ACCESS_COPY_DEST],
                resource: b.args_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
            BarrierBuffer {
                sync: [SYNC_COMPUTE_SHADING, SYNC_COPY],
                access: [ACCESS_UNORDERED_ACCESS, ACCESS_COPY_DEST],
                resource: b.counters_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
        ];
        crate::barriers::buffers(list, &before, "mesh-emul chunk-before");

        // SAFETY: `list` is an open graphics command list and all buffers live for the process.
        unsafe {
            list.list.CopyBufferRegion(
                &b.args_uav,
                args_dst_off,
                &self.args_reset_src,
                0,
                CHUNK_ARGS_BYTES,
            );
            list.list.CopyBufferRegion(
                &b.counters_uav,
                counters_dst_off,
                &self.counters_reset_src,
                0,
                CHUNK_COUNTERS_BYTES,
            );
        }

        if transition_vi {
            let after = [
                BarrierBuffer {
                    sync: [SYNC_COPY, SYNC_COMPUTE_SHADING],
                    access: [ACCESS_COPY_DEST, ACCESS_UNORDERED_ACCESS],
                    resource: b.args_uav.as_raw() as usize,
                    offset: 0,
                    size: u64::MAX,
                },
                BarrierBuffer {
                    sync: [SYNC_COPY, SYNC_COMPUTE_SHADING],
                    access: [ACCESS_COPY_DEST, ACCESS_UNORDERED_ACCESS],
                    resource: b.counters_uav.as_raw() as usize,
                    offset: 0,
                    size: u64::MAX,
                },
                BarrierBuffer {
                    sync: [SYNC_VERTEX_SHADING | SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING],
                    access: [ACCESS_SHADER_RESOURCE | ACCESS_UNORDERED_ACCESS, ACCESS_UNORDERED_ACCESS],
                    resource: b.vertex_uav.as_raw() as usize,
                    offset: 0,
                    size: u64::MAX,
                },
                BarrierBuffer {
                    sync: [SYNC_INDEX_INPUT | SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING],
                    access: [ACCESS_INDEX_BUFFER | ACCESS_UNORDERED_ACCESS, ACCESS_UNORDERED_ACCESS],
                    resource: b.index_uav.as_raw() as usize,
                    offset: 0,
                    size: u64::MAX,
                },
            ];
            crate::barriers::buffers(list, &after, "mesh-emul chunk-after-vi");
        } else {
            let after = [
                BarrierBuffer {
                    sync: [SYNC_COPY, SYNC_COMPUTE_SHADING],
                    access: [ACCESS_COPY_DEST, ACCESS_UNORDERED_ACCESS],
                    resource: b.args_uav.as_raw() as usize,
                    offset: 0,
                    size: u64::MAX,
                },
                BarrierBuffer {
                    sync: [SYNC_COPY, SYNC_COMPUTE_SHADING],
                    access: [ACCESS_COPY_DEST, ACCESS_UNORDERED_ACCESS],
                    resource: b.counters_uav.as_raw() as usize,
                    offset: 0,
                    size: u64::MAX,
                },
            ];
            crate::barriers::buffers(list, &after, "mesh-emul chunk-after");
        }
    }

    /// Lightweight transition back to compute UAV access when resuming a new batch
    /// on `bank` within the same epoch (no copy needed because slices are disjoint).
    pub(crate) fn barrier_batch_resume(&self, list: &HostList, bank: usize) {
        let b = &self.banks[bank % BANKS];
        let barriers = [
            BarrierBuffer {
                sync: [SYNC_EXECUTE_INDIRECT, SYNC_COMPUTE_SHADING],
                access: [ACCESS_INDIRECT_ARGUMENT, ACCESS_UNORDERED_ACCESS],
                resource: b.args_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
            BarrierBuffer {
                sync: [SYNC_VERTEX_SHADING | SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING],
                access: [ACCESS_SHADER_RESOURCE | ACCESS_UNORDERED_ACCESS, ACCESS_UNORDERED_ACCESS],
                resource: b.vertex_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
            BarrierBuffer {
                sync: [SYNC_INDEX_INPUT | SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING],
                access: [ACCESS_INDEX_BUFFER | ACCESS_UNORDERED_ACCESS, ACCESS_UNORDERED_ACCESS],
                resource: b.index_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
        ];
        crate::barriers::buffers(list, &barriers, "mesh-emul batch-resume");
        RING_RESET_BARRIERS.fetch_add(barriers.len() as u64, Ordering::Relaxed);
    }

    /// Single batch barrier after N compute dispatches on `bank`, before N indirect draws.
    pub(crate) fn barrier_batch_after(&self, list: &HostList, bank: usize) {
        let b = &self.banks[bank % BANKS];
        let barriers = [
            BarrierBuffer {
                sync: [SYNC_COMPUTE_SHADING, SYNC_EXECUTE_INDIRECT],
                access: [ACCESS_UNORDERED_ACCESS, ACCESS_INDIRECT_ARGUMENT],
                resource: b.args_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
            BarrierBuffer {
                sync: [SYNC_COMPUTE_SHADING, SYNC_VERTEX_SHADING],
                access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE],
                resource: b.vertex_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
            BarrierBuffer {
                sync: [SYNC_COMPUTE_SHADING, SYNC_INDEX_INPUT],
                access: [ACCESS_UNORDERED_ACCESS, ACCESS_INDEX_BUFFER],
                resource: b.index_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
        ];
        crate::barriers::buffers(list, &barriers, "mesh-emul batch-after");
        RING_RESET_BARRIERS.fetch_add(barriers.len() as u64, Ordering::Relaxed);
    }

    /// The barrier before a batch's compaction dispatches: the mesh compute's
    /// packed primitive words (vertex partition) become compute-readable, and
    /// its argument words (the non-indexed vertex count the compact shader
    /// reads) are ordered UAV->UAV. The index partition is already UAV (the
    /// semantic compute never writes it).
    pub(crate) fn barrier_compact_before(&self, list: &HostList, bank: usize) {
        let b = &self.banks[bank % BANKS];
        let barriers = [
            BarrierBuffer {
                sync: [SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING],
                access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE],
                resource: b.vertex_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
            BarrierBuffer {
                sync: [SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING],
                access: [ACCESS_UNORDERED_ACCESS, ACCESS_UNORDERED_ACCESS],
                resource: b.args_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
        ];
        crate::barriers::buffers(list, &barriers, "mesh-emul compact-before");
    }

    /// The barrier after a batch's compaction dispatches and before its
    /// replays: the compacted index words and their `D3D12_DRAW_INDEXED_ARGUMENTS`
    /// become indirect/index input, and the unpack VS reads the vertex words
    /// the compact shader has finished scanning. The vertex partition was
    /// moved UAV->SRV by [`Self::barrier_compact_before`].
    pub(crate) fn barrier_compact_after(&self, list: &HostList, bank: usize) {
        let b = &self.banks[bank % BANKS];
        let barriers = [
            BarrierBuffer {
                sync: [SYNC_COMPUTE_SHADING, SYNC_EXECUTE_INDIRECT],
                access: [ACCESS_UNORDERED_ACCESS, ACCESS_INDIRECT_ARGUMENT],
                resource: b.args_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
            BarrierBuffer {
                sync: [SYNC_COMPUTE_SHADING, SYNC_VERTEX_SHADING],
                access: [ACCESS_SHADER_RESOURCE, ACCESS_SHADER_RESOURCE],
                resource: b.vertex_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
            BarrierBuffer {
                sync: [SYNC_COMPUTE_SHADING, SYNC_INDEX_INPUT],
                access: [ACCESS_UNORDERED_ACCESS, ACCESS_INDEX_BUFFER],
                resource: b.index_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
        ];
        crate::barriers::buffers(list, &barriers, "mesh-emul compact-after");
    }
}

/// Seeds one argument set per slot: the title's `D3D12_DRAW_ARGUMENTS`
/// (`VertexCount=0, InstanceCount=1`, used by the semantic non-indexed
/// replay and as the legacy `D3D12_DRAW_INDEXED_ARGUMENTS` prefix) and the
/// compaction pass's own indexed arguments at [`COMPACT_INDEX_ARGS_OFFSET`]
/// (`IndexCount=0, InstanceCount=1`; the count is accumulated on GPU). The
/// legacy prefix is exactly the bytes it always was (`0,1,0,0`), so with
/// `LARP_MESH_EMU_COMPACT` unset nothing reads the added words.
fn seed_args_reset(words: &mut [u32], slots: usize) {
    words.fill(0);
    let stride = DRAW_ARGS_STRIDE_BYTES as usize / 4;
    for slot in 0..slots {
        let base = slot * stride;
        words[base + 1] = 1;
        // `COMPACT_INDEX_ARGS_OFFSET` is 32 bytes = 8 words; its
        // `InstanceCount` is the second word.
        words[base + (COMPACT_INDEX_ARGS_OFFSET as usize / 4) + 1] = 1;
    }
}

/// Allocates the static 1-chunk `args_reset_src` (`CHUNK_SLOTS` entries) and
/// zeroed `counters_reset_src` buffers in device-local VRAM, seeding them once via a
/// transient upload buffer.
fn make_reset_templates(h: &Host) -> Option<(ID3D12Resource, ID3D12Resource)> {
    let args_bytes = CHUNK_ARGS_BYTES.next_multiple_of(ALIGNMENT_BYTES);
    let counters_bytes = CHUNK_COUNTERS_BYTES.next_multiple_of(ALIGNMENT_BYTES);
    let args_upload = create_upload_buffer(h, args_bytes)?;
    let counters_upload = create_upload_buffer(h, counters_bytes)?;

    // SAFETY: both upload buffers are mapped briefly on creation to initialize static template data.
    unsafe {
        let mut ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        if let Err(e) = args_upload.Map(0, None, Some(&mut ptr)) {
            tracing::warn!(error = %e, "mesh emulation: failed to map args reset template");
            return None;
        }
        let words = std::slice::from_raw_parts_mut(
            ptr.cast::<u32>(),
            (args_bytes / 4) as usize,
        );
        seed_args_reset(words, CHUNK_SLOTS as usize);
        args_upload.Unmap(0, None);

        let mut cptr: *mut std::ffi::c_void = std::ptr::null_mut();
        if let Err(e) = counters_upload.Map(0, None, Some(&mut cptr)) {
            tracing::warn!(error = %e, "mesh emulation: failed to map counters reset template");
            return None;
        }
        std::ptr::write_bytes(cptr.cast::<u8>(), 0, counters_bytes as usize);
        counters_upload.Unmap(0, None);
    }

    if let (Some(args_vram), Some(counters_vram)) = (
        h.uav_buffer(Pool::MeshEmul, args_bytes),
        h.uav_buffer(Pool::MeshEmul, counters_bytes),
    ) && seed_vram_templates(
        h,
        &args_vram,
        &args_upload,
        args_bytes,
        &counters_vram,
        &counters_upload,
        counters_bytes,
    ) {
        return Some((args_vram, counters_vram));
    }

    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_UPLOAD,
        ..Default::default()
    };
    crate::hostmem::committed(Pool::MeshEmul, &heap, &args_upload);
    crate::hostmem::committed(Pool::MeshEmul, &heap, &counters_upload);
    Some((args_upload, counters_upload))
}

fn create_upload_buffer(h: &Host, bytes: u64) -> Option<ID3D12Resource> {
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_UPLOAD,
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut upload: Option<ID3D12Resource> = None;
    // SAFETY: plain committed upload buffer creation on a live device.
    let made = unsafe {
        h.device.CreateCommittedResource(
            &heap,
            D3D12_HEAP_FLAG_NONE,
            &desc,
            D3D12_RESOURCE_STATE_GENERIC_READ,
            None,
            &mut upload,
        )
    };
    if let Err(e) = made {
        tracing::warn!(error = %e, bytes, "mesh emulation: failed to allocate reset template upload buffer");
        return None;
    }
    upload
}

/// Uploads both static reset templates once into VRAM and waits on a private fence.
fn seed_vram_templates(
    h: &Host,
    args_dst: &ID3D12Resource,
    args_src: &ID3D12Resource,
    args_bytes: u64,
    counters_dst: &ID3D12Resource,
    counters_src: &ID3D12Resource,
    counters_bytes: u64,
) -> bool {
    // SAFETY: creates a one-shot direct command list and fence on a live device.
    unsafe {
        let Ok(alloc) = h
            .device
            .CreateCommandAllocator::<ID3D12CommandAllocator>(D3D12_COMMAND_LIST_TYPE_DIRECT)
        else {
            return false;
        };
        let Ok(list) = h.device.CreateCommandList::<_, _, ID3D12GraphicsCommandList>(
            0,
            D3D12_COMMAND_LIST_TYPE_DIRECT,
            &alloc,
            None,
        ) else {
            return false;
        };
        let Ok(fence) = h.device.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE) else {
            return false;
        };
        list.CopyBufferRegion(args_dst, 0, args_src, 0, args_bytes);
        list.CopyBufferRegion(counters_dst, 0, counters_src, 0, counters_bytes);
        if list.Close().is_err() {
            return false;
        }
        if h.run_own(&list, &fence, 1).is_err() {
            return false;
        }
        while fence.GetCompletedValue() < 1 {
            std::thread::yield_now();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_scales_for_vram_and_aligns_to_64kib() {
        let low_card = MeshEmulBudget::default_for_budget(Some(8 << 30));
        assert_eq!(low_card.vertex_bytes, 64 << 20);
        assert_eq!(low_card.index_bytes, 16 << 20);
        assert_eq!(low_card.args_bytes, 512 << 10);
        assert_eq!(low_card.counters_bytes, 128 << 10);

        let mid_card = MeshEmulBudget::default_for_budget(Some(10 << 30));
        assert_eq!(mid_card.vertex_bytes, 128 << 20);
        assert_eq!(mid_card.index_bytes, 32 << 20);

        let high_card = MeshEmulBudget::default_for_budget(Some(24 << 30));
        assert_eq!(high_card.vertex_bytes, 128 << 20);
        assert_eq!(high_card.index_bytes, 32 << 20);

        let clamped_low = MeshEmulBudget::from_mb(1);
        assert!(clamped_low.vertex_bytes + clamped_low.index_bytes >= MIN_RING_MB << 20);
        assert_eq!(clamped_low.vertex_bytes % ALIGNMENT_BYTES, 0);
        assert_eq!(clamped_low.index_bytes % ALIGNMENT_BYTES, 0);
        assert_eq!(clamped_low.args_bytes % ALIGNMENT_BYTES, 0);
        assert_eq!(clamped_low.counters_bytes % ALIGNMENT_BYTES, 0);

        let clamped_high = MeshEmulBudget::from_mb(4096);
        assert!(clamped_high.vertex_bytes + clamped_high.index_bytes <= (MAX_RING_MB << 20) + ALIGNMENT_BYTES);
    }

    #[test]
    fn budget_vertex_share_pct_scales_and_clamps_cleanly() {
        let b85 = MeshEmulBudget::from_mb_with_vertex_pct(1024, 85).per_bank();
        assert_eq!(b85.vertex_bytes % ALIGNMENT_BYTES, 0);
        assert_eq!(b85.index_bytes % ALIGNMENT_BYTES, 0);
        // 512 MiB * 85% = 435.2 MiB vertex, ~76.8 MiB index
        assert!(b85.vertex_bytes >= 435 << 20);
        assert!(b85.index_bytes >= 76 << 20);

        let low = MeshEmulBudget::from_mb_with_vertex_pct(100, 10);
        assert_eq!(low.vertex_bytes, 50 << 20);
        assert_eq!(low.index_bytes, 50 << 20);

        let high = MeshEmulBudget::from_mb_with_vertex_pct(100, 99);
        assert_eq!(high.vertex_bytes, 92 << 20);
        assert_eq!(high.index_bytes, 8 << 20);
    }

    #[test]
    fn shadow_indirect_groups_parses_positive_or_none() {
        assert_eq!(shadow_indirect_groups_for(None), None);
        assert_eq!(shadow_indirect_groups_for(Some("")), None);
        assert_eq!(shadow_indirect_groups_for(Some("0")), None);
        assert_eq!(shadow_indirect_groups_for(Some("abc")), None);
        assert_eq!(shadow_indirect_groups_for(Some(" 128 ")), Some(128));
    }

    #[test]
    fn shadow_far_indirect_groups_parses_positive_or_none() {
        assert_eq!(shadow_far_indirect_groups_for(None), None);
        assert_eq!(shadow_far_indirect_groups_for(Some("")), None);
        assert_eq!(shadow_far_indirect_groups_for(Some("0")), None);
        assert_eq!(shadow_far_indirect_groups_for(Some("bad")), None);
        assert_eq!(shadow_far_indirect_groups_for(Some(" 64 ")), Some(64));
    }

    #[test]
    fn direct_slices_are_16b_aligned_disjoint_and_wrap_cleanly() {
        let budget = MeshEmulBudget::from_mb(LOW_VRAM_RING_MB);
        let mut cursor = RingCursor::default();
        let (bv, bi, ba, bc) = (0x1000_0000, 0x2000_0000, 0x3000_0000, 0x4000_0000);

        let s1 = cursor.alloc_direct(budget, bv, bi, ba, bc, 2, 256, 256, 20, None);
        assert!(!s1.wrapped);
        assert_eq!(s1.vertex_gpu % 16, 0);
        assert_eq!(s1.index_gpu % 16, 0);
        assert_eq!(s1.args_gpu % 16, 0);
        assert_eq!(s1.counters_gpu % 16, 0);
        assert_eq!(s1.args_offset, 0);

        let s2 = cursor.alloc_direct(budget, bv, bi, ba, bc, 3, 256, 256, 20, None);
        assert!(!s2.wrapped);
        assert!(s2.vertex_gpu >= s1.vertex_gpu + u64::from(s1.max_verts) * 20);
        assert!(s2.index_gpu >= s1.index_gpu + u64::from(s1.index_bytes));
        assert_eq!(s2.args_offset, DRAW_ARGS_STRIDE_BYTES);
        assert_eq!(s2.vertex_gpu % 16, 0);
        assert_eq!(s2.index_gpu % 16, 0);

        // Oversized direct draw clamps to ring capacity and triggers wrap.
        let huge = cursor.alloc_direct(budget, bv, bi, ba, bc, 65_535, 256, 256, 64, None);
        assert!(huge.wrapped);
        assert_eq!(huge.vertex_gpu, bv);
        assert_eq!(huge.index_gpu, bi);
        assert_eq!(u64::from(huge.index_bytes), budget.index_bytes);
        assert_eq!(huge.args_offset, 0);

        // Next draw after full-ring consumption must also wrap.
        let after_huge = cursor.alloc_direct(budget, bv, bi, ba, bc, 1, 64, 64, 16, None);
        assert!(after_huge.wrapped);
        assert_eq!(after_huge.vertex_gpu, bv);
        assert_eq!(after_huge.args_offset, 0);
    }

    #[test]
    fn keep_slots_preserves_slots_across_vi_wraps_until_bank_slots_exhausted() {
        let bank = MeshEmulBudget::from_mb(LOW_VRAM_RING_MB).per_bank();
        let mut cursor = RingCursor::default();
        let (bv, bi, ba, bc) = (0x1000_0000, 0x2000_0000, 0x3000_0000, 0x4000_0000);

        let s0 = cursor.alloc_direct_mode(bank, bv, bi, ba, bc, 2, 256, 256, 20, None, true);
        assert!(!s0.wrapped);
        assert!(!s0.slots_wrapped);
        assert_eq!(s0.args_offset, 0);

        // Oversized draw wraps vertex/index, but preserves slot 1 when keep_slots=true.
        let s1 = cursor.alloc_direct_mode(bank, bv, bi, ba, bc, 65_535, 256, 256, 64, None, true);
        assert!(s1.wrapped);
        assert!(!s1.slots_wrapped);
        assert_eq!(s1.vertex_gpu, bv);
        assert_eq!(s1.args_offset, DRAW_ARGS_STRIDE_BYTES);

        // Next draw also wraps vertex/index, advances to slot 2.
        let s2 = cursor.alloc_direct_mode(bank, bv, bi, ba, bc, 1, 64, 64, 16, None, true);
        assert!(s2.wrapped);
        assert!(!s2.slots_wrapped);
        assert_eq!(s2.args_offset, 2 * DRAW_ARGS_STRIDE_BYTES);

        // Exhaust all slots in the bank -> slots_wrapped must become true and reset slot to 0.
        for _ in 3..SLOTS_PER_BANK {
            let s = cursor.alloc_direct_mode(bank, bv, bi, ba, bc, 1, 1, 1, 4, None, true);
            assert!(!s.slots_wrapped);
        }
        let s_wrap = cursor.alloc_direct_mode(bank, bv, bi, ba, bc, 1, 1, 1, 4, None, true);
        assert!(s_wrap.wrapped);
        assert!(s_wrap.slots_wrapped);
        assert_eq!(s_wrap.args_offset, 0);
    }

    #[test]
    fn peek_matches_alloc_and_never_consumes_the_ring() {
        let budget = MeshEmulBudget::from_mb(LOW_VRAM_RING_MB);
        let mut cursor = RingCursor::default();
        let (bv, bi, ba, bc) = (0x1000_0000, 0x2000_0000, 0x3000_0000, 0x4000_0000);

        // A probe leaves the cursor where it was: the allocation it precedes
        // still gets the same offsets, capacities and slot.
        let before = cursor;
        let peeked = cursor.peek_direct(budget, 3, 64, 32, 20, false);
        assert_eq!(cursor.vertex, before.vertex);
        assert_eq!(cursor.index, before.index);
        assert_eq!(cursor.slot, before.slot);

        let s = cursor.alloc_direct(budget, bv, bi, ba, bc, 3, 64, 32, 20, None);
        assert_eq!(peeked, (s.max_verts, s.max_indices, s.wrapped));
        assert!(!s.wrapped);
        assert_eq!(s.args_offset, 0);

        // The epoch's last draw reports the wrap before it is taken: a memo
        // probe must see it (and stand aside) rather than reuse a slice whose
        // epoch is about to be reset.
        let mut full = RingCursor::default();
        let mut last = (0, 0, false);
        for _ in 0..=SLOTS {
            let (mv, mi, wrapped) = full.peek_direct(budget, 1, 1, 1, 4, false);
            last = (mv, mi, wrapped);
            if wrapped {
                break;
            }
            let _ = full.alloc_direct(budget, bv, bi, ba, bc, 1, 1, 1, 4, None);
        }
        assert!(last.2, "slot exhaustion must be visible to a probe");
    }

    #[test]
    fn tight_legacy_caps_cover_the_emitters_proven_write() {
        // The emitter writes `min(declared, threads)` vertex slots and index
        // words for the program's declared primitive maximum per group
        // (lower.rs:2789-2798, 14960-15048), and refuses threads > 128 /
        // maxima > 256 (lower.rs:6340). The tight caps must never fall below
        // those writes, never exceed the D3D12 spec ceiling, and never grow
        // today's 256/256.
        for threads in [1u32, 8, 32, 64, 96, 128] {
            for declared in [1u32, 32, 64, 128, 192, 256] {
                let (vertices, primitives) = legacy_group_caps(threads, declared, declared);
                let written_vertices = declared.min(threads).max(1);
                assert!(vertices >= written_vertices, "{threads}/{declared}: {vertices}");
                assert!(primitives >= declared, "{threads}/{declared}: {primitives}");
                assert!(vertices <= GROUP_CAP_CEILING && primitives <= GROUP_CAP_CEILING);
                assert!(vertices <= 128 + TIGHT_RESERVE_SLACK);
            }
        }
        // Field-shaped declarations: 64 threads (skinning meshlets, E39) with
        // the spec maxima, and a 128-primitive meshlet.
        assert_eq!(legacy_group_caps(64, 256, 256), (72, 256));
        assert_eq!(legacy_group_caps(64, 256, 128), (72, 136));
        assert_eq!(legacy_group_caps(128, 256, 256), (136, 256));
    }

    #[test]
    fn tight_caps_raise_the_epochs_group_budget() {
        let budget = MeshEmulBudget::from_mb(HIGH_VRAM_RING_MB);
        let draws_until_wrap = |max_verts: u32, max_prims: u32, stride: u32, groups: u32| {
            let mut cursor = RingCursor::default();
            let mut draws = 0u32;
            while !cursor
                .peek_direct(budget, groups, max_verts, max_prims, stride, false)
                .2
            {
                let _ = cursor.alloc_direct(budget, 0, 0, 0, 0, groups, max_verts, max_prims, stride, None);
                draws += 1;
                assert!(draws < 100_000, "the ring never wrapped");
            }
            draws
        };
        // The shipped legacy reservation (256/256) against the tight one for
        // a 64-thread, 128-primitive meshlet: the slice is ~1.9x smaller, so
        // an epoch carries ~1.9x as many draws before wrapping.
        for stride in [32u32, 48, 64] {
            let before = draws_until_wrap(256, 256, stride, 4);
            let tight = draws_until_wrap(72, 136, stride, 4);
            assert!(
                tight * 10 >= before * 18,
                "stride {stride}: tight {tight} not >= 1.8x the old {before}"
            );
        }
    }

    #[test]
    fn peek_matches_alloc_with_tight_caps_and_reports_the_coming_wrap() {
        let budget = MeshEmulBudget::from_mb(HIGH_VRAM_RING_MB);
        let mut cursor = RingCursor::default();
        for _ in 0..3 {
            let _ = cursor.alloc_direct(budget, 0, 0, 0, 0, 2, 72, 136, 48, None);
        }
        // Same request, peek then alloc: identical capacities and wrap flag.
        let peeked = cursor.peek_direct(budget, 2, 72, 136, 48, false);
        let slice = cursor.alloc_direct(budget, 0, 0, 0, 0, 2, 72, 136, 48, None);
        assert_eq!(peeked, (slice.max_verts, slice.max_indices, slice.wrapped));
        assert!(!slice.wrapped);

        // The epoch's last draw: the non-consuming probe reports the wrap and
        // the allocation it precedes takes it, so a memo probe never keys on
        // a slice whose epoch is about to reset.
        let mut full = RingCursor::default();
        let mut said = false;
        for _ in 0..100_000 {
            said = full.peek_direct(budget, 4, 72, 136, 40, false).2;
            if said {
                break;
            }
            let _ = full.alloc_direct(budget, 0, 0, 0, 0, 4, 72, 136, 40, None);
        }
        assert!(said, "the tight slice must wrap within the ring");
        assert!(full.alloc_direct(budget, 0, 0, 0, 0, 4, 72, 136, 40, None).wrapped);
    }

    #[test]
    fn slot_exhaustion_triggers_wrap() {
        let budget = MeshEmulBudget::from_mb(LOW_VRAM_RING_MB);
        let mut cursor = RingCursor::default();
        let (bv, bi, ba, bc) = (0x1000_0000, 0x2000_0000, 0x3000_0000, 0x4000_0000);

        for i in 0..SLOTS {
            let s = cursor.alloc_direct(budget, bv, bi, ba, bc, 1, 1, 1, 4, None);
            assert!(!s.wrapped, "unexpected wrap at slot {i}");
            assert_eq!(s.args_offset, u64::from(i) * DRAW_ARGS_STRIDE_BYTES);
        }
        let wrapped = cursor.alloc_direct(budget, bv, bi, ba, bc, 1, 1, 1, 4, None);
        assert!(wrapped.wrapped);
        assert_eq!(wrapped.args_offset, 0);
    }

    #[test]
    fn indirect_bounded_slices_join_the_epoch() {
        let budget = MeshEmulBudget::from_mb(LOW_VRAM_RING_MB);
        let mut cursor = RingCursor::default();
        let (bv, bi, ba, bc) = (0x1000_0000, 0x2000_0000, 0x3000_0000, 0x4000_0000);

        // Indirect draws size their slice from the assumed group budget
        // (indirect_groups() per record) and join the direct epoch: slots
        // advance, slices stay disjoint, and the ring wraps only when full.
        let groups = indirect_groups();
        let mut last_args = None;
        let mut wrapped_at = None;
        for i in 0..SLOTS + 1 {
            let s = cursor.alloc_direct(budget, bv, bi, ba, bc, groups, 256, 256, 32, None);
            if i > 0 && s.wrapped {
                wrapped_at = Some(i);
                break;
            }
            assert!(!s.wrapped, "unexpected wrap at draw {i}");
            if let Some(prev) = last_args {
                assert!(s.args_offset > prev, "slots must advance, draw {i}");
            }
            last_args = Some(s.args_offset);
        }
        // A bounded slice is a fraction of the ring, so several draws fit
        // before the wrap that starts a new epoch.
        assert!(wrapped_at.is_some_and(|w| w > 1), "expected batching, got {wrapped_at:?}");
    }

    #[test]
    fn epoch_share_values_are_parsed_but_the_gate_is_locked_off() {
        // The parser still recognises what an owner might write ...
        assert_eq!(epoch_share_for(None), EpochShare::Off);
        assert_eq!(epoch_share_for(Some("")), EpochShare::Off);
        assert_eq!(epoch_share_for(Some("0")), EpochShare::Off);
        assert_eq!(epoch_share_for(Some("off")), EpochShare::Off);
        assert_eq!(epoch_share_for(Some("1")), EpochShare::On);
        assert_eq!(epoch_share_for(Some(" true ")), EpochShare::On);
        assert_eq!(epoch_share_for(Some("ON")), EpochShare::On);
        // ... and the gate is the lock: it returns false for every value,
        // `epoch_share_for(Some("1")) == On` included (S37 killed; see its
        // note). Read here as the code reads it, without the env read:
        // `epoch_share_enabled()` is `false` unconditionally.
        assert!(!epoch_share_enabled());
    }

    #[test]
    fn shared_blocks_are_owned_once_per_traversal_and_reused_after_a_reset() {
        let blocks = EpochBlocks::default();
        let mut seen = std::collections::HashSet::new();
        for _ in 0..SHARE_BLOCKS {
            let (block, traversed) = blocks.take();
            assert!(!traversed, "no block is reused inside one traversal");
            assert!(seen.insert(block), "block {block} handed out twice");
            assert!(block < SHARE_BLOCKS);
        }
        assert_eq!(blocks.epoch(), 0);
        // The next take starts a traversal: the same block 0 comes back, and
        // whoever takes it records its reset (record_block_reset) in its own
        // list before its compute, so the reuse cannot reach a pending replay.
        assert_eq!(blocks.take(), (0, true));
        assert_eq!(blocks.epoch(), 1);
        let mut next = None;
        assert_eq!(blocks.slot(&mut next), (SHARE_BLOCK_SLOTS, 1, true, false));
    }

    #[test]
    fn shared_slices_carry_a_fresh_block_reset_and_a_new_list_gets_its_own_block() {
        let blocks = EpochBlocks::default();
        let mut share = None;
        for draw in 0..SHARE_BLOCK_SLOTS * 2 + 3 {
            let (slot, block, fresh, traversed) = blocks.slot(&mut share);
            assert_eq!(fresh, draw % SHARE_BLOCK_SLOTS == 0, "draw {draw}");
            assert_eq!(slot, block * SHARE_BLOCK_SLOTS + draw % SHARE_BLOCK_SLOTS);
            assert_eq!(block, draw / SHARE_BLOCK_SLOTS);
            assert!(!traversed);
        }
        assert_eq!(blocks.epoch(), 0);
        // A new recording (a new title list) takes a block of its own: its
        // first draw is fresh, so that list carries the reset of every slot it
        // uses and the previous list's args are never touched by it.
        let mut other = None;
        let (_, block, fresh, _) = blocks.slot(&mut other);
        assert!(fresh);
        assert_eq!(block, 3, "the next unowned block, not the previous list's");
    }

    #[test]
    fn two_recordings_never_share_a_slot_inside_one_traversal() {
        // Two title lists recorded at the same time (two `State`s) take
        // blocks of their own: no slot one list's compute writes is one the
        // other resets, so a replay's arguments can never be cleared by the
        // other list inside a traversal. Only the pool's traversal reuses a
        // block, and its taker resets the whole block before its compute.
        let blocks = EpochBlocks::default();
        let (mut a, mut b) = (None, None);
        let mut a_slots = std::collections::HashSet::new();
        let mut b_slots = std::collections::HashSet::new();
        for _ in 0..SLOTS / 2 - SHARE_BLOCK_SLOTS {
            let (sa, _, _, ta) = blocks.slot(&mut a);
            assert!(!ta, "the run stays inside one traversal");
            assert!(!a_slots.contains(&sa), "one list took slot {sa} twice");
            assert!(!b_slots.contains(&sa), "two lists share slot {sa}");
            a_slots.insert(sa);
            let (sb, _, _, tb) = blocks.slot(&mut b);
            assert!(!tb, "the run stays inside one traversal");
            assert!(!b_slots.contains(&sb), "one list took slot {sb} twice");
            assert!(!a_slots.contains(&sb), "two lists share slot {sb}");
            b_slots.insert(sb);
        }
        assert_eq!(blocks.epoch(), 0);
    }

    #[test]
    fn share_path_peek_ignores_the_per_list_slot_so_a_memo_probe_sees_no_false_wrap() {
        // The memo probe uses this: under the share gate only vertex/index
        // recycling invalidates a cached slice. The per-list slot cursor's
        // exhaustion is a wrap there, not here.
        let budget = MeshEmulBudget::from_mb(LOW_VRAM_RING_MB);
        let mut cursor = RingCursor::default();
        for _ in 0..SLOTS {
            let _ = cursor.alloc_direct(budget, 0, 0, 0, 0, 1, 1, 1, 4, None);
        }
        assert!(cursor.peek_direct(budget, 1, 1, 1, 4, false).2, "the per-list path wraps");
        assert!(
            !cursor.peek_direct(budget, 1, 1, 1, 4, true).2,
            "the share path must not wrap on the per-list slot cursor"
        );
    }

    #[test]
    fn compact_policy_is_opt_in_and_nvidia_gated() {
        assert_eq!(compact_policy_for(None, true), CompactPolicy::Off);
        assert_eq!(compact_policy_for(Some("0"), true), CompactPolicy::Off);
        assert_eq!(compact_policy_for(Some("true"), true), CompactPolicy::Off);
        assert_eq!(compact_policy_for(Some("1"), true), CompactPolicy::On);
        assert_eq!(compact_policy_for(Some(" 1 "), true), CompactPolicy::On);
        // Opted in on a non-NVIDIA adapter: the validated legacy replay stays.
        assert_eq!(compact_policy_for(Some("1"), false), CompactPolicy::NotNvidia);
    }

    #[test]
    fn compact_plan_bounds_worst_case_indices_and_dispatch() {
        // 2 groups x 64 primitive slots = 128 triangles = 384 indices = 1536 bytes.
        let plan = compact_plan(2, 64, 1536).expect("fits");
        assert_eq!(plan.total_prims, 128);
        assert_eq!(plan.dispatch_groups, 1);
        assert_eq!(compact_needed_bytes(2, 64), Some(1536));
        // One byte short: the legacy replay.
        assert_eq!(compact_plan(2, 64, 1535), None);
        // Degenerate inputs never select compaction.
        assert_eq!(compact_plan(0, 64, 512), None);
        assert_eq!(compact_plan(2, 0, 512), None);
        // One dispatch dimension cannot exceed 65,535 groups.
        assert_eq!(compact_plan(65_535, 256, u64::MAX), None);
        assert!(compact_plan(65_535, 1, u64::MAX).is_some());
    }

    #[test]
    fn compact_shader_compiles_as_cs_5_1() {
        let mut code = None;
        let mut errors = None;
        // SAFETY: the source and entry names live through the call; the
        // output blobs are ours.
        let made = unsafe {
            D3DCompile(
                COMPACT_SOURCE.as_ptr().cast(),
                COMPACT_SOURCE.len(),
                s!("mesh_emul_compact_test"),
                None,
                None,
                s!("main"),
                s!("cs_5_1"),
                0,
                0,
                &mut code,
                Some(&mut errors),
            )
        };
        if let (Err(e), Some(errors)) = (&made, errors.as_ref()) {
            // SAFETY: the blob's own bytes.
            let text = unsafe {
                std::slice::from_raw_parts(
                    errors.GetBufferPointer().cast::<u8>(),
                    errors.GetBufferSize(),
                )
            };
            panic!(
                "compact shader did not compile: {e}: {}",
                String::from_utf8_lossy(text)
            );
        }
        made.expect("cs_5_1");
        assert!(code.is_some_and(|c| unsafe { c.GetBufferSize() } > 0));
    }

    #[test]
    fn compact_argument_region_never_overlaps_the_legacy_arguments() {
        // The title's / legacy replay's argument prefix is 20 bytes at 0.
        const LEGACY_END: u64 = 20;
        const INDEXED_END: u64 = COMPACT_INDEX_ARGS_OFFSET + 20;
        assert!(LEGACY_END <= COMPACT_INDEX_ARGS_OFFSET);
        assert!(INDEXED_END <= DRAW_ARGS_STRIDE_BYTES);
        assert_eq!(DRAW_ARGS_STRIDE_BYTES % 4, 0);
        assert_eq!(COMPACT_INDEX_ARGS_OFFSET % 4, 0);
    }

    #[test]
    fn args_reset_seeds_both_argument_sets_per_slot() {
        let mut words = vec![0u32; SLOTS as usize * (DRAW_ARGS_STRIDE_BYTES as usize / 4)];
        seed_args_reset(&mut words, SLOTS as usize);
        let stride = DRAW_ARGS_STRIDE_BYTES as usize / 4;
        // The legacy semantic/indirect arguments: VertexCount=0, InstanceCount=1.
        assert_eq!(words[1], 1);
        assert_eq!(words[0], 0);
        // The compact argument set at +32 bytes: IndexCount=0, InstanceCount=1.
        let compact = COMPACT_INDEX_ARGS_OFFSET as usize / 4;
        assert_eq!(words[compact], 0);
        assert_eq!(words[compact + 1], 1);
        // The first set's other words and the gap between them stay zero.
        for w in [2, 3, 4, 5, 6, 7] {
            assert_eq!(words[w], 0, "legacy word {w}");
        }
        for w in compact + 2..stride {
            assert_eq!(words[w], 0, "post-compact word {w}");
        }
        // Slot 1 repeats the same layout (strides never overlap).
        assert_eq!(words[stride + 1], 1);
        assert_eq!(words[stride + compact + 1], 1);
    }

    #[test]
    fn ping_pong_per_bank_budget_preserves_total_vram_and_chunks() {
        let total = MeshEmulBudget::default_for_budget(Some(10 << 30));
        let bank = total.per_bank();
        assert_eq!(bank.vertex_bytes * BANKS as u64, total.vertex_bytes);
        assert_eq!(bank.index_bytes * BANKS as u64, total.index_bytes);
        assert_eq!(bank.slot_capacity(), SLOTS_PER_BANK);

        let mut cursor = RingCursor::default();
        let (bv, bi, ba, bc) = (0x1000_0000, 0x2000_0000, 0x3000_0000, 0x4000_0000);
        let first = cursor.alloc_direct(bank, bv, bi, ba, bc, 1, 1, 1, 4, None);
        assert_eq!(first.chunk, 0);
        for _ in 1..CHUNK_SLOTS {
            let s = cursor.alloc_direct(bank, bv, bi, ba, bc, 1, 1, 1, 4, None);
            assert_eq!(s.chunk, 0);
        }
        let next_chunk = cursor.alloc_direct(bank, bv, bi, ba, bc, 1, 1, 1, 4, None);
        assert_eq!(next_chunk.chunk, 1);
        assert!(!next_chunk.wrapped);
    }
}
