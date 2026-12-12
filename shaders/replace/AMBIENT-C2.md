# C2 — no-RT clean-miss ambient: 0.35 vs 0.175 (design note, no code)

Status: **default left at 0.35** (byte-identical to today). No shader constant
and no loader path was changed in this strike. This note records why, and the
exact gated A/B to build next if the owner's eye asks for it.

## What the constant is

Under `LARP_NO_RT` the six probe-gather families have no hit to read, so they
store a uniform ambient instead of a miss record. The value is a compile-time
`uint` bit pattern, written at 36 sites (6 files × 3 assignments + 3 guard
folds in each):

| file (`shaders/replace/`) | sites |
|---|---|
| `3592426e3e9142d8.compute.hlsl` | 8306-8308, 8314-8316 |
| `aeb93e0888250bd3.compute.hlsl` | 3776-3778, 3783-3785 |
| `36f04a4ed0ad1d9b.compute.hlsl` | 2901-2903, 2908-2910 |
| `3d121c93c7f9a057.compute.hlsl` | 1395-1397, 1402-1404 |
| `b58eb3ca6ee46427.compute.hlsl` | 7383-7385, 7390-7392 |
| `a74a0746279f960d.compute.hlsl` | 3081-3083, 3088-3090 |

`1051931443u = 0x3EB33333 = 0.35f`. The intended lower value in the task is
`1043542835u = 0x3E333333 = 0.175f` (a `B` nibble went missing in one reading
of the history).

**Ledger conflict, unresolved by code:** WAR-ROOM E10 first read 0.175 as the
bug and 0.35 as the intended value; v1.6 (`d6e10e6`) deliberately rewrote all
36 sites to 0.35 to brighten interiors/night, and field acceptance is still
pending. The task frames 0.35 as the bug. Two readings, one constant: only an
owner A/B can settle it, so the default must stay put.

All sites are inside `#ifdef LARP_NO_RT`; the base and `heap-2097152` DXIL
variants do not contain them. On Pascal (`RaytracingTier < 1.1`) the loader
uses the `no-rt/` variant, so that is the file the A/B must change.

## Can a gated 0.35/0.175 DXIL pair be built here?

Not inside this strike's file region (`crates/larp-shader/**`, `shaders/**`,
`crates/larp-gpu/src/{planes,shader_replace,fsr}.rs`). Findings:

1. **Build.** `apps/larp/build.rs` compiles every `<hash>.<stage>.hlsl` three
   times: base, `heap-2097152` (`-DLARP_VIEW_HEAP_SIZE=…`), and `no-rt`
   (`-DLARP_NO_RT=1`). There is no macro knob for the ambient, and `build.rs`
   is outside the allowed region. A fourth pass would be:
   `-DLARP_C2_AMBIENT_BITS=1043542835u` → `target/shader-replace/no-rt-c2/`.
2. **Loader.** `shader_replace::read` keys files by `(hash, stage)`; a second
   file with the same hash cannot sit beside the first. The existing variant
   folders (`heap-2097152`, `no-rt`) are the only alternatives, selected by
   hardware (`rt_tier_1_1`, `view_heap_limit`), not by env. A `no-rt-c2`
   sibling folder is the natural slot: `shader_replace.rs:385-400` (beside the
   `no-rt` read) and `shader_replace.rs:217-229` (`file()`, choose it when
   `LARP_AMBIENT_C2` asks and RT 1.1 is absent).
3. **Runtime byte patch — rejected.** The constant is LLVM-bitcode VBR6 data
   inside the DXIL part, not a byte-aligned `f32`: `33 33 B3 3E` does not
   occur in the compiled `no-rt/*.dxil`. `0.35` and `0.175` happen to encode to
   the same five 7-bit chunks (only one payload group differs), so an in-place
   bit splice is *theoretically* possible, but it would also need the DXBC
   digest and the `HASH` part reconciled and the driver's shader cache
   collided/reset. That is a shader-constant touch with no hardware proof —
   exactly what the task forbids without certainty. Not done.
4. **Committed prebuilt DXIL — rejected.** It would go stale on any HLSL edit
   and the repo keeps only sources; `precompile` was not to be run.

### The smallest safe next step (when the region includes `apps/larp/build.rs`)

1. In each of the six sources, wrap the constant:
   ```hlsl
   #ifndef LARP_C2_AMBIENT_BITS
   #define LARP_C2_AMBIENT_BITS 1051931443u   // 0.35f
   #endif
   ```
   and use `LARP_C2_AMBIENT_BITS` at the 36 sites (comments stay).
2. `build.rs`: add the `no-rt-c2` pass with
   `-DLARP_C2_AMBIENT_BITS=1043542835u` and `-DLARP_NO_RT=1`.
3. `shader_replace.rs`: add `c2: Option<Box<File>>` to `File`, read
   `dir.join("no-rt-c2").join(name)` beside the `no-rt` block, and in `file()`
   return it when `LARP_AMBIENT_C2=1|0.175` **and** `!rt_tier_1_1()`.
4. Oracle: one startup INFO naming the variant actually in use, e.g.
   `ambient c2: 0.175 DXIL in use (LARP_AMBIENT_C2)`, and the existing
   `shader replaced` line naming `no-rt-c2\...dxil`.
5. Rollback proof: unset env → the same `no-rt` bytes (byte-for-byte), INFO
   absent; `LARP_AMBIENT_C2=0` identical.

Expected visual tells: 0.175 is half the indoor fill, so blue/violet seams and
green mottling may drop while interiors/night get darker. If interiors go
pitch black, the bug is not C2's constant but the early-miss store surgery
(WAR-ROOM E12).

## Alternative stand-in (`ambient-live.txt`) — reference design, not ported

PascalVODKA's `crates/larp-gpu/src/ambient.rs` (GPL-3.0) replaces the traced
diffuse light *after* `CS_ScreenProbes_TemporalResolve_*` with an estimate
built from the frame: the previous frame's `CS_CacheScreenSpaceRadiance` is
averaged in 64×36 cells, first-order harmonics are taken at 160×90 points, and
each pixel gets the depth-weighted cell mean (optionally shaded in creases).
It is live-tunable through `LARP_AMBIENT_LIVE=<file>`, a file re-read on
change with lines such as `ambient=<share|constant:level>`, `shade=`,
`air=`, `specular=`, `raymiss=`, plus `LARP_AMBIENT`, `LARP_AMBIENT_AIR`,
`LARP_AMBIENT_SPECULAR`, `LARP_AMBIENT_RT`.

Why it is not the cheap lever: it is an ~83 KB module that adds dispatches and
a readback-shaped resource path to our queue, needs `HostList` bindings that
our `larp-gpu` host does not have in this region, and the ledger measured it at
**0 fps gain** (WAR-ROOM E72(d)). It remains the right long-term answer for
time-of-day/sky-tinted indirect light; the 0.35↔0.175 DXIL pair is the right
first A/B for C2.

## A/B protocol (owner)

Same save, same time of day, same weather; capture 3 stills per setting:
night interior with a lamp, night street, daytime horizon with a bright wall.
For each: env unset (0.35, today) vs `LARP_AMBIENT_C2=1` (0.175). Compare
interior brightness, blue/violet seams at probe tile edges, green mottling on
floors, and blown highlights. Revert on any interior that reads as unlit.