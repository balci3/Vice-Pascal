//! Screen effects left out of a translation at the layer's request: the
//! composite's vignette (darkened corners) and depth of field (the circle of
//! confusion each depth of field program works out).
//!
//! Both are console code shapes, not settings of the title: a program that has
//! the shape is patched before the IR is built, in place, one dword for one
//! dword, so nothing else about the translation changes.
//!
//! - Vignette (`LARP_NO_VIGNETTE=1`): `PS_Composite*` and `PS_LateComposite`
//!   carry the effect behind one constant: `s_buffer_load_dwordx4 s[d:d+3], _,
//!   544` ; `s_waitcnt` ; `s_cmp_eq_u32 s[d+3], 0` ; `s_cbranch_scc1 +83`.
//!   The conditional branch becomes `s_branch +83`, the title's own path with
//!   the effect off.
//! - Depth of field (`LARP_NO_DOF=1`): the programs that need a pixel's circle
//!   of confusion end it with a clamp to 23 pixels, `v_med3_f32 coc, x, low,
//!   23.0`. Each such clamp becomes `v_mov_b32 coc, 0` and two `s_nop`s (the
//!   same three dwords): everything is in focus. The branches that skip the
//!   sum already give 0.
//!
//! Default: both effects stay (the title's program, untouched). A program a
//! rule by hash applies to ([`super::by_hash`]) is left as it is even when
//! asked: the rule is keyed by the code as stored, which a strip would change.
//!
//! One limit, by design of the replacement lane: the title's final composite
//! (`7c649c422f6208e4`) is a whole replacement shader in
//! `shaders/replace/`, so it never reaches this translation and keeps its
//! decompiled vignette branch (the strip does reach the other translated
//! composite variants `PS_Composite*` / `PS_LateComposite`). See
//! `shaders/replace/POSTFX-STRIPS.md`.
//!
//! Ported from Darner (`crates/darner-shader/src/emit/postfx.rs`, GPL-3.0,
//! TrustNo1), the vignette from a VIctory-MTrv0-Ultra build. The gradient
//! ("dark screen edges") and heat-haze strips of that file are not ported.

use std::sync::OnceLock;

use crate::gfx10::{self, Fields, Operand};
use crate::native::{HwStage, NativeProgram};

/// Which effects a translation leaves out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Strips {
    pub vignette: bool,
    pub dof: bool,
}

impl Strips {
    pub fn any(self) -> bool {
        self != Strips::default()
    }
}

thread_local! {
    /// What this thread's translations leave out ([`with_postfx_strips`]).
    #[cfg(test)]
    static STRIPS: std::cell::Cell<Strips> = const {
        std::cell::Cell::new(Strips { vignette: false, dof: false })
    };
}

/// Runs `f` with `strips` left out of what it translates. The strips before
/// are put back when `f` returns or unwinds.
#[cfg(test)]
pub fn with_postfx_strips<R>(strips: Strips, f: impl FnOnce() -> R) -> R {
    struct Restore(Strips);
    impl Drop for Restore {
        fn drop(&mut self) {
            STRIPS.set(self.0);
        }
    }
    let _restore = Restore(STRIPS.replace(strips));
    f()
}

/// Whether the environment asks for an effect (`1`, `on`, `true` or `yes`;
/// unset or anything else: the title's).
fn on(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| matches!(v.trim(), "1" | "on" | "true" | "yes"))
}

/// The effects asked for at the first translation. Once per process, and one
/// line of the log when one is asked for (nothing when none is).
fn asked() -> Strips {
    static ASKED: OnceLock<Strips> = OnceLock::new();
    *ASKED.get_or_init(|| {
        let strips = Strips { vignette: on("LARP_NO_VIGNETTE"), dof: on("LARP_NO_DOF") };
        if strips.any() {
            println!(
                "postfx         vignette={} depth_of_field={} (LARP_NO_VIGNETTE / LARP_NO_DOF)",
                strips.vignette, strips.dof
            );
        }
        strips
    })
}

/// `s_cbranch_scc1 +83` and the `s_branch +83` that replaces it.
const GUARD: u32 = 0xbf85_0053;
const ALWAYS: u32 = 0xbf82_0053;

