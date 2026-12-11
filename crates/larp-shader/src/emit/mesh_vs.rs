//! Synthetic pass-through vertex shader (`vs_6_6`) for mesh shader compute
//! emulation on GPUs without hardware mesh shader support.
//!
//! Reads compact vertex records emitted by the compute-lowered mesh shader from
//! `t<SLOT_MESH_VERTS>` indexed by `SV_VertexID` and forwards every declared
//! vertex output element (plus zero-filled fallback values for unaliased
//! per-primitive outputs) to the original pixel shader.

use std::collections::BTreeMap;

use super::bitcode::{Attr, Bin, Cast, Term, V, pred};
use super::container::SigElement;
use super::shader::{SLOT_MESH_VERTS, Shader};
use crate::ShaderError;
use crate::dxbc::{Container, FourCC, u32_at};

/// Contiguous dword packing of a mesh shader's vertex outputs in the shared
/// mesh-emulation vertex ring buffer.
#[derive(Debug, Clone)]
pub(crate) struct MeshVertexLayout {
    elem_base: Vec<u32>,
    total_dwords: u32,
}

impl MeshVertexLayout {
    /// Computes contiguous per-element dword offsets for `outputs`.
    pub(crate) fn from_outputs(outputs: &[SigElement]) -> Self {
        let mut elem_base = Vec::with_capacity(outputs.len());
        let mut total_dwords = 0u32;
        for e in outputs {
            elem_base.push(total_dwords);
            total_dwords += u32::from(e.cols);
        }
        Self {
            elem_base,
            total_dwords,
        }
    }

    /// Returns the dword offset within one vertex record of `(elem_id, col)`.
    pub(crate) fn dword_of(&self, elem_id: usize, col: u8) -> u32 {
        self.elem_base[elem_id] + u32::from(col)
    }

    /// Returns the total number of contiguous dwords in one vertex record.
    pub(crate) fn total_dwords(&self) -> u32 {
        self.total_dwords
    }

    /// Returns the stride in bytes of one vertex record (minimum 4 bytes).
    pub(crate) fn stride_bytes(&self) -> u32 {
        self.total_dwords.max(1) * 4
    }
}

/// Builds a pass-through `vs_6_6` DXIL container reading from `t<SLOT_MESH_VERTS>`
/// using `SV_VertexID` and matching `outputs` (plus non-overlapping `prims`).
pub(crate) fn build(
    outputs: &[SigElement],
    prims: &[SigElement],
    layout: &MeshVertexLayout,
) -> Result<Vec<u8>, ShaderError> {
    if outputs.is_empty() {
        return Err(ShaderError::Unsupported {
            offset: 0,
            what: "a mesh shader without vertex outputs",
        });
    }
    let mut s = Shader::new(false);
    s.inputs = vec![SigElement {
        name: "SV_VertexID".into(),
        index: 0,
        kind: 1,
        comp: 5,
        interp: 0,
        row: Some(0),
        col: 0,
        cols: 1,
        usage: 1,
        half: false,
    }];

    let mut vs_outputs: Vec<SigElement> = outputs
        .iter()
        .cloned()
        .map(|mut e| {
            if e.interp == 0 {
                e.interp = match (e.kind, e.comp) {
                    (3, _) => 4,
                    (0 | 6 | 7, 9) => 2,
                    (0, _) => 1,
                    _ => 0,
                };
            }
            e.usage = (1 << e.cols) - 1;
            e
        })
        .collect();

    for p in prims {
        let Some(prow) = p.row else { continue };
        let overlaps = vs_outputs.iter().any(|o| {
            o.row == Some(prow) && o.col < p.col + p.cols && p.col < o.col + o.cols
        });
        if !overlaps {
            let mut extra = p.clone();
            extra.interp = 1;
            extra.usage = (1 << extra.cols) - 1;
            vs_outputs.push(extra);
        }
    }
    s.outputs = vs_outputs;

    let b = s.entry;
    let srv = s.root_srv_handle(SLOT_MESH_VERTS);
    let iu = s.m.undef(s.t.i32);
    let zero_i32 = s.m.i32(0);
    let zero_i8 = s.m.i8(0);
    let vid = s.op(
        b,
        "loadInput.i32",
        Attr::ReadNone,
        s.t.i32,
        4,
        &[zero_i32, zero_i32, zero_i8, iu],
    );
    let stride = s.m.i32(layout.stride_bytes());
    let base_byte = s.m.bin(b, Bin::Mul, vid, stride);
    let align = s.m.i32(4);
    let i32t = s.t.i32;
    let res_ret_i32 = s
        .m
        .named_struct("dx.types.ResRet.i32", vec![i32t, i32t, i32t, i32t, i32t]);

    let total_dwords = layout.total_dwords();
    let mut loaded_dwords = Vec::with_capacity(total_dwords as usize);
    let mut base_dword = 0u32;
    while base_dword < total_dwords {
        let count = (total_dwords - base_dword).min(4);
        let addr = if base_dword == 0 {
            base_byte
        } else {
            let chunk_off = s.m.i32(base_dword * 4);
            s.m.bin(b, Bin::Add, base_byte, chunk_off)
        };
        let mask = s.m.i8((1u8 << count) - 1);
        let loaded = s.op(
            b,
            "rawBufferLoad.i32",
            Attr::ReadOnly,
            res_ret_i32,
            139,
            &[srv, addr, iu, mask, align],
        );
        for lane in 0..count {
            loaded_dwords.push(s.m.extract(b, loaded, lane));
        }
        base_dword += count;
    }

    for (id, e) in outputs.iter().enumerate() {
        for col in 0..e.cols {
            let dword = layout.dword_of(id, col) as usize;
            emit_store(&mut s, b, id, col, e.comp == 9, loaded_dwords[dword]);
        }
    }

    for id in outputs.len()..s.outputs.len() {
        let cols = s.outputs[id].cols;
        let is_float = s.outputs[id].comp == 9;
        let zero = if is_float {
            s.m.f32(0)
        } else {
            s.m.i32(0)
        };
        for col in 0..cols {
            emit_store_val(&mut s, b, id, col, is_float, zero);
        }
    }

    s.m.terminate(b, Term::Ret);
    Ok(s.finish())
}

