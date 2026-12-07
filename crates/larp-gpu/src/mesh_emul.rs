//! Shared fixed-cap VRAM ring buffer for Mesh Shader compute emulation on GPUs
//! without hardware mesh shader support (e.g. NVIDIA Pascal).
//!
//! Allocated lazily only when `!host.caps().mesh_shaders`, and accounted under
//! `Pool::MeshEmul` in `crate::hostmem` / `crate::cardmem`. GPUs with native
//! mesh shaders allocate 0 bytes here.

use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R32_UINT, DXGI_SAMPLE_DESC};
use windows::core::Interface;

use crate::barriers::{
    ACCESS_COPY_DEST, ACCESS_INDEX_BUFFER, ACCESS_INDIRECT_ARGUMENT, ACCESS_SHADER_RESOURCE,
    ACCESS_UNORDERED_ACCESS, Buffer as BarrierBuffer, SYNC_COMPUTE_SHADING, SYNC_COPY,
    SYNC_EXECUTE_INDIRECT, SYNC_INDEX_INPUT, SYNC_VERTEX_SHADING,
};
use crate::host::{Host, HostList, host};
use crate::hostmem::Pool;

const LOW_VRAM_BUDGET_BYTES: u64 = 10 << 30;
const LOW_VRAM_RING_MB: u64 = 80; // 64 MiB vertex + 16 MiB index
const HIGH_VRAM_RING_MB: u64 = 160; // 128 MiB vertex + 32 MiB index
const MIN_RING_MB: u64 = 32;
const MAX_RING_MB: u64 = 512;
const ALIGNMENT_BYTES: u64 = 64 * 1024;
const SLICE_ALIGN_BYTES: u64 = 16;
const VERTEX_SHARE_NUM: u64 = 4;
const VERTEX_SHARE_DEN: u64 = 5;
const SLOTS: u32 = 8192;
const DRAW_ARGS_STRIDE_BYTES: u64 = 32;
const COUNTERS_STRIDE_BYTES: u64 = 16;

/// Aligned VRAM byte partition for the unified mesh-emulation ring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MeshEmulBudget {
    pub(crate) vertex_bytes: u64,
    pub(crate) index_bytes: u64,
    pub(crate) args_bytes: u64,
    pub(crate) counters_bytes: u64,
    pub(crate) total_bytes: u64,
}