/// The vignette's guard (`PS_Composite*` and `PS_LateComposite` share an
/// inline `ApplyVignette` block behind one constant): `s_buffer_load_dwordx4
/// s[d:d+3], _, 544` ; `s_waitcnt` ; `s_cmp_eq_u32 s[d+3], 0` ;
/// `s_cbranch_scc1 +83`. The branch's byte offset.
fn vignette_branch(native: &NativeProgram) -> Option<(usize, u32)> {
    if native.stage != HwStage::Ps {
        return None;
    }
    let insns = gfx10::decode(&native.code).ok()?;
    insns.windows(4).find_map(|w| {
        let [load, wait, cmp, branch] = w else {
            return None;
        };
        if load.name() != Some("s_buffer_load_dwordx4")
            || wait.name() != Some("s_waitcnt")
            || cmp.name() != Some("s_cmp_eq_u32")
            || branch.name() != Some("s_cbranch_scc1")
            || branch.words.first().copied() != Some(GUARD)
        {
            return None;
        }
        let Fields::Smem {
            data: Some(Operand::Scalar { code: d, dwords: 4 }),
            offset: 544,
            ..
        } = load.fields(native.wave64)
        else {
            return None;
        };
        let Fields::Sop { src, .. } = cmp.fields(native.wave64) else {
            return None;
        };
        let weight = [
            Operand::Scalar { code: d.saturating_add(3), dwords: 1 },
            Operand::Const(128),
        ];
        (src.as_slice() == weight).then_some((branch.offset, ALWAYS))
    })
}

/// Depth of field (`LARP_NO_DOF=1`): the programs that need a pixel's circle
/// of confusion work it out inline and end with a clamp to 23 pixels,
/// `v_med3_f32 coc, x, low, 23.0`, `low` being -23.0 (`s_mov_b32 low, -23.0`
/// earlier) or, where one side only is wanted, 0. Each such clamp becomes
/// `v_mov_b32 coc, 0` and two `s_nop` (the same three dwords): everything is
/// in focus. The branches that skip the sum already give 0.
fn dof_clamps(native: &NativeProgram) -> Vec<(usize, u32)> {
    const MAX: u32 = 0x41b8_0000; // 23.0
    const MIN: u32 = 0xc1b8_0000; // -23.0
    const LITERAL: u32 = 0xff;
    const ZERO: u32 = 0x80; // the inline constant 0
    const NOP: u32 = 0xbf80_0000;
    if !matches!(native.stage, HwStage::Ps | HwStage::Cs) {
        return Vec::new();
    }
    let Ok(insns) = gfx10::decode(&native.code) else {
        return Vec::new();
    };
    let mut lows: Vec<u32> = Vec::new();
    let mut out = Vec::new();
    for i in &insns {
        match *i.words.as_slice() {
            // s_mov_b32 s<d>, -23.0
            [w, MIN] if w & 0xff80_ffff == 0xbe80_03ff => lows.push((w >> 16) & 0x7f),
            // v_med3_f32, no abs, clamp or output modifiers
            [w0, w1, MAX] if w0 >> 8 == 0x00d5_5700 && w1 >> 27 == 0 => {
                let (low, high) = ((w1 >> 9) & 0x1ff, (w1 >> 18) & 0x1ff);
                if high == LITERAL && (low == ZERO || lows.contains(&low)) {
                    let mov = 0x7e00_0200 | ((w0 & 0xff) << 17) | ZERO;
                    out.extend([(i.offset, mov), (i.offset + 4, NOP), (i.offset + 8, NOP)]);
                }
            }
            _ => {}
        }
    }
    out
}

/// Whether a code rule by hash applies to `native` on this host
/// ([`super::by_hash`]): such a program is left as it is, as the rule is
/// keyed by the code as stored, which a strip would change.
fn ruled(native: &NativeProgram) -> bool {
    super::by_hash::code_ruled(&native.code)
}

/// Every word `strips` changes in `native`: byte offset and replacement.
/// All are found in the program as it was.
fn patches(native: &NativeProgram, strips: Strips) -> Vec<(usize, u32)> {
    let mut out = Vec::new();
    if !strips.any() || ruled(native) {
        return out;
    }
    if strips.vignette {
        out.extend(vignette_branch(native));
    }
    if strips.dof {
        out.extend(dof_clamps(native));
    }
    out
}

/// Patches `native` with what `strips` asks.
fn apply_with(native: &mut NativeProgram, strips: Strips) {
    let found = patches(native, strips);
    for &(at, word) in &found {
        native.code[at..at + 4].copy_from_slice(&word.to_le_bytes());
    }
}

/// Applies what this thread's [`with_postfx_strips`] asks.
#[cfg(test)]
fn apply(native: &mut NativeProgram) {
    apply_with(native, STRIPS.get());
}