fn emit_store(s: &mut Shader, block: usize, id: usize, col: u8, is_float: bool, ival: V) {
    let val = if is_float {
        s.m.cast(block, Cast::Bitcast, ival, s.t.f32)
    } else {
        ival
    };
    emit_store_val(s, block, id, col, is_float, val);
}

fn emit_store_val(s: &mut Shader, block: usize, id: usize, col: u8, is_float: bool, val: V) {
    let name = if is_float {
        "storeOutput.f32"
    } else {
        "storeOutput.i32"
    };
    let args = [s.m.i32(id as u32), s.m.i32(0), s.m.i8(col), val];
    s.op(block, name, Attr::NoUnwind, s.t.void, 5, &args);
}

/// One vertex or per-primitive attribute stored in the emulated mesh buffer:
/// the console's semantic name travels with it, so the unpack vertex shader
/// matches the pixel shader's inputs by name, not by row alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeshOutput {
    pub name: String,
    pub index: u32,
    pub kind: u8,
    pub comp: u8,
    pub interp: u8,
    pub row: Option<u32>,
    pub col: u8,
    pub cols: u8,
    /// Dword offset of channel 0 from the start of a vertex or primitive record.
    pub dword_offset: u32,
}

/// How the semantic unpack plan fed a pixel shader's inputs, counted at
/// pipeline creation: a matched mesh output by semantic (`kind`, `index`,
/// name), a register alias (the same row/column under a different name), or
/// nothing (`OutputSource::Zero`). Out of band: the plan and the emitted DXIL
/// are the same as without it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlanFeedStats {
    /// Pixel shader inputs the plan considered (kinds 0 and 3..=7).
    pub inputs: usize,
    /// Inputs fed by the mesh output of the same semantic.
    pub semantic: usize,
    /// Inputs fed by a mesh output at the same register row/column but under
    /// another semantic name.
    pub row_alias: usize,
    /// Inputs fed nothing.
    pub zero: usize,
    /// Up to 8 misfed inputs, as `NAME#index<-SOURCE#index(rowN)` (row alias)
    /// or `NAME#index<-ZERO`.
    pub details: Vec<String>,
}

impl PlanFeedStats {
    fn detail(&mut self, text: String) {
        const MOST: usize = 8;
        if self.details.len() < MOST {
            self.details.push(text);
        }
    }
}

/// Memory layout and metadata emitted by an emulated mesh compute shader
/// (`LARP_MESH_SEMANTIC`). One group's slice of the ring:
///
/// ```text
/// [0 .. index_bytes)                 max_primitives packed index words
///                                    (9-bit v0 | v1<<10 | v2<<20 | edge flags | cull<<31)
/// [index_bytes .. prim_offset_bytes) max_vertices x vertex_dwords records
/// [prim_offset_bytes .. group_bytes) max_primitives x prim_dwords records
/// ```
///
/// The draw is non-indexed, `3 * max_primitives` vertices a group; the unpack
/// VS walks the slice by `SV_VertexID` and sends culled words off-screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeshEmuInfo {
    pub threads: u32,
    pub max_vertices: u32,
    pub max_primitives: u32,
    pub vertex_dwords: u32,
    pub prim_dwords: u32,
    pub vertex_outputs: Vec<MeshOutput>,
    pub prim_outputs: Vec<MeshOutput>,
}

impl MeshEmuInfo {
    /// Bytes reserved per group for packed primitive index words.
    pub fn index_bytes(&self) -> u32 {
        self.max_primitives * 4
    }

    /// Byte offset of vertex attribute records within one group slice.
    pub fn vertex_offset_bytes(&self) -> u32 {
        self.index_bytes()
    }