impl MeshEmulBudget {
    /// Computes 64 KiB-aligned unified ring UAV buffer sizes from `mb` MiB.
    pub(crate) fn from_mb(mb: u64) -> Self {
        let clamped_mb = mb.clamp(MIN_RING_MB, MAX_RING_MB);
        let ring_bytes = clamped_mb << 20;
        let vertex_bytes = ((ring_bytes * VERTEX_SHARE_NUM) / VERTEX_SHARE_DEN)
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

    /// Chooses default ring size for a given GPU VRAM budget (`<= 12 GiB` -> 80 MiB, else 160 MiB).
    pub(crate) fn default_for_budget(budget_bytes: Option<u64>) -> Self {
        let mb = match budget_bytes {
            Some(b) if b <= LOW_VRAM_BUDGET_BYTES => LOW_VRAM_RING_MB,
            _ => HIGH_VRAM_RING_MB,
        };
        Self::from_mb(mb)
    }

    /// Reads optional `LARP_MESH_EMUL_RING_MB` override or falls back to budget-scaled default.
    pub(crate) fn from_env() -> Self {
        if let Some(mb) = std::env::var("LARP_MESH_EMUL_RING_MB")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
        {
            return Self::from_mb(mb);
        }
        let card_budget = crate::cardmem::figures().map(|f| f.budget);
        Self::default_for_budget(card_budget)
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
    pub(crate) wrapped: bool,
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

impl RingCursor {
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
    ) -> MeshSlice {
        let stride = stride.max(4);
        let groups_u64 = u64::from(groups.max(1));
        let req_vertex = groups_u64
            .saturating_mul(u64::from(max_verts_per_group.max(1)))
            .saturating_mul(u64::from(stride));
        let req_index = groups_u64
            .saturating_mul(u64::from(max_prims_per_group.max(1)))
            .saturating_mul(12); // 3 u32 indices per triangle

        let vertex_bytes = req_vertex
            .next_multiple_of(SLICE_ALIGN_BYTES)
            .clamp(SLICE_ALIGN_BYTES, budget.vertex_bytes);
        let index_bytes = req_index
            .next_multiple_of(SLICE_ALIGN_BYTES)
            .clamp(SLICE_ALIGN_BYTES, budget.index_bytes);

        let wrapped = self.vertex + vertex_bytes > budget.vertex_bytes
            || self.index + index_bytes > budget.index_bytes
            || self.slot >= SLOTS;
        if wrapped {
            self.vertex = 0;
            self.index = 0;
            self.slot = 0;
        }

        let v_off = self.vertex;
        let i_off = self.index;
        let slot = self.slot;

        self.vertex += vertex_bytes;
        self.index += index_bytes;
        self.slot += 1;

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
            wrapped,
        }
    }

    fn alloc_indirect(
        &mut self,
        budget: MeshEmulBudget,
        base_vertex: u64,
        base_index: u64,
        base_args: u64,
        base_counters: u64,
        stride: u32,
    ) -> MeshSlice {
        let stride = stride.max(4);
        // Force wrap before (this slice owns the full ring from offset 0) and after
        // (the next allocation is guaranteed to wrap and trigger an epoch reset).
        self.vertex = budget.vertex_bytes;
        self.index = budget.index_bytes;
        self.slot = SLOTS;

        let max_verts = (budget.vertex_bytes / u64::from(stride)).min(u64::from(u32::MAX)) as u32;
        let max_indices = (budget.index_bytes / 4).min(u64::from(u32::MAX)) as u32;

        MeshSlice {
            vertex_gpu: base_vertex,
            index_gpu: base_index,
            index_bytes: budget.index_bytes as u32,
            args_gpu: base_args,
            counters_gpu: base_counters,
            args_offset: 0,
            max_verts,
            max_indices,
            wrapped: true,
        }
    }
}

/// Unified sub-allocated device-local ring shared across all emulated mesh dispatches.
pub(crate) struct MeshEmulRing {
    vertex_uav: ID3D12Resource,
    index_uav: ID3D12Resource,
    args_uav: ID3D12Resource,
    counters_uav: ID3D12Resource,
    args_reset_src: ID3D12Resource,
    counters_reset_src: ID3D12Resource,
    vertex_gpu: u64,
    index_gpu: u64,
    args_gpu: u64,
    counters_gpu: u64,
    budget: MeshEmulBudget,
}

// SAFETY: D3D12 resource interfaces are free-threaded; all fields are immutable after init.
unsafe impl Send for MeshEmulRing {}
// SAFETY: as above.
unsafe impl Sync for MeshEmulRing {}

impl MeshEmulRing {
    /// Returns the shared unified ring, initializing it lazily only when mesh emulation is active.
    pub(crate) fn ring() -> Option<&'static Self> {
        static RING: OnceLock<Option<MeshEmulRing>> = OnceLock::new();
        RING.get_or_init(|| {
            let h = host()?;
            if !h.emulates_mesh() {
                return None;
            }
            let budget = MeshEmulBudget::from_env();
            let vertex_uav = h.uav_buffer(Pool::MeshEmul, budget.vertex_bytes)?;
            let index_uav = h.uav_buffer(Pool::MeshEmul, budget.index_bytes)?;
            let args_uav = h.uav_buffer(Pool::MeshEmul, budget.args_bytes)?;
            let counters_uav = h.uav_buffer(Pool::MeshEmul, budget.counters_bytes)?;
            let (args_reset_src, counters_reset_src) = make_reset_templates(h, budget)?;

            // SAFETY: all four buffers are live device-local D3D12 buffer resources.
            let (vertex_gpu, index_gpu, args_gpu, counters_gpu) = unsafe {
                (
                    vertex_uav.GetGPUVirtualAddress(),
                    index_uav.GetGPUVirtualAddress(),
                    args_uav.GetGPUVirtualAddress(),
                    counters_uav.GetGPUVirtualAddress(),
                )
            };

            tracing::info!(
                total_mb = budget.total_bytes >> 20,
                vertex_mb = budget.vertex_bytes >> 20,
                index_mb = budget.index_bytes >> 20,
                slots = SLOTS,
                "mesh emulation: unified sub-allocated VRAM ring allocated"
            );
            Some(Self {
                vertex_uav,
                index_uav,
                args_uav,
                counters_uav,
                args_reset_src,
                counters_reset_src,
                vertex_gpu,
                index_gpu,
                args_gpu,
                counters_gpu,
                budget,
            })
        })
        .as_ref()
    }

    /// Bump-allocates a 16-byte-aligned disjoint slice for a direct mesh dispatch
    /// using the command list's private [`RingCursor`].
    pub(crate) fn alloc_direct(
        &self,
        cursor: &mut RingCursor,
        groups: u32,
        max_verts: u32,
        max_prims: u32,
        stride: u32,
    ) -> MeshSlice {
        cursor.alloc_direct(
            self.budget,
            self.vertex_gpu,
            self.index_gpu,
            self.args_gpu,
            self.counters_gpu,
            groups,
            max_verts,
            max_prims,
            stride,
        )
    }

    /// Allocates the full ring for an indirect mesh dispatch, forcing wrap before and after.
    pub(crate) fn alloc_indirect(&self, cursor: &mut RingCursor, stride: u32) -> MeshSlice {
        cursor.alloc_indirect(
            self.budget,
            self.vertex_gpu,
            self.index_gpu,
            self.args_gpu,
            self.counters_gpu,
            stride,
        )
    }

    pub(crate) fn args_uav(&self) -> &ID3D12Resource {
        &self.args_uav
    }

    /// Returns the D3D12 index buffer view covering `slice`'s disjoint index range.
    pub(crate) fn index_buffer_view(&self, slice: &MeshSlice) -> D3D12_INDEX_BUFFER_VIEW {
        D3D12_INDEX_BUFFER_VIEW {
            BufferLocation: slice.index_gpu,
            SizeInBytes: slice.index_bytes,
            Format: DXGI_FORMAT_R32_UINT,
        }
    }

    /// Bulk-resets all `SLOTS` indirect-draw argument entries (`InstanceCount = 1, IndexCount = 0`)
    /// and zeroes all `SLOTS` counter entries with two VRAM-to-VRAM copies and enhanced barriers.
    /// Runs only at list start or when a ring wrap occurs.
    pub(crate) fn record_epoch_reset(&self, list: &HostList) {
        let before = [
            BarrierBuffer {
                sync: [SYNC_EXECUTE_INDIRECT | SYNC_COMPUTE_SHADING, SYNC_COPY],
                access: [ACCESS_INDIRECT_ARGUMENT | ACCESS_UNORDERED_ACCESS, ACCESS_COPY_DEST],
                resource: self.args_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
            BarrierBuffer {
                sync: [SYNC_COMPUTE_SHADING, SYNC_COPY],
                access: [ACCESS_UNORDERED_ACCESS, ACCESS_COPY_DEST],
                resource: self.counters_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
        ];
        crate::barriers::buffers(list, &before, "mesh-emul epoch-before");

        // SAFETY: `list` is an open graphics command list and all buffers live for the process.
        unsafe {
            list.list.CopyBufferRegion(
                &self.args_uav,
                0,
                &self.args_reset_src,
                0,
                self.budget.args_bytes,
            );
            list.list.CopyBufferRegion(
                &self.counters_uav,
                0,
                &self.counters_reset_src,
                0,
                self.budget.counters_bytes,
            );
        }

        let after = [
            BarrierBuffer {
                sync: [SYNC_COPY, SYNC_COMPUTE_SHADING],
                access: [ACCESS_COPY_DEST, ACCESS_UNORDERED_ACCESS],
                resource: self.args_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
            BarrierBuffer {
                sync: [SYNC_COPY, SYNC_COMPUTE_SHADING],
                access: [ACCESS_COPY_DEST, ACCESS_UNORDERED_ACCESS],
                resource: self.counters_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
            BarrierBuffer {
                sync: [SYNC_VERTEX_SHADING | SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING],
                access: [ACCESS_SHADER_RESOURCE | ACCESS_UNORDERED_ACCESS, ACCESS_UNORDERED_ACCESS],
                resource: self.vertex_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
            BarrierBuffer {
                sync: [SYNC_INDEX_INPUT | SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING],
                access: [ACCESS_INDEX_BUFFER | ACCESS_UNORDERED_ACCESS, ACCESS_UNORDERED_ACCESS],
                resource: self.index_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
        ];
        crate::barriers::buffers(list, &after, "mesh-emul epoch-after");
    }

    /// Lightweight slot-0-only reset (32 B args + 16 B counter) for indirect mesh dispatches,
    /// avoiding a full 384 KiB `SLOTS` copy on every indirect mesh draw.
    pub(crate) fn record_slot0_reset(&self, list: &HostList) {
        let before = [
            BarrierBuffer {
                sync: [SYNC_EXECUTE_INDIRECT | SYNC_COMPUTE_SHADING, SYNC_COPY],
                access: [ACCESS_INDIRECT_ARGUMENT | ACCESS_UNORDERED_ACCESS, ACCESS_COPY_DEST],
                resource: self.args_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
            BarrierBuffer {
                sync: [SYNC_COMPUTE_SHADING, SYNC_COPY],
                access: [ACCESS_UNORDERED_ACCESS, ACCESS_COPY_DEST],
                resource: self.counters_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
        ];
        crate::barriers::buffers(list, &before, "mesh-emul slot0-before");

        // SAFETY: `list` is an open graphics command list and all buffers live for the process.
        unsafe {
            list.list.CopyBufferRegion(
                &self.args_uav,
                0,
                &self.args_reset_src,
                0,
                DRAW_ARGS_STRIDE_BYTES,
            );
            list.list.CopyBufferRegion(
                &self.counters_uav,
                0,
                &self.counters_reset_src,
                0,
                COUNTERS_STRIDE_BYTES,
            );
        }

        let after = [
            BarrierBuffer {
                sync: [SYNC_COPY, SYNC_COMPUTE_SHADING],
                access: [ACCESS_COPY_DEST, ACCESS_UNORDERED_ACCESS],
                resource: self.args_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
            BarrierBuffer {
                sync: [SYNC_COPY, SYNC_COMPUTE_SHADING],
                access: [ACCESS_COPY_DEST, ACCESS_UNORDERED_ACCESS],
                resource: self.counters_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
            BarrierBuffer {
                sync: [SYNC_VERTEX_SHADING | SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING],
                access: [ACCESS_SHADER_RESOURCE | ACCESS_UNORDERED_ACCESS, ACCESS_UNORDERED_ACCESS],
                resource: self.vertex_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
            BarrierBuffer {
                sync: [SYNC_INDEX_INPUT | SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING],
                access: [ACCESS_INDEX_BUFFER | ACCESS_UNORDERED_ACCESS, ACCESS_UNORDERED_ACCESS],
                resource: self.index_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
        ];
        crate::barriers::buffers(list, &after, "mesh-emul slot0-after");
    }

    /// Lightweight transition back to compute UAV access when resuming a new batch
    /// within the same epoch (no copy needed because slices are disjoint).
    pub(crate) fn barrier_batch_resume(&self, list: &HostList) {
        let barriers = [
            BarrierBuffer {
                sync: [SYNC_EXECUTE_INDIRECT, SYNC_COMPUTE_SHADING],
                access: [ACCESS_INDIRECT_ARGUMENT, ACCESS_UNORDERED_ACCESS],
                resource: self.args_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
            BarrierBuffer {
                sync: [SYNC_VERTEX_SHADING | SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING],
                access: [ACCESS_SHADER_RESOURCE | ACCESS_UNORDERED_ACCESS, ACCESS_UNORDERED_ACCESS],
                resource: self.vertex_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
            BarrierBuffer {
                sync: [SYNC_INDEX_INPUT | SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING],
                access: [ACCESS_INDEX_BUFFER | ACCESS_UNORDERED_ACCESS, ACCESS_UNORDERED_ACCESS],
                resource: self.index_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
        ];
        crate::barriers::buffers(list, &barriers, "mesh-emul batch-resume");
    }

    /// Single batch barrier after N compute dispatches, before N indexed indirect draws.
    pub(crate) fn barrier_batch_after(&self, list: &HostList) {
        let barriers = [
            BarrierBuffer {
                sync: [SYNC_COMPUTE_SHADING, SYNC_EXECUTE_INDIRECT],
                access: [ACCESS_UNORDERED_ACCESS, ACCESS_INDIRECT_ARGUMENT],
                resource: self.args_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
            BarrierBuffer {
                sync: [SYNC_COMPUTE_SHADING, SYNC_VERTEX_SHADING],
                access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE],
                resource: self.vertex_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
            BarrierBuffer {
                sync: [SYNC_COMPUTE_SHADING, SYNC_INDEX_INPUT],
                access: [ACCESS_UNORDERED_ACCESS, ACCESS_INDEX_BUFFER],
                resource: self.index_uav.as_raw() as usize,
                offset: 0,
                size: u64::MAX,
            },
        ];
        crate::barriers::buffers(list, &barriers, "mesh-emul batch-after");
    }
}

/// Allocates the static `args_reset_src` (`[0, 1, 0, 0, 0, 0, 0, 0]` x `SLOTS`) and
/// zeroed `counters_reset_src` buffers in device-local VRAM, seeding them once via a
/// transient upload buffer.
fn make_reset_templates(
    h: &Host,
    budget: MeshEmulBudget,
) -> Option<(ID3D12Resource, ID3D12Resource)> {
    let args_upload = create_upload_buffer(h, budget.args_bytes)?;
    let counters_upload = create_upload_buffer(h, budget.counters_bytes)?;

    // SAFETY: both upload buffers are mapped briefly on creation to initialize static template data.
    unsafe {
        let mut ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        if let Err(e) = args_upload.Map(0, None, Some(&mut ptr)) {
            tracing::warn!(error = %e, "mesh emulation: failed to map args reset template");
            return None;
        }
        let words = std::slice::from_raw_parts_mut(
            ptr.cast::<u32>(),
            (budget.args_bytes / 4) as usize,
        );
        words.fill(0);
        for slot in 0..SLOTS as usize {
            // DrawIndexedArguments: IndexCountPerInstance=0, InstanceCount=1, rest=0.
            words[slot * (DRAW_ARGS_STRIDE_BYTES as usize / 4) + 1] = 1;
        }
        args_upload.Unmap(0, None);

        let mut cptr: *mut std::ffi::c_void = std::ptr::null_mut();
        if let Err(e) = counters_upload.Map(0, None, Some(&mut cptr)) {
            tracing::warn!(error = %e, "mesh emulation: failed to map counters reset template");
            return None;
        }
        std::ptr::write_bytes(cptr.cast::<u8>(), 0, budget.counters_bytes as usize);
        counters_upload.Unmap(0, None);
    }

    if let (Some(args_vram), Some(counters_vram)) = (
        h.uav_buffer(Pool::MeshEmul, budget.args_bytes),
        h.uav_buffer(Pool::MeshEmul, budget.counters_bytes),
    ) && seed_vram_templates(
        h,
        &args_vram,
        &args_upload,
        budget.args_bytes,
        &counters_vram,
        &counters_upload,
        budget.counters_bytes,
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
        let low_card = MeshEmulBudget::default_for_budget(Some(10 << 30));
        assert_eq!(low_card.vertex_bytes, 64 << 20);
        assert_eq!(low_card.index_bytes, 16 << 20);
        assert_eq!(low_card.args_bytes, 256 << 10);
        assert_eq!(low_card.counters_bytes, 128 << 10);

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
    fn direct_slices_are_16b_aligned_disjoint_and_wrap_cleanly() {
        let budget = MeshEmulBudget::from_mb(LOW_VRAM_RING_MB);
        let mut cursor = RingCursor::default();
        let (bv, bi, ba, bc) = (0x1000_0000, 0x2000_0000, 0x3000_0000, 0x4000_0000);

        let s1 = cursor.alloc_direct(budget, bv, bi, ba, bc, 2, 256, 256, 20);
        assert!(!s1.wrapped);
        assert_eq!(s1.vertex_gpu % 16, 0);
        assert_eq!(s1.index_gpu % 16, 0);
        assert_eq!(s1.args_gpu % 16, 0);
        assert_eq!(s1.counters_gpu % 16, 0);
        assert_eq!(s1.args_offset, 0);

        let s2 = cursor.alloc_direct(budget, bv, bi, ba, bc, 3, 256, 256, 20);
        assert!(!s2.wrapped);
        assert!(s2.vertex_gpu >= s1.vertex_gpu + u64::from(s1.max_verts) * 20);
        assert!(s2.index_gpu >= s1.index_gpu + u64::from(s1.index_bytes));
        assert_eq!(s2.args_offset, DRAW_ARGS_STRIDE_BYTES);
        assert_eq!(s2.vertex_gpu % 16, 0);
        assert_eq!(s2.index_gpu % 16, 0);

        // Oversized direct draw clamps to ring capacity and triggers wrap.
        let huge = cursor.alloc_direct(budget, bv, bi, ba, bc, 65_535, 256, 256, 64);
        assert!(huge.wrapped);
        assert_eq!(huge.vertex_gpu, bv);
        assert_eq!(huge.index_gpu, bi);
        assert_eq!(u64::from(huge.index_bytes), budget.index_bytes);
        assert_eq!(huge.args_offset, 0);

        // Next draw after full-ring consumption must also wrap.
        let after_huge = cursor.alloc_direct(budget, bv, bi, ba, bc, 1, 64, 64, 16);
        assert!(after_huge.wrapped);
        assert_eq!(after_huge.vertex_gpu, bv);
        assert_eq!(after_huge.args_offset, 0);
    }

    #[test]
    fn slot_exhaustion_triggers_wrap() {
        let budget = MeshEmulBudget::from_mb(LOW_VRAM_RING_MB);
        let mut cursor = RingCursor::default();
        let (bv, bi, ba, bc) = (0x1000_0000, 0x2000_0000, 0x3000_0000, 0x4000_0000);

        for i in 0..SLOTS {
            let s = cursor.alloc_direct(budget, bv, bi, ba, bc, 1, 1, 1, 4);
            assert!(!s.wrapped, "unexpected wrap at slot {i}");
            assert_eq!(s.args_offset, u64::from(i) * DRAW_ARGS_STRIDE_BYTES);
        }
        let wrapped = cursor.alloc_direct(budget, bv, bi, ba, bc, 1, 1, 1, 4);
        assert!(wrapped.wrapped);
        assert_eq!(wrapped.args_offset, 0);
    }

    #[test]
    fn indirect_isolates_before_and_after() {
        let budget = MeshEmulBudget::from_mb(LOW_VRAM_RING_MB);
        let mut cursor = RingCursor::default();
        let (bv, bi, ba, bc) = (0x1000_0000, 0x2000_0000, 0x3000_0000, 0x4000_0000);

        let d1 = cursor.alloc_direct(budget, bv, bi, ba, bc, 1, 64, 64, 16);
        assert!(!d1.wrapped);

        let ind = cursor.alloc_indirect(budget, bv, bi, ba, bc, 16);
        assert!(ind.wrapped);
        assert_eq!(ind.vertex_gpu, bv);
        assert_eq!(ind.index_gpu, bi);
        assert_eq!(u64::from(ind.index_bytes), budget.index_bytes);
        assert_eq!(ind.args_offset, 0);

        // Next direct draw after indirect must wrap to isolate.
        let d2 = cursor.alloc_direct(budget, bv, bi, ba, bc, 1, 64, 64, 16);
        assert!(d2.wrapped);
        assert_eq!(d2.vertex_gpu, bv);
        assert_eq!(d2.args_offset, 0);
    }
}