/// Applies what the environment asks (`LARP_NO_VIGNETTE`, `LARP_NO_DOF`):
/// called by [`super::translate`] before the IR is built.
pub(super) fn apply_asked(native: &mut NativeProgram) {
    apply_with(native, asked());
}

#[cfg(test)]
mod tests {
    use super::*;

    // Hand-written programs of the shapes looked for.
    const ENDPGM: u32 = 0xbf81_0000;
    const NOP: u32 = 0xbf80_0000;
    const WAIT: u32 = 0xbf8c_0000;
    const SCC1: u32 = 0xbf85_0000;
    const VIGNETTE: Strips = Strips { vignette: true, dof: false };
    const DOF: Strips = Strips { vignette: false, dof: true };

    /// `s_mov_b32 s8, -23.0` ; `v_med3_f32 v1, v2, s8, 23.0` ;
    /// `v_med3_f32 v7, v7, 0, 23.0` ; one from s9, which holds no -23.0.
    fn clamps() -> NativeProgram {
        #[rustfmt::skip]
        let words = [
            0xbe88_03ff, 0xc1b8_0000,
            0xd557_0001, 0x03fc_1102, 0x41b8_0000,
            0xd557_0007, 0x03fd_0107, 0x41b8_0000,
            0xd557_0002, 0x03fc_1302, 0x41b8_0000,
            ENDPGM,
        ];
        program(HwStage::Ps, &words)
    }

    #[test]
    fn the_circle_of_confusion_clamps_become_zero() {
        let mut p = clamps();
        let found = patches(&p, DOF);
        assert_eq!(
            found,
            [
                (8, 0x7e02_0280),
                (12, NOP),
                (16, NOP),
                (20, 0x7e0e_0280),
                (24, NOP),
                (28, NOP)
            ]
        );
        assert!(patches(&p, VIGNETTE).is_empty());
        with_postfx_strips(DOF, || apply(&mut p));
        assert_eq!(names(&p, &[found[0], found[3]]), ["v_mov_b32"; 2]);
    }

    fn program(stage: HwStage, words: &[u32]) -> NativeProgram {
        NativeProgram {
            stage,
            wave64: true,
            vgprs: 64,
            layout: Vec::new(),
            used: Vec::new(),
            io: Default::default(),
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        }
    }

    /// `s_buffer_load_dwordx4` (op 10) or `x16` (op 12) into `s[sdata..]`.
    fn load(op: u32, sdata: u32, offset: u32) -> [u32; 2] {
        [0xf400_0000 | op << 18 | sdata << 6, 0xfa00_0000 | offset]
    }

    /// A guard: the load, the wait, `s_cmp_eq_u32 s11, 0`, a branch of
    /// `skip` dwords, and room for it to land in.
    fn guarded(offset: u32, skip: u32) -> NativeProgram {
        let mut words = load(10, 8, offset).to_vec();
        words.extend([WAIT, 0xbf06_800b, SCC1 | skip]);
        words.resize(words.len() + skip as usize, NOP);
        words.push(ENDPGM);
        program(HwStage::Ps, &words)
    }

    fn names(p: &NativeProgram, at: &[(usize, u32)]) -> Vec<&'static str> {
        let insns = gfx10::decode(&p.code).unwrap();
        at.iter()
            .map(|&(a, _)| {
                insns.iter().find(|i| i.offset == a).unwrap().name().unwrap()
            })
            .collect()
    }

    #[test]
    fn the_vignette_guard_becomes_a_branch_only_when_asked() {
        let mut p = guarded(544, 83);
        let original = p.code.clone();
        apply(&mut p);
        with_postfx_strips(DOF, || apply(&mut p));
        assert_eq!(p.code, original);
        with_postfx_strips(VIGNETTE, || apply(&mut p));
        assert_eq!(p.code[16..20], ALWAYS.to_le_bytes());
        assert_eq!(p.code[..16], original[..16]);
        assert_eq!(p.code[20..], original[20..]);
        assert_eq!(gfx10::decode(&p.code).unwrap()[3].name(), Some("s_branch"));
        assert!(patches(&guarded(540, 83), VIGNETTE).is_empty());
    }

    /// The names the two switches take, and that unset means the title's.
    #[test]
    fn the_switches_are_off_unless_their_variable_asks() {
        assert!(!on("LARP_POSTFX_TEST_UNSET_6F2A"));
        assert_eq!(Strips::default(), Strips { vignette: false, dof: false });
        assert!(!Strips::default().any());
        assert!(VIGNETTE.any() && DOF.any());
    }
}