    /// Stride in bytes of one vertex record.
    pub fn vertex_stride_bytes(&self) -> u32 {
        self.vertex_dwords * 4
    }

    /// Byte offset of per-primitive attribute records within one group slice.
    pub fn prim_offset_bytes(&self) -> u32 {
        self.index_bytes() + self.max_vertices * self.vertex_stride_bytes()
    }

    /// Stride in bytes of one per-primitive record.
    pub fn prim_stride_bytes(&self) -> u32 {
        self.prim_dwords * 4
    }

    /// Total bytes occupied by one threadgroup in the intermediate buffer.
    pub fn group_bytes(&self) -> u32 {
        self.prim_offset_bytes() + self.max_primitives * self.prim_stride_bytes()
    }
}

#[derive(Clone, Copy)]
enum OutputSource {
    Vertex { dword_offset: u32, avail_cols: u8 },
    Prim { dword_offset: u32, avail_cols: u8 },
    Zero,
}

struct UnpackOutput {
    sig: SigElement,
    src: OutputSource,
}

/// Generates a `vs_6_6` DXIL container that unpacks `emu`'s raw group slice
/// (`t<SLOT_MESH_VERTS>`) by `SV_VertexID` into the input signature expected
/// by `ps_dxil` (or rasterizer system values only for depth-only pipelines).
pub fn unpack_vertex_shader(
    emu: &MeshEmuInfo,
    ps_dxil: Option<&[u8]>,
) -> Result<(Vec<u8>, PlanFeedStats), ShaderError> {
    if emu.max_vertices == 0 || emu.max_primitives == 0 {
        return Err(ShaderError::Unsupported {
            offset: 0,
            what: "an empty mesh shader output",
        });
    }

    let (plan, feed) = build_output_plan(emu, ps_dxil)?;

    let mut s = Shader::new(false);
    s.inputs = vec![SigElement {
        name: "SV_VertexID".into(),
        index: 0,
        kind: 1,
        comp: 5,
        interp: 0,
        row: Some(0),
        col: 0,
        cols: 1,
        usage: 1,
        half: false,
    }];
    s.outputs = plan.iter().map(|o| o.sig.clone()).collect();

    let buf = s.root_srv_handle(SLOT_MESH_VERTS);
    let e = s.entry;
    let i32t = s.t.i32;
    let undef_i32 = s.m.undef(i32t);
    let vid = {
        let zero = s.m.i32(0);
        let z8 = s.m.i8(0);
        s.op(
            e,
            "loadInput.i32",
            Attr::ReadNone,
            i32t,
            4,
            &[zero, zero, z8, undef_i32],
        )
    };

    let k3 = s.m.i32(3);
    let tri = s.m.bin(e, Bin::UDiv, vid, k3);
    let corner = s.m.bin(e, Bin::URem, vid, k3);
    let (group_idx, prim_idx) = if emu.max_primitives == 1 {
        (tri, s.m.i32(0))
    } else {
        let mp = s.m.i32(emu.max_primitives);
        (
            s.m.bin(e, Bin::UDiv, tri, mp),
            s.m.bin(e, Bin::URem, tri, mp),
        )
    };

    let group_stride = s.m.i32(emu.group_bytes());
    let group_base = s.m.bin(e, Bin::Mul, group_idx, group_stride);
    let k2 = s.m.i32(2);
    let prim_byte = s.m.bin(e, Bin::Shl, prim_idx, k2);
    let idx_off = s.m.bin(e, Bin::Add, group_base, prim_byte);

    let int_ret = s.m.named_struct("dx.types.ResRet.i32", vec![i32t; 5]);
    let idx_load = {
        let mask1 = s.m.i8(1);
        let align4 = s.m.i32(4);
        s.op(
            e,
            "rawBufferLoad.i32",
            Attr::ReadOnly,
            int_ret,
            139,
            &[buf, idx_off, undef_i32, mask1, align4],
        )
    };
    let packed = s.m.extract(e, idx_load, 0);
    let zero_i = s.m.i32(0);
    let mut culled = s.m.cmp(e, pred::SLT, packed, zero_i);
    let mask = s.m.i32(0x1ff);
    let max_vertices = s.m.i32(emu.max_vertices);
    for k in 0..3 {
        let shift = s.m.i32(k * 10);
        let bits = s.m.bin(e, Bin::LShr, packed, shift);
        let idx = s.m.bin(e, Bin::And, bits, mask);
        let past = s.m.cmp(e, pred::IUGE, idx, max_vertices);
        culled = s.m.bin(e, Bin::Or, culled, past);
    }

    let cull_bb = s.m.new_block();
    let draw_bb = s.m.new_block();
    s.m.terminate(e, Term::CondBr(culled, cull_bb, draw_bb));

    // Culled primitive: write a finite, identical off-screen degenerate position
    // (-2, -2, -2, 1) to SV_Position so every corner lies strictly outside the
    // clip frustum (x < -w, y < -w, z < 0) with zero screen area. This avoids
    // NaN rasterizer hangs observed on AMD RDNA 1 (RX 5700 XT) while remaining
    // guaranteed-culled regardless of DepthClipEnable.
    let neg_two_f = s.m.f32((-2.0f32).to_bits());
    let one_f = s.m.f32(1.0f32.to_bits());
    let zero_f_cull = s.m.f32(0);
    for (id, out) in plan.iter().enumerate() {
        for c in 0..out.sig.cols {
            let (suffix, val) = if out.sig.kind == 3 {
                (".f32", if c == 3 { one_f } else { neg_two_f })
            } else if out.sig.comp == 9 {
                (".f32", zero_f_cull)
            } else {
                (".i32", zero_i)
            };
            let id_k = s.m.i32(id as u32);
            let col_k = s.m.i8(c);
            s.op(
                cull_bb,
                &format!("storeOutput{suffix}"),
                Attr::NoUnwind,
                s.t.void,
                5,
                &[id_k, zero_i, col_k, val],
            );
        }
    }
    s.m.terminate(cull_bb, Term::Ret);

    // Active primitive: load vertex and/or per-primitive attributes and store them.
    let needs_vert = plan
        .iter()
        .any(|o| matches!(o.src, OutputSource::Vertex { .. }));
    let needs_prim = plan
        .iter()
        .any(|o| matches!(o.src, OutputSource::Prim { .. }));

    let v_base = if needs_vert {
        let k10 = s.m.i32(10);
        let shift = s.m.bin(draw_bb, Bin::Mul, corner, k10);
        let shifted = s.m.bin(draw_bb, Bin::LShr, packed, shift);
        // 9-bit vertex index per 10-bit corner field; bits 9, 19, 29 are console edge flags.
        let mask = s.m.i32(0x1FF);
        let v_idx = s.m.bin(draw_bb, Bin::And, shifted, mask);
        let v_stride = s.m.i32(emu.vertex_stride_bytes());
        let v_rel = s.m.bin(draw_bb, Bin::Mul, v_idx, v_stride);
        let v_off_base = s.m.i32(emu.vertex_offset_bytes());
        let v_off = s.m.bin(draw_bb, Bin::Add, v_off_base, v_rel);
        Some(s.m.bin(draw_bb, Bin::Add, group_base, v_off))
    } else {
        None
    };

    let p_base = if needs_prim {
        let p_stride = s.m.i32(emu.prim_stride_bytes());
        let p_rel = s.m.bin(draw_bb, Bin::Mul, prim_idx, p_stride);
        let p_off_base = s.m.i32(emu.prim_offset_bytes());
        let p_off = s.m.bin(draw_bb, Bin::Add, p_off_base, p_rel);
        Some(s.m.bin(draw_bb, Bin::Add, group_base, p_off))
    } else {
        None
    };

    let zero_f = s.m.f32(0);
    let align4 = s.m.i32(4);
    for (id, out) in plan.iter().enumerate() {
        let (base, dword_offset, avail_cols) = match out.src {
            OutputSource::Vertex {
                dword_offset,
                avail_cols,
            } => (v_base.expect("vertex base"), dword_offset, avail_cols),
            OutputSource::Prim {
                dword_offset,
                avail_cols,
            } => (p_base.expect("prim base"), dword_offset, avail_cols),
            OutputSource::Zero => {
                for c in 0..out.sig.cols {
                    let (suffix, val) = if out.sig.comp == 9 {
                        (".f32", zero_f)
                    } else {
                        (".i32", zero_i)
                    };
                    let id_k = s.m.i32(id as u32);
                    let col_k = s.m.i8(c);
                    s.op(
                        draw_bb,
                        &format!("storeOutput{suffix}"),
                        Attr::NoUnwind,
                        s.t.void,
                        5,
                        &[id_k, zero_i, col_k, val],
                    );
                }
                continue;
            }
        };

        let load_cols = out.sig.cols.min(avail_cols).min(4);
        let loaded = if load_cols > 0 {
            let addr = if dword_offset == 0 {
                base
            } else {
                let disp = s.m.i32(dword_offset * 4);
                s.m.bin(draw_bb, Bin::Add, base, disp)
            };
            let mask = s.m.i8((1u8 << load_cols) - 1);
            Some(s.op(
                draw_bb,
                if out.sig.comp == 9 {
                    "rawBufferLoad.f32"
                } else {
                    "rawBufferLoad.i32"
                },
                Attr::ReadOnly,
                if out.sig.comp == 9 { s.t.res_ret } else { int_ret },
                139,
                &[buf, addr, undef_i32, mask, align4],
            ))
        } else {
            None
        };

        for c in 0..out.sig.cols {
            let (suffix, val) = match loaded {
                Some(agg) if c < load_cols => {
                    let f = s.m.extract(draw_bb, agg, u32::from(c));
                    if out.sig.comp == 9 {
                        (".f32", f)
                    } else {
                        (".i32", f)
                    }
                }
                _ if out.sig.comp == 9 => (".f32", zero_f),
                _ => (".i32", zero_i),
            };
            let id_k = s.m.i32(id as u32);
            let col_k = s.m.i8(c);
            s.op(
                draw_bb,
                &format!("storeOutput{suffix}"),
                Attr::NoUnwind,
                s.t.void,
                5,
                &[id_k, zero_i, col_k, val],
            );
        }
    }
    s.m.terminate(draw_bb, Term::Ret);
    Ok((s.finish(), feed))
}

fn build_output_plan(
    emu: &MeshEmuInfo,
    ps_dxil: Option<&[u8]>,
) -> Result<(Vec<UnpackOutput>, PlanFeedStats), ShaderError> {
    let mut plan = Vec::new();
    let mut feed = PlanFeedStats::default();
    let mut occupied: BTreeMap<u32, u8> = BTreeMap::new();
    let mut next_row: u32 = 0;

    fn occupy(occupied: &mut BTreeMap<u32, u8>, next_row: &mut u32, row: u32, col: u8, cols: u8) {
        let mask = ((1u8 << cols.min(4)) - 1) << col.min(3);
        *occupied.entry(row).or_default() |= mask;
        *next_row = (*next_row).max(row + 1);
    }

    let mut emitted_sys: Vec<(u8, u32)> = Vec::new();

    if let Some(ps_bytes) = ps_dxil {
        let c = Container::parse(ps_bytes)?;
        let ps_inputs = match c.part(FourCC::ISG1) {
            Some(part) => super::signature(part.data)?,
            None => Vec::new(),
        };
        let ps_interps = c
            .part(FourCC::PSV0)
            .map(|p| psv_input_interps(p.data))
            .unwrap_or_default();

        for pi in &ps_inputs {
            if !matches!(pi.kind, 0 | 3 | 4 | 5 | 6 | 7) {
                continue;
            }
            let (found, from_prim, semantic_match) = find_mesh_output(emu, pi)
                .map_or((None, false, false), |(output, primitive, semantic)| {
                    (Some(output), primitive, semantic)
                });
            let row = pi.row.unwrap_or(next_row);
            let (col, cols) = if pi.kind == 3 {
                (0, 4)
            } else {
                (pi.col, pi.cols)
            };
            let src = match found {
                Some(o) if pi.kind == 3 && !from_prim => OutputSource::Vertex {
                    dword_offset: o.dword_offset,
                    avail_cols: o.cols,
                },
                Some(o) if semantic_match || (col >= o.col && (col - o.col) < o.cols) => {
                    let skip = if semantic_match { 0 } else { u32::from(col - o.col) };
                    let avail_cols = o.cols - skip as u8;
                    let dword_offset = o.dword_offset + skip;
                    if from_prim {
                        OutputSource::Prim {
                            dword_offset,
                            avail_cols,
                        }
                    } else {
                        OutputSource::Vertex {
                            dword_offset,
                            avail_cols,
                        }
                    }
                }
                _ => OutputSource::Zero,
            };
            feed.inputs += 1;
            match &src {
                OutputSource::Zero => {
                    feed.zero += 1;
                    feed.detail(format!("{}#{}<-ZERO", pi.name, pi.index));
                }
                OutputSource::Vertex { .. } | OutputSource::Prim { .. } => {
                    if semantic_match {
                        feed.semantic += 1;
                    } else {
                        feed.row_alias += 1;
                        if let Some(o) = found {
                            let row = o.row.map_or(u32::MAX, |r| r);
                            feed.detail(format!(
                                "{}#{}<-{}#{}(row{})",
                                pi.name, pi.index, o.name, o.index, row
                            ));
                        }
                    }
                }
            }

            let ps_interp = ps_interps
                .iter()
                .find(|&&(r, c, k, _)| r == row && c == pi.col && k == pi.kind)
                .map(|&(_, _, _, m)| m)
                .unwrap_or(0);
            let interp = match pi.kind {
                3 => 4,
                4 | 5 => 1,
                6 | 7 => 2,
                _ => match ps_interp {
                    1 => 1,
                    2 | 3 | 6 => 2,
                    4 | 5 | 7 => 4,
                    _ if from_prim => 1,
                    _ if pi.comp == 9 => 2,
                    _ => 1,
                },
            };

            if pi.kind != 0 {
                emitted_sys.push((pi.kind, pi.index));
            }
            occupy(&mut occupied, &mut next_row, row, col, cols);
            plan.push(UnpackOutput {
                sig: SigElement {
                    name: pi.name.clone(),
                    index: pi.index,
                    kind: pi.kind,
                    comp: pi.comp,
                    interp,
                    row: Some(row),
                    col,
                    cols,
                    usage: (1u8 << cols) - 1,
                    half: false,
                },
                src,
            });
        }
    }

    for (outputs, from_prim) in [(&emu.vertex_outputs, false), (&emu.prim_outputs, true)] {
        for o in outputs {
            if !matches!(o.kind, 3..=7) {
                continue;
            }
            if emitted_sys.contains(&(o.kind, o.index)) {
                continue;
            }
            emitted_sys.push((o.kind, o.index));
            let mask = ((1u8 << o.cols.min(4)) - 1) << o.col.min(3);
            let (row, col) = match o.row {
                Some(r) if (occupied.get(&r).copied().unwrap_or(0) & mask) == 0 => (r, o.col),
                _ => (next_row, 0),
            };
            occupy(&mut occupied, &mut next_row, row, col, o.cols);
            let interp = match o.kind {
                3 => 4,
                4 | 5 => 1,
                _ if from_prim => 1,
                _ => 2,
            };
            let src = if from_prim {
                OutputSource::Prim {
                    dword_offset: o.dword_offset,
                    avail_cols: o.cols,
                }
            } else {
                OutputSource::Vertex {
                    dword_offset: o.dword_offset,
                    avail_cols: o.cols,
                }
            };
            plan.push(UnpackOutput {
                sig: SigElement {
                    name: o.name.clone(),
                    index: o.index,
                    kind: o.kind,
                    comp: o.comp,
                    interp,
                    row: Some(row),
                    col,
                    cols: o.cols,
                    usage: (1u8 << o.cols) - 1,
                    half: false,
                },
                src,
            });
        }
    }

    if !plan
        .iter()
        .any(|o| o.sig.kind == 3 && matches!(o.src, OutputSource::Vertex { avail_cols: 4, .. }))
    {
        return Err(ShaderError::Unsupported {
            offset: 0,
            what: "mesh emulation without a complete vertex position",
        });
    }

    Ok((plan, feed))
}

/// The mesh output feeding the pixel input `pi`: by semantic (kind, index,
/// and the name for arbitrary rows), uniquely, else by row for an arbitrary
/// row. `true` in the second place says the primitive ring feeds it, in the
/// third that the semantic match was exact.
fn find_mesh_output<'a>(emu: &'a MeshEmuInfo, pi: &SigElement) -> Option<(&'a MeshOutput, bool, bool)> {
    let candidates = || {
        emu.vertex_outputs
            .iter()
            .map(|o| (o, false))
            .chain(emu.prim_outputs.iter().map(|o| (o, true)))
    };
    let by_semantic = |o: &MeshOutput| {
        o.kind == pi.kind
            && o.index == pi.index
            && (pi.kind != 0 || o.name.eq_ignore_ascii_case(&pi.name))
    };
    let by_row = |o: &MeshOutput| {
        pi.row.is_some() && o.row == pi.row && pi.col >= o.col && pi.col < o.col + o.cols
    };
    let mut matches = candidates().filter(|(o, _)| by_semantic(o));
    if let Some((first, primitive)) = matches.next() {
        if matches.next().is_none() {
            return Some((first, primitive, true));
        }
        let mut same_row = candidates().filter(|(o, _)| by_semantic(o) && by_row(o));
        let (output, primitive) = same_row.next()?;
        return same_row.next().is_none().then_some((output, primitive, false));
    }
    if pi.kind != 0 {
        return None;
    }
    let mut positions = candidates().filter(|(o, _)| o.kind == 0 && by_row(o));
    let (output, primitive) = positions.next()?;
    positions.next().is_none().then_some((output, primitive, false))
}

