# Post-process strips: `LARP_NO_VIGNETTE` / `LARP_NO_DOF`

Status: the translator-level strips are ported (`crates/larp-shader/src/
emit/postfx.rs`), default off. This note records what they reach and what they
cannot, so nobody reads a no-op as a broken switch.

## What is wired

- `LARP_NO_VIGNETTE=1`: in a translated `PS_Composite*` / `PS_LateComposite`,
  the inline `ApplyVignette` guard
  `s_buffer_load_dwordx4 s[d:d+3], _, 544` ; `s_waitcnt` ;
  `s_cmp_eq_u32 s[d+3], 0` ; `s_cbranch_scc1 +83`
  becomes `s_branch +83` (the title's own effect-off path).
- `LARP_NO_DOF=1`: every `v_med3_f32 coc, x, low, 23.0` clamp of a translated
  pixel/compute program becomes `v_mov_b32 coc, 0` + two `s_nop`, so the
  circle of confusion is 0 (everything in focus). This reaches the programs
  listed in `crates/larp-gpu/src/dof.rs` (`CS_*`, `PS_*`), none of which is
  replaced.

Both are shape-matched on the console GFX10 code; a program that does not
match is left alone. A program with a `by_hash` CODE rule is skipped, because
that rule is keyed by the code as stored.

Oracle (one line, only when a switch is on):

```
postfx         vignette=1 depth_of_field=0 (LARP_NO_VIGNETTE / LARP_NO_DOF)
```

Rollback: unset both variables. The translation is then the title's, and the
shader cache key (which includes `larp_shader::SWITCHES`) returns to the
unswitched build on the next run.

## What the vignette strip does not reach

The title's final composite `7c649c422f6208e4` is a **whole replacement
shader** in `shaders/replace/7c649c422f6208e4.pixel.hlsl` (a two-step
decompile of the console program, which keeps the console's `CB4(544).w`
vignette branch at ~line 1096). The replacement lane swaps the code after
translation, so the translator strip cannot patch it.

To make `LARP_NO_VIGNETTE` cover that program, one of these is needed:

1. **Variant folder (preferred).** `apps/larp/build.rs` compiles base and
   `heap-2097152` only for this source (no `LARP_NO_RT`). Add a third pass
   `no-vignette/` with `-DLARP_NO_VIGNETTE_SHADER=1`, guard the branch in the
   HLSL with that macro (`if (asuint(_3449) == 0u || LARP_NO_VIGNETTE_SHADER)`),
   and have `shader_replace::file()` prefer `no-vignette/` when
   `LARP_NO_VIGNETTE=1`. Same shape as the `no-rt/` block at
   `crates/larp-gpu/src/shader_replace.rs:385-400`. Not done: `build.rs` is
   outside this strike's file region, and a hand-committed DXIL would go stale.
2. **Loader-side file pick** (no recompile): drop a prebuilt
   `7c649c422f6208e4.pixel.dxil` into a `no-vignette/` folder. This still
   needs the same loader gate and a trustworthy build of that DXIL.

Until one of those lands, expect the main composite's corners to stay
vignetted while other composite variants follow the switch. DOF is fully
covered.