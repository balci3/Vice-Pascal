//! Synthetic pass-through vertex shader (`vs_6_6`) for mesh shader compute
//! emulation on GPUs without hardware mesh shader support.
//!
//! Reads compact vertex records emitted by the compute-lowered mesh shader from
//! `t<SLOT_MESH_VERTS>` indexed by `SV_VertexID` and forwards every declared
//! vertex output element (plus zero-filled fallback values for unaliased
//! per-primitive outputs) to the original pixel shader.

use super::bitcode::{Attr, Bin, Cast, Term, V};
use super::container::SigElement;
use super::shader::{SLOT_MESH_VERTS, Shader};
use crate::ShaderError;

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dxbc::{Container, FourCC};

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