/// The pixel shader's `PSV0` input interpolation modes, as
/// (row, col, kind, mode) per input element.
fn psv_input_interps(psv: &[u8]) -> Vec<(u32, u8, u8, u8)> {
    fn take_u32(data: &[u8], off: &mut usize) -> Option<usize> {
        let n = u32_at(data, *off).ok()? as usize;
        *off = off.checked_add(4)?;
        Some(n)
    }
    fn parse(data: &[u8]) -> Option<Vec<(u32, u8, u8, u8)>> {
        let mut off = 0;
        let info_size = take_u32(data, &mut off)?;
        if info_size < 36 {
            return None;
        }
        let in_count = *data.get(off.checked_add(28)?)? as usize;
        off = off.checked_add(info_size)?;
        let res_count = take_u32(data, &mut off)?;
        if res_count != 0 {
            let res_size = take_u32(data, &mut off)?;
            off = off.checked_add(res_count.checked_mul(res_size)?)?;
        }
        let str_size = take_u32(data, &mut off)?;
        off = off.checked_add(str_size)?;
        let idx_count = take_u32(data, &mut off)?;
        off = off.checked_add(idx_count.checked_mul(4)?)?;
        if in_count == 0 {
            return Some(Vec::new());
        }
        let sig_size = take_u32(data, &mut off)?;
        if sig_size < 16 {
            return None;
        }
        let mut out = Vec::with_capacity(in_count);
        for i in 0..in_count {
            let start = off.checked_add(i.checked_mul(sig_size)?)?;
            let e = data.get(start..start.checked_add(sig_size)?)?;
            out.push((u32::from(e[9]), (e[10] >> 4) & 3, e[11], e[13]));
        }
        Some(out)
    }
    parse(psv).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dxbc::{Container, FourCC};

    #[test]
    fn primitive_semantic_wins_over_vertex_row_alias() {
        let mut emu = MeshEmuInfo {
            threads: 64,
            max_vertices: 64,
            max_primitives: 64,
            vertex_dwords: 4,
            prim_dwords: 1,
            vertex_outputs: vec![MeshOutput {
                name: "SV_Position".into(),
                index: 0,
                kind: 3,
                comp: 9,
                interp: 4,
                row: Some(0),
                col: 0,
                cols: 4,
                dword_offset: 0,
            }],
            prim_outputs: Vec::new(),
        };
        let mut tex = emu.vertex_outputs[0].clone();
        tex.kind = 0;
        tex.name = "TEXCOORD".into();
        tex.row = Some(1);
        tex.cols = 1;
        tex.dword_offset = 4;
        let mut mat = tex.clone();
        mat.name = "MATERIAL".into();
        mat.dword_offset = 7;
        emu.vertex_outputs.push(tex);
        emu.prim_outputs.push(mat);
        let pi = SigElement {
            name: "MATERIAL".into(),
            index: 0,
            kind: 0,
            comp: 5,
            interp: 1,
            row: Some(1),
            col: 0,
            cols: 1,
            usage: 1,
            half: false,
        };
        // The vertex TEXCOORD aliases the row; the primitive MATERIAL wins by name.
        let (output, primitive, exact) = find_mesh_output(&emu, &pi).unwrap();
        assert!(primitive && exact);
        assert_eq!(output.dword_offset, 7);
    }

    #[test]
    fn plan_feed_classifies_semantic_row_alias_and_zero() {
        use super::super::container::{Psv, build, psv, signature};
        let input = |name: &str, index: u32, kind: u8, row: u32, cols: u8| SigElement {
            name: name.into(),
            index,
            kind,
            comp: 9,
            interp: 0,
            row: Some(row),
            col: 0,
            cols,
            usage: (1u8 << cols) - 1,
            half: false,
        };
        // The mesh writes a position, TEXCOORD#0 at row 1 and TEXCOORD#2 at
        // row 2. The pixel shader below reads TEXCOORD#0 by name (SEMANTIC),
        // NORMAL#0 at row 2 (ROW_ALIAS: TEXCOORD#2 sits in that register) and
        // POSITION#1 at row 7 (ZERO: no mesh output there).
        let emu = MeshEmuInfo {
            threads: 128,
            max_vertices: 128,
            max_primitives: 128,
            vertex_dwords: 8,
            prim_dwords: 0,
            vertex_outputs: vec![
                MeshOutput {
                    name: "SV_Position".into(),
                    index: 0,
                    kind: 3,
                    comp: 9,
                    interp: 4,
                    row: Some(0),
                    col: 0,
                    cols: 4,
                    dword_offset: 0,
                },
                MeshOutput {
                    name: "TEXCOORD".into(),
                    index: 0,
                    kind: 0,
                    comp: 9,
                    interp: 2,
                    row: Some(1),
                    col: 0,
                    cols: 2,
                    dword_offset: 4,
                },
                MeshOutput {
                    name: "TEXCOORD".into(),
                    index: 2,
                    kind: 0,
                    comp: 9,
                    interp: 2,
                    row: Some(2),
                    col: 0,
                    cols: 2,
                    dword_offset: 6,
                },
            ],
            prim_outputs: Vec::new(),
        };
        let inputs = [
            input("SV_Position", 0, 3, 0, 4),
            input("TEXCOORD", 0, 0, 1, 2),
            input("NORMAL", 0, 0, 2, 2),
            input("POSITION", 1, 0, 7, 3),
        ];
        let isg = signature(&inputs, true);
        let psv0 = psv(&Psv {
            stage: 0,
            flag: false,
            inputs: &inputs,
            outputs: &[],
            prims: &[],
            mesh: None,
            geometry: None,
            bindings: &[],
            threads: [0; 3],
            wave_size: None,
        });
        let ps = build(&[(b"ISG1", &isg), (b"PSV0", &psv0)]);

        let (plan, feed) = build_output_plan(&emu, Some(&ps)).expect("plan");
        assert_eq!(feed.inputs, 4);
        assert_eq!(feed.semantic, 2);
        assert_eq!(feed.row_alias, 1);
        assert_eq!(feed.zero, 1);
        assert_eq!(plan.len(), 4);
        assert!(
            feed.details.iter().any(|d| d == "NORMAL#0<-TEXCOORD#2(row2)"),
            "details: {:?}",
            feed.details
        );
        assert!(
            feed.details.iter().any(|d| d == "POSITION#1<-ZERO"),
            "details: {:?}",
            feed.details
        );

        // The statistics travel through the shader build untouched; the VS is
        // built from the same plan the counters describe.
        let (vs, unpacked) = unpack_vertex_shader(&emu, Some(&ps)).expect("unpack");
        assert_eq!(unpacked, feed);
        assert!(!vs.is_empty());
    }

    #[test]
    fn psv_input_interpolation_round_trip() {
        use super::super::container::{Psv, psv};
        let inputs = [SigElement {
            name: "TEXCOORD".into(),
            index: 0,
            kind: 0,
            comp: 9,
            interp: 5,
            row: Some(2),
            col: 2,
            cols: 2,
            usage: 3,
            half: false,
        }];
        let bytes = psv(&Psv {
            stage: 0,
            flag: false,
            inputs: &inputs,
            outputs: &[],
            prims: &[],
            mesh: None,
            geometry: None,
            bindings: &[],
            threads: [0; 3],
            wave_size: None,
        });
        assert_eq!(psv_input_interps(&bytes), vec![(2, 2, 0, 5)]);
        assert!(psv_input_interps(&bytes[..bytes.len() - 2]).is_empty());
    }

    #[test]
    fn group_bytes_layout_is_consistent() {
        let emu = MeshEmuInfo {
            threads: 64,
            max_vertices: 64,
            max_primitives: 64,
            vertex_dwords: 4,
            prim_dwords: 0,
            vertex_outputs: Vec::new(),
            prim_outputs: Vec::new(),
        };
        assert_eq!(emu.index_bytes(), 256);
        assert_eq!(emu.vertex_offset_bytes(), 256);
        assert_eq!(emu.vertex_stride_bytes(), 16);
        assert_eq!(emu.prim_offset_bytes(), 256 + 64 * 16);
        assert_eq!(emu.group_bytes(), 256 + 64 * 16);
    }

    fn sig(name: &str, index: u32, kind: u8, comp: u8, interp: u8, row: u32, cols: u8) -> SigElement {
        SigElement {
            name: name.into(),
            index,
            kind,
            comp,
            interp,
            row: Some(row),
            col: 0,
            cols,
            usage: (1 << cols) - 1,
            half: false,
        }
    }

    #[test]
    fn layout_offsets_and_stride_are_contiguous() {
        let outputs = vec![
            sig("SV_Position", 0, 3, 9, 4, 0, 4),
            sig("TEXCOORD", 0, 0, 9, 2, 1, 2),
            sig("COLOR", 0, 0, 5, 1, 2, 1),
        ];
        let layout = MeshVertexLayout::from_outputs(&outputs);
        assert_eq!(layout.dword_of(0, 0), 0);
        assert_eq!(layout.dword_of(0, 3), 3);
        assert_eq!(layout.dword_of(1, 0), 4);
        assert_eq!(layout.dword_of(1, 1), 5);
        assert_eq!(layout.dword_of(2, 0), 6);
        assert_eq!(layout.stride_bytes(), 28);
    }

    #[test]
    fn pass_through_vs_builds_valid_dxil() {
        let outputs = vec![
            sig("SV_Position", 0, 3, 9, 4, 0, 4),
            sig("TEXCOORD", 0, 0, 9, 2, 1, 2),
            sig("COLOR", 0, 0, 5, 1, 2, 1),
        ];
        let prims = vec![sig("TEXCOORD", 1, 0, 5, 1, 3, 1)];
        let layout = MeshVertexLayout::from_outputs(&outputs);
        let mut dxil = build(&outputs, &prims, &layout).expect("build pass-through VS");

        let parsed = Container::parse(&dxil).expect("parse DXBC");
        assert!(parsed.part(FourCC::DXIL).is_some());
        assert!(parsed.part(FourCC::ISG1).is_some());
        assert!(parsed.part(FourCC::OSG1).is_some());
        assert!(parsed.part(FourCC::PSV0).is_some());

        if let Ok(mut v) =
            crate::emit::validator::Validator::load(crate::emit::validator::Validator::default_path().as_deref())
        {
            v.validate(&mut dxil).expect("DXIL validation failed");
        }
    }

    #[test]
    fn pass_through_vs_vectorized_masks_1_3_7_15_validate_dxil() {
        for extra_cols in [0u8, 1, 2, 3, 4] {
            let mut outputs = vec![sig("SV_Position", 0, 3, 9, 4, 0, 4)];
            if extra_cols > 0 {
                outputs.push(sig("TEXCOORD", 0, 0, 9, 2, 1, extra_cols));
            }
            let layout = MeshVertexLayout::from_outputs(&outputs);
            let mut dxil = build(&outputs, &[], &layout).expect("build pass-through VS");
            if let Ok(mut v) = crate::emit::validator::Validator::load(
                crate::emit::validator::Validator::default_path().as_deref(),
            ) {
                v.validate(&mut dxil).expect("DXIL validation failed");
            }
        }
    }
}
