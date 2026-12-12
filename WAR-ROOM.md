# WAR-ROOM — NO:RT Stability Campaign

**Motto: NO:RT.** Ray tracing does not exist for us. Everything below serves one
goal: **a playable, stable build** — steady 20–25 fps, flat frame times (no ms
spikes), on the 6–11 GB Pascal/first-gen-RT band (GTX 1060 6GB / 1080 Ti 11GB).
Graphics quality is not a scoring category: GTA 5 / PS3-era looks are acceptable.
GTX 960 4GB is noted but not a design target.

This document is the living memory of the campaign. Every session starts here.
Evidence first, hypotheses second, fixes third, measurements always.

---

## 1. Evidence ledger (2026-12-09, Ozan's rig: Pascal NVIDIA, 32 threads / 31 GiB, NO:RT + mesh-emul active)

Source logs: `play.log`, `play.log.err`, `crashes.log` (package `CNF-Larp`),
launchers `series-s*.cmd`. Line refs are into `play.log.err` unless noted.

- **E1 — Boot-window spikes.** L85-86: over 231 frames: median 16.7 ms but
  **p99 231.8 ms, max 639.2 ms**, largest frame-to-frame change 628.8 ms, while
  **101,724 pipelines were still being made**. L36: draws/dispatches **wait for
  every pipeline being made, however long** — this build's watchdog is fed, so
  the unbounded path is active (E14 has the exact path selection;
  `LARP_PIPELINE_WAIT_MS` budget is opt-in).
- **E2 — Menu pacing is perfect.** L90-91 and L130-131: median 16.7, p99 17.3–17.4,
  max 17.6 ms, 60 fps. ⇒ **All user-visible problems are open-world-load
  problems**: streaming, new pipeline variants, GI work — not the present path.
- **E3 — Pipeline workers = 2.** L24 `workers=2 while_held=2` on a 32-thread box
  (formula would give 12). Cause: `series-s.cmd` sets `LARP_PRELOAD_THREADS=2`.
  Its comment records a real measurement: *multi-threaded **in-game** compiles
  hang the GTX 10 (Pascal, nvwgf2umx) driver; offline precompile runs 8.*
  Consequence: slow prewarm (larpcity #4508 signature: ~70–270 pipelines/min)
  and in-game variant compiles trickle → spikes (E1).
- **E4 — NVIDIA view-heap ceiling clamps half the title's descriptor slots to
  null.** L25 + L37: host view heap holds 1,000,000 views (NVIDIA cap;
  `PORTABLE_VIEWS`, `descriptor/host.rs:257`); title slots end at
  `title_end(1M) = 606,782`; **the title asked for 1,245,184 slots** ⇒ 638,402
  title slots read the null slot on every NVIDIA card. AMD hosts take
  `UNCAPPED_VIEWS = 2,097,152` ⇒ everything fits there. Candidate structural
  cause of NVIDIA-only texture corruption / pixelation. **Needs measurement
  before any fix:** diagnostics feature's `DEVICE_WRITES` (highest title slot a
  device call wrote) on a diag build.
- **E5 — Reproducible driver crash.** `crashes.log`: 2× `0xc0000005` at
  `nvwgf2umx.dll+0x6c0aea` (read 0x18, rcx=0) through `larp.exe+0x3053c4 →
  +0x30c914 → +0x3da194` → title threads; plus one command-list close failure
  `0x80070057`. Symbolize the three larp.exe RVAs from `target/release/larp.pdb`.
- **E6 — Settings fight the motto.** `play.log` L16/L28: under NO:RT the run
  carries `global_illumination_quality=ultra`, `directional_shadow_quality=ultra`,
  `local_shadow_quality=ultra`, `lighting_quality=high`, `particle_quality=ultra`,
  `tessellation=high` (title's own defaults were medium/low) — pure ms + VRAM
  waste for a fallback GI. Meanwhile `tex_lod_scale_* = 0.25…0.5` biases mips
  down (pixelated/mosaic look) and `stream_budget = default` (3977 MB, Series S)
  on cards that cannot hold it.
- **E7 — Pacing chain has three bosses.** `frame_rate=60` (options.ini /
  LARP_FRAME_RATE) + FSR frame generation 2x + `desired_fps=30` in settings.
  Present interval 16.667 ms (L23). Decide one authority for the 20–25 fps target.
- **E8 — Museum note (series-s-fast.cmd).** `LARP_SHADER_LOOP_LIMIT=16` cuts BVH
  walks but leaves loop outputs half-written → colored confetti speckle (worse
  than leave-out). Knob stays in exe, default 2^20 = neutral. Real fix path:
  early-miss store surgery (v1.5 shelf). Do not re-litigate the loop limit.
- **E9 — Unbounded wait is not naive.** `make.rs:389-414`: two cold runs that
  dropped first-frame work (hair strands, sky/light caches) stayed wrong for
  minutes. Hence `lasting()` pipelines always wait; the opt-in budget only ever
  skips **non-lasting graphics** pipelines. Any default change must keep that
  distinction.
- **E10 — The "0.35" clean-miss ambient is 0.175f (agent A, Finding A).** All six
  gather families store `1043542835u` = `0x3E333333` = **0.175f**; the intended
  0.35f is `0x3EB33333` = `1051931443u` (a `B` nibble went missing; `git show
  663ad22` confirms the 0.5→0.35 commit wrote the wrong constant). Comments say
  `// 0.35f`, `GTX_EDITION.md:34` documents 0.35. The gathers are **the only
  indoor light source under no-rt** ⇒ interiors/night are half as bright as
  tuned. Sites: `3592426e3e9142d8.compute.hlsl:8306-8308` (+ guard fold
  :8314-8316), `aeb93e08:3776-3778`, `36f04a4e:2901-2903`, `3d121c93:1395-1397`,
  `b58eb3ca:7383-7385`, `a74a0746:3081-3083`.
- **E11 — Neighbor-voxel fill encodes a different ambient, unmasked (agent A,
  Finding B).** `3592426e3e9142d8.compute.hlsl:7586-7587` (+7 sibling sites)
  write `elem[+2]=asfloat(330u)`, `elem[+3]=asfloat(169u)` = pack of chan 10
  (=0.35) **unmasked**, while the cell's own record stores elem2 **masked to 8
  bits** (`_6399 = 255 & _6379`, :8325) of chan 5 (=0.175). Bit 8 of 330 leaks
  into the reconstructed 15-bit pack (decodes R10 **G18** B10: greenish, ~1.8×).
  Two inconsistent encodings adjacent in the GI cache ⇒ spatial mottling that
  moves as probes allocate/expire ⇒ open-world boiling/flicker.
- **E12 — Loop-limit abort kills lanes without stores (agent A, Finding C).**
  `larp-shader/src/emit/lower.rs:14562-14565` (limit → abort block),
  `:14761-14775` (abort = `discard` / plain `Ret` — **no output stores**),
  `:14657-14667` (conditional back edges exit with partial state). On Pascal no
  host BVH exists, walks iterate zeroed/stale title memory; which lanes get cut
  is data-dependent per frame ⇒ hit/miss flips frame to frame (flicker), and cut
  lanes leave consumers reading last frame's buffer (ghosts). Cut lanes also
  burn up to 4096 iterations (compute default, `lower.rs:14735-14740`) = cost.
  This is exactly the "early-miss store surgery" the museum note (E8) names as
  the real fix, on the v1.5 shelf.
- **E13 — The v1.4 NaN/Inf guard cannot fire (agent A, Finding H).** The guard
  tests the constants the preceding `#ifdef LARP_NO_RT` block just assigned
  (`3592426e:8306-8316`): `isnan(const)||const>1.0` is always false. Ruled out
  as a flicker source; and real NaN radiance from the evaluation path is **not**
  guarded, contrary to commit `7ba484b`'s message.
- **E14 — The wait-path truth (agent C).** Default (no env) is a **500 ms shared
  per-frame budget** (`make.rs:322`, `WAIT_BUDGET`), graphics compiled on the
  waiting thread; **unbounded** `wait_for` only where `waits_for_all()` — i.e.
  where the title's watchdog heartbeat is known (`make.rs:389-414`). Ozan's log
  L30 shows the watchdog feeder active ⇒ **his runs take the unbounded path**.
  The opt-in `LARP_PIPELINE_WAIT_MS` path (`wait_budgeted`, `make.rs:1142-1148`)
  waits only for a *worker* (never compiles on the title thread) and carries the
  `dropped_once` guard (fix #335, `c048b3a`: a budget-dropped pipeline is waited
  for in full next time) ⇒ safe default-flip candidate.
- **E15 — FG pacing degrades when generation is slow (agent C).** The #186 fix
  (`dlssfg.rs:1787-1876`, pacer thread, anchor-from-made) shifts waiting pictures
  by at most `interval/4` (`:1841-1847`); when a generated frame takes longer
  (heavy night frames) the cap saturates ⇒ old alternating-gap judder returns;
  `catch_up` drops generated pictures when the title's next frame is late
  (`:1112-1128`). Detect: F9 bracketed FG rate + `DROPPED/LATE/FAILED` counters.
- **E16 — Night cost chain (agent C).** Night = more visible lights ⇒ (i) light
  raster-classification dispatches (`CS_CalcRasterClassificationListCounts`, the
  wave64 stall-guard pipelines of `101e63b`/`5cb4487`) on the critical per-frame
  compute path; (ii) local shadow map + GI gather miss work (no-rt walk tails,
  E12); (iii) night-only material/light pipeline variants **not in the prewarm
  quad list** (`6a288ae` prewarms only previously-used variants) ⇒ first-use
  compiles during play; (iv) more `Shadow::update` write-watch refreshes +
  heap-feed copies per submission.

## 2. Symptom → hypothesis matrix

| # | User symptom | Leading hypothesis | Evidence | Status |
|---|---|---|---|---|
| 1 | Night lighting wrong / "sun lights" | (i) **E10**: indoor/GI ambient is 0.175 not 0.35 ⇒ half-bright interiors & night; (ii) ambient is a compile-time constant: no sky/sun/time-of-day term at all; (iii) `shadow_lift` 0.45 default (non-RT) washes dark frames (`planes.rs:74-97`) | E10; agent A §1.3, §5E | **fixed v1.6 `d6e10e6`** — field acceptance pending (night/interior brightness) |
| 2 | Night outdoor FPS collapse | (i) first-use compiles of night-only variants during play (E16-iii, 2 workers, unbounded waits E1/E14); (ii) light raster-classification + local-shadow dispatches on the critical compute path (E16-i); (iii) no-rt walk tails where gathers miss most (E12/E16-ii); (iv) FG anchor cap saturates on heavy frames (E15) | E1, E3, E12, E14, E15, E16 | S1 + S2-3 |
| 3 | ms spikes / judder | (i) unbounded pipeline waits (E1); (ii) 64 MiB texheap made on the calling thread mid-burst (`texheap.rs` L114-163); (iii) drain-side sync detile when >256 MiB uploads queue (`texevents.rs` L104-107, L850-911); (iv) trim→re-stream thrash loop | E1; agent B §5d | **S1** + S3 |
| 4 | Daytime texture corruption | (i) E4 null-clamped title descriptor slots past 606,782 (NVIDIA-only); (ii) swizzle-mode shortcut for ttpf textures (`larp-hle/src/modules/xg.rs` L50-68, self-flagged *"Revisit if streamed textures come out scrambled"*); (iii) kept-store name premise: day/night variants sharing a name show the other's bytes | E4; agent B §5a | measure (diag `DEVICE_WRITES`, `LARP_KEPT_CHECK`), then S3 |
| 5 | Object pixelation / mosaic + shimmer | (i) title pool starvation → its own `tex_stream_budget_lower_caps` oscillates caps (wrong `stream_budget` either way); (ii) v1.5 trim drops the **largest** among the 32 oldest kept → most-expensive re-streams, pop-in/mosaic while driving; (iii) min-mip clamp stuck coarse (`apps/larp/src/mips.rs` L399-404, premise `UNLANDED` L831-833); (iv) `tex_lod_scale` 0.25 bias + tiny internal res | E6; agent B §5b | S3 |
| 6 | Daytime shadow flicker (in/out) + open-world light flicker | (i) **E11** neighbor-fill vs cell encoding mismatch (boiling); (ii) **E12** per-frame lane truncation flips + ghost stores; (iii) `LARP_HALF_SHADOW=1` drops odd-frame shadow maps = parity shimmer by design (`draw.rs:503-525`); (iv) NVIDIA 616.xx silently skips the cascade replacement (`shader_replace.rs:710-734`) | E11, E12; agent A §5B/F/G | **S2-2 fixed v1.6 `d6e10e6`**; residual: A/B `LARP_HALF_SHADOW`, NV 616.x fallback; E12 → S2-3 |
| 7 | VRAM monster | (i) Series X default console budgets never capped at runtime (by design, `cardmem.rs` L32-38); (ii) v1.3 reserve holds up to 2 GiB free on ≤12 GiB cards; (iii) place_limit 80 % + 4 GiB mapped windows on big cards; (iv) alias sharing off ≥11 GiB; (v) ultra shadow/GI pools (E6) | E4, E6; agent B §5c | S3 |
| 8 | Crashes (Pascal) | driver null deref via larp RVAs; command-list invalid close | E5 | S4 |

- **E17 — S5 field results (2026-12-09, boat + police + cutscenes).** Wins: cutscene
  characters now lit (v1.6 ambient confirmed on faces, 37 fps title in cutscene);
  texture clarity up on walls/faces/interiors. Remaining: (a) shadow flicker
  coming-and-going on textures/walls/faces/interiors; (b) white-then-black glitch
  speckles on textures, temporal; (c) open-world boat still 12-16 fps title
  (GPU 100 %, 6.1k draws) even at S5 — pixel/overdraw bound on water+foliage;
  (d) ms spikes at ~3 load points (world/scene transitions). F9 rows decoded:
  `ardışık düzen` = perf.pipelines (cumulative made, 4462→4481), `paylaşılan` =
  perf.shared (NON_LOCAL budget, normal).
- **E18 — No shadow "off" in the title.** `QUALITY` choices are
  low/medium/high/ultra only (`larp-game/src/settings.rs:194`); "shadows
  completely off" must be a layer-side knob (S8).
- **E19 — S5+S8 field results; reflections are the next suspect (2026-12-09).**
  Golgesiz run: open-world 13-16 → **23-26 fps** (shadow bypass paid), cutscenes
  clean and lit (v1.6 confirmed on faces). Remaining: white-then-black temporal
  speckle on skin/fur/walls/interiors, texture flicker, water+indoor reflection
  cost; trees/hair resolution complaints. Maintainer hypothesis: reflections
  (water/indoor/character) are the flicker+cost source. Title cannot switch them
  off: `reflection_quality`/`mirror_quality` = QUALITY (low floor), `ssro_sample_count`
  floor 1, `water_reflection_ssr` already off (`settings.rs:531-596`) ⇒ layer-side
  knob needed (S9). Attribution A/B shipped in package:
  `series-s-yansi-test.cmd` (golgesiz baseline + `LARP_LEAVE_OUT` reflection
  family 41d94341,0fa0a1fc,08e50a38,6d7fe774,381ef164,8e5d070d,be59cd59).
- **E20 — v1.8 bisect verdict: USER_ZERO on vertex/mesh stages detaches
  transforms (2026-12-09).** Field bisect v1.7 vs v1.8, same save and mission
  (coffee-shop cutscene + boat mission, 9 screenshots on v1.7): the floating
  black head/hair blobs over water and the washed cutscene frame of the v1.8
  run are **absent on v1.7** (boat/water frames clean) ⇒ v1.8's gate
  (`stage != Cs`) regressed on our mesh-emulation path; v1.9 narrows USER_ZERO
  to `stage == Ps`, the stage #433's stale reads were seen in. Residuals present
  on v1.7 too (pre-existing classes, NOT v1.8's fault): dark speckle on skin
  (forearms), gold sparkle speckle in curly hair, opaque flat spectacle lenses,
  a misplaced whip antenna + a dark quad on the police-car hood (small transform
  offsets — stale per-draw constants in vertex stages suspected; re-adding
  USER_ZERO to Vs is a later strike once their upload side is proven), palm-crown
  alpha hole, hard neon-green shallow band at distant shores. A grey "…verse"
  toast in one shot is a Windows overlay, not the title.
- **E21 — `buffer view: not on an element of its host copy, left null`
  (offset=35696 element=12), once at 14:07:18Z of the v1.7 run.** A draw got a
  null view; candidate for localised missing/corrupt detail. Watch recurrence;
  promote to a strike if it correlates with a speckle site.
- **E22 — streaming submission backlog grows in open-world boat play (v1.7
  run).** `larp_gpu::shadow` memory lines: 14:08:16Z submissions started and not
  finished 6, objects waiting 443 → 14:09:18Z unfinished 15, waiting **2031**.
  Texture/geometry streaming cannot keep up with boat speed at 14-20 fps ⇒
  LOD/alpha pops (palm hole), ped speckle (lowest mips), judder tails (p99
  100-126 ms, longest 318 ms, draw counts 3.6-6.1k/frame). Feeds S1 pacing and
  the preload-thread work; measured baseline before any knob change. Same run:
  cutscenes 22-48 fps, boat 13-24 fps, `dropped without a host pipeline` = 0
  (precompile holds), quad-mask WARN ×16 same hashes (benign), E4 view-heap
  null-slot WARN at start (count=1245184) reconfirmed.
- **E23 — upstream recon: larpcity/larp (v1.1.11, 867 commits) +
  iceboerg00/larp-amd 4.6 (2026-12-09, maintainer's links).** Both grow from our
  CNF base `1c2a608`; **neither runs on Pascal** (larp-amd: "GTX 10 cards …
  not supported: mesh shaders are needed"; larpcity troubleshooting documents
  DXR tier 1.0 → "host ray tracing stays off, so indirectly lit places are
  dark" — our night darkness is upstream's *expected* behaviour, no portable fix
  exists for it; v1.6 ambient stays our mitigation). ⇒ port-only, their binaries
  unusable on Ozan's rig. Findings:
  (a) **S1 externally validated:** upstream's official advice for driving
      hitches is `LARP_PIPELINE_WAIT_MS=8`; larp-amd ships it as a
      "Problems → Pipeline wait → 8 ms" button.
  (b) **Diagnostics knobs already in our tree** (grep-verified): `LARP_D3D12_DRED=1`
      (names the faulting command + address on device removal → S4),
      `LARP_STACKS_AT_KILL=1` + `LARP_TITLE_WATCHDOG=0` (freeze pair),
      `LARP_BYTE_VIEWS=0` / `LARP_SHADER_REPLACE=0` / `LARP_AGILITY=0` (bisect
      trio), `LARP_PIPELINE_CACHE_DIR`. Usable today, zero code.
  (c) **NOT in our tree** (port queue → S10): `drawn-pipelines.txt` hot-PSO
      residency (v1.1.11), `LARP_KEPT_MIPS_MB` (#641/#887), warm-manifest,
      #464 settle() 5-s hitch removal (our `host.rs settle` still blocks),
      v1.1.9 perf bundle (#926 once-per-submission buffer uploads — also the Vs
      root-constant upload-path territory; review before re-adding Vs USER_ZERO),
      larp-amd #906 `LARP_HEAP_FIRST_LANE` (Ps wave32 heap-index scalarization
      for low-VA view-heap page faults #151/#636/#430 → E4 lead), #819 typed
      null UAV (→ E21), live-quads gate #1039 (RDNA4 "rainbow glass/glow" fix;
      adjacent to our quad-mask WARN cluster → spectacle-lens + neon-green band
      A/B), #531 bounded parallel DXC builds.
  (d) **Zero-code field knobs:** package `options.ini` currently
      `stream_budget = default`, `frame_rate = 60`, `resolution = 1280x720`.
      Upstream 8–12 GB advice: `stream_budget = 2500` (stops VRAM-eviction
      hangs + title pool oscillation → E22 backlog, symptom-5 hypothesis);
      `frame_rate = 30` A/B (a 60 pacing target on a 20-25 fps machine).
      Upstream's softer-than-S8 shadow settings:
      `directional_screen_space_shadow_quality=0`, `rt_directional_shadows=low`,
      `shadow_soft_shadows=low`. Pagefile should be "System managed" (larp
      commits ~11 GB).
  (e) **Security:** larp-amd README warns bot accounts post malware `iex`/`irm`
      one-liners in issue comments — never run scripts from issues; real fixes
      ship in releases.
- **E24 — Pascal-ecosystem sweep (2026-12-09, maintainer's ask: "Pascal için
  bir mimari var mı").** Every other Pascal attempt found, and where we stand:
  - **GabrieelDuart/GabeGTA6** (GTX 1060 6 GB fork): 509 title pixel shaders use
    `SV_Barycentrics`/`attributeAtVertex` (Pascal lacks the feature); their
    emulation cut refused pipelines 342→69 and "textures and skins improved".
    **Our tree already has this** (`host.rs:141` caps + `set_host_barycentrics`
    + cache-key bit; `io.rs` computed-barycentrics lowering) — and Ozan's
    v1.7-run logs hold **zero `host pipeline: refused`** lines (only NGX/DLL/
    byteviews informational hits). For scale: a 1080 Ti report on larpcity #703
    had 1,273 graphics PSOs refused; GabeGTA6 runs 1.5-4 fps. **Our mesh-emul
    path is the most complete Pascal implementation in the ecosystem** — no
    binary or repo to adopt, only patterns to steal (below).
  - **Same-crash cross-confirmation (S4):** GabeGTA6 dies with *"a host command
    list did not close (0x80004005)"* after ~15 min and with device-hung
    `0x887A0006` + nvlddmkm TDR 13/153 *while mesh-as-compute indirect draws
    were in flight* — exactly our E5 class (command-list invalid close,
    `nvwgf2umx` RVAs). VIctory issue #3 adds the hang shape: "loop guards on
    nested loops, plus `v_readfirstlane` of values that aren't uniform". S4 is
    an ecosystem-wide Pascal mesh-emul failure class, not a local mistake;
    repro with `LARP_D3D12_DRED=1` (E23-b) to name the command.
  - **Stale-scratch triangle guard (floating-geometry lead):** VIctory PR #1648
    fixed what #961 found in-game: when `max_primitives` > threads, output
    records above the last lane stay **uninitialized** and reused scratch
    serves **stale triangles**; their guard = index words start bit-31-flagged
    (culled) + quiet-NaN `SV_Position` for culled primitives. `mesh_emul.rs`
    has no bit-31/pre-cull marker (grep: zero hits) — audit our output-buffer
    recycling for the same hole → **S11-1** (candidate for the whip-antenna /
    hood-quad / floating-debris class).
  - **Lane-number trap:** Old Wolf v0.2.8 fixed "characters torn to pieces" on
    GTX 10 by making emulated mesh shaders use **the console's lane numbers on
    32-lane cards**; #1648 discussion: `WaveSize(64)` set from the console flag
    makes Pascal refuse the compute PSO at create (pipeline drops with a
    warning). Our zero-refusal log says we don't hit the refusal form; keep the
    lane-numbering form in mind for any residual transform offsets.
  - **Old Wolf (bymsec/victory-rx580) knob/pattern bag:** clouds+fog OFF =
    **+35 % fps** at 1080p (clouds ~29 ms/frame on RX 580) → S11-2 cost A/B;
    half-rate shadow maps **off by default** for character-shadow flicker
    (matches our `LARP_HALF_SHADOW` analysis); **GPU hang guard / crash
    blocklist** (a hang at one spot happens once; the drawn object is skipped
    next launch) → S11-3 pattern for S4 mitigation; boat physics cap 33 ("boats
    jumping or flying at low fps" — Ozan's boat route!); per-view buffer-copy
    pooling (fixed "NVIDIA 3 fps"); indexed mesh draws skipping culled
    primitives (+9 %); 6 GB profile keeps textures 300 MB under the card limit
    (S3 input). Lesson from their v0.3.3→v0.3.4: a slow lighting shader
    blacklisted by "Prepare" = permanently dark rooms — validates our
    `dropped_once` re-wait guard (#335) and warns against skip-lists.
  - **Green-band cross-hit:** GabeGTA6's prison scene shows "a huge green band"
    + black head/neck too — our neon-green shallow band is a known Pascal
    artifact class; theirs improved via barycentric emulation which we already
    have ⇒ ours likely has a different root (stays S9/S6 candidate).
- **E25 — S10-1 port design READY (agent C, 2026-12-09).** Upstream v1.1.8
  **#464** (commit `0423f16`, PR larpcity#464) did not make the 5-s settle
  async — it **deleted** the blocking `settle(WHY_SYNC)` drain before `sweep()`;
  correctness rests on guards **verified present in our tree**: fence-stamped
  `retire`/`bury` (host.rs:1094-1217, FINISHED at :8584/:9870), `let_go_idle`
  refcounts + `IDLE_FRAMES=4` (shadow.rs:1501-1523, stage.rs:140/:2131), drops
  via `larp-reaper` (host.rs:1112-1158). Our only **periodic** settle among 9
  call sites is the sweep branch **host.rs:9357-9369** (`SWEEP_SETTLE_MS=5000`
  gate :4691); at 13-24 fps it lands at percentile ~98.6-99.3 ⇒ matches the E22
  p99 100-126 ms band and the 318 ms spike. Sites 1,2,4-9 are conditional and
  load-bearing (readback sync, stale-merge, card-results ring, value/fence
  semantics, resize, list budget) — untouched. **#497** (commit `1f9b310`):
  our `descriptor.rs:1130-1155` `read_record` is the same unbounded seqlock
  spin; upstream bounds it (32 spins then 1 ms sleep; measured >3 s frames in
  5-s windows 6→0, longest 6103→1288 ms). Plan: commit 1 = #464 port +
  `LARP_SWEEP_SETTLE=1` restore knob + `shadow.rs:1536` → `retire_release`;
  commit 2 = #497 spin bound + upstream regression test `1eca592`; commit 3
  (optional) `draw.rs:3239-3248` stack heap array. rt.rs UAV-barrier part
  skipped (NO:RT, zero benefit). Risks logged: R1 use-after-free (canary =
  new `0x887A0006`/AV in crashes.log), R2 host-RAM retention (watch private
  bytes), R3 reaper drop storms past 64 MiB budget, R4 lost accidental
  backstop under the E22 backlog (watch shadow unfinished/waiting + pair with
  S1), R5 +1 ms wake latency on contended reads. Test per §4: judder-line
  **periodicity check** (baseline outlier windows recur at ~5 s cadence;
  post-port they must not), diag sweep-settle line → 0.00/frame, streaming
  health lines not worse, crashes.log zero new signatures.
  - Other Pascal forks seen, not yet mined: `Lanza17/VIctory-GTX1060-ES`,
    `MixaNesto/victory-mesh-emulation` (compute + ring + indirect),
    `kalinizer/victory-polaris` (32-lane `0x80070057` fix `bd5cd0f`,
    `VICTORY_BIND_CACHE`), `DanShag/deVIant`, `notsoviktoer/VIctory-GTX10-MeshEmu`
    (d3d12.dll proxy, 2-6 fps, dead end; its failed-PSO cache + `TdrDelay=20`
    registry hint are the only takeaways). larpcity **#417** (open): the
    upstream tracker for compute mesh fallback — our fork is ahead of it;
    contribution candidate once the campaign stabilises.
- **E26 — S11-1 audit verdict: PARTIALLY VULNERABLE, one bounded stale-index
  hole (agent B, 2026-12-09).** Emul dispatches write into a process-wide ring
  (vertex/index/args/counters slices per draw; args+counters zeroed per epoch,
  vertex+index **never cleared** by design). Index count = args word 0,
  accumulated atomically by wave-compacted appends, so trailing stale records
  are unreachable **except on slice index-capacity overflow**: the leader's
  `atomicUMin(args[0], max_indices)` clamp (`lower.rs:14509-14525`) makes the
  draw promise `max_indices` words while lanes with `end_i > max_indices` skip
  writes (`:14538-14544`) ⇒ gap `[W, max_indices)` (< 96 words ≈ **≤31 stale
  triangles**, wave32) is drawn with the current PSO, deterministically every
  frame while the condition holds. Triggers: indirect dispatch whose real GPU
  group count exceeds the `LARP_MESH_EMUL_INDIRECT_GROUPS` default 512/record
  assumption, or a direct dispatch clamped by the ring budget. The #1648
  born-culled guard exists **only in the native-mesh path** (`lower.rs:6250-6303`,
  exact rationale comment); emul returns before it (`:6248`). No quiet-NaN
  defence: unpack VS forwards unconditionally (`mesh_vs.rs:135-176`).
  **Artifact correlation:** dark quad on police-car hood = best match (small
  coherent stable stale cluster); floating debris over water = plausible
  (indirect crowd/foliage groups > 512); whip antenna = **unlikely** here
  (stays E20's stale-Vs-constants/#433 suspicion). **Zero-code field A/B:**
  `series-s-deney-ring.cmd` (`LARP_MESH_EMUL_INDIRECT_GROUPS=4096`, in the
  launch.ps1 whitelist) — hood-quad/debris vanishing confirms the diagnosis
  without a build. **Patch sketch (queued, shader-side ~15 lines,
  `lower.rs:14498-14565`):** move the append cursor to counters dword 1,
  publish true written end via `atomicMax(args[0], …)` rounded to a multiple
  of 3, delete the UMin clamp ⇒ count can never exceed writes; optional
  belt-and-braces = zero the index buffer in `record_epoch_reset`
  (`mesh_emul.rs:329-344`, 16/32 MiB VRAM copy per epoch, only if field A/B
  can't confirm). Residual notes: two concurrently-recorded lists start
  cursors at 0 (safe only under same-queue serialization, flush points
  `list.rs:158-164,471-478,574-581`); first-epoch overflow reads
  never-initialized memory; multi-export vertex writes collapse onto slot
  `flat` (`lower.rs:14301`); non-overlapping per-primitive PS inputs
  zero-filled (`mesh_vs.rs:97-108,165-176`).
- **E27 — v2.0 first field night: menu clean, world-entry crash repro captured
  (2026-12-09).** Precompile with v2.0: 103,163 pipelines in 253 s (407/s) —
  18,612 compiled / 84,535 cached (v1.9-era blobs valid for v2.0, translation
  unchanged ⇒ no scope churn). Menu on v2.0+S1: **60 fps, p99 17.2-17.7 ms,
  longest 79.3 ms**, VRAM 1.6/8.8/10.1 GB; S1 boot lines confirmed in the field
  (`workers=2 while_held=12`, `wait_ms=8 from="default"`). World entry at
  22:31:02 TR: mesh-emul ring alloc (160 MB) → 22:31:07.5 WARN
  `indirect execution: dropped` stride=12 and stride=20 (`list.rs`) →
  22:31:07.7 **ERROR `a host command list did not close (0x80004005)`** = the
  E5/S4 class, sequence now reproducible (~2 min from launch, first world
  entry); matches E24's ecosystem cross-checks (GabeGTA6 hang with mesh-as-
  compute indirects in flight; larp-amd #630 close-failure at world entry).
  crashes.log stack sits in title-dll frames (+0x11fb80…+0x2215eca). Not a v2.0
  regression proof: v1.9 was never world-tested; the Dec-6 crashes.log entry
  (0x80070057) predates v1.6 ⇒ intermittent pre-existing class. **S4 repro
  protocol ready:** `series-s-deney-dred.cmd` (`LARP_D3D12_DRED=1` +
  `LARP_STACKS_AT_KILL=1`, both added to the launch.ps1 whitelist) — DRED names
  the invalid command next crash; if it reproduces, A/B `larp-v19.exe` vs v20
  isolates any S1 contribution (one variable per run). Log quirk noted:
  `play.log.err` was absent after the crash (run B's existed at 22:20) — err
  telemetry can be lost on hard exits; copy `play.log` immediately after any
  crash and treat crashes.log as the survivor. Quad-mask WARNs during
  precompile = the known-benign class over the full variant sweep.
- **E28 — world-entry crash is DETERMINISTIC tonight; dropped-indirect lead
  (2026-12-09).** Second repro 22:37 via `series-s-deney-dred.cmd`: identical
  sequence (mesh ring alloc 160 MB → audio first-commands → WARN
  `indirect execution: dropped` stride=12 `args=[[10, 0, 2810996399, 32763]]
  max=1` and stride=20 → ERROR close-fail 0x80004005, 0.2 s later). Two
  identical repros = a trap at first world entry, not intermittent bad luck.
  **Lead:** the dropped indirect signatures leave their argument buffers
  unfilled; a later `ExecuteIndirect` reading garbage counts (2810996399 ≈
  0xA7…​) is the invalid command the driver refuses at close. Family: E26's
  indirect-group assumptions / mesh-emul silent drops. Fix direction (S4):
  record dropped indirects with zeroed counts or emulate the two signatures,
  never leave an arg buffer unwritten. **DRED did not arm in this run** (no
  `device-removed data on` line at device create despite the whitelist + cmd
  env): verify env propagation with a one-line probe tomorrow, then re-run
  deney-dred for the faulting-command name. Menu before the crash: 59-61 fps,
  p99 25.3 ms — v2.0+S1 health reconfirmed up to the trap.
- **E29 — DRED was armed after all; the crash is a Close-failure DRED never
  reports; debug-layer run flooded by warnings, errors-only knob built
  (2026-12-10, ~01:00 TR).** Corrections and new facts: (1) E28's "DRED did
  not arm" was WRONG — an ANSI-escape artifact hid the line; `play.log` of
  the 22:36 run holds `device-removed data on (LARP_D3D12_DRED)` at device
  create. DRED was on, but this crash class is a CPU-side
  `ID3D12GraphicsCommandList::Close` failure (0x80004005), not a device
  removal, so DRED produces nothing for it (`removal_data` only runs on
  removal); E28's env-propagation probe is moot. (2) The right tool is the
  debug layer: `fail()` (host.rs:1815) prints its first ERROR, and
  `d3d12SDKLayers.dll` exists on the rig; `LARP_D3D12_DEBUG` added to the
  launch.ps1 whitelist, `series-s-deney-debug.cmd` made. (3) The 01:0x run
  reproduced the crash in ~1 min after loading (sooner than before — the
  layer slows recording) and the layer logged ONLY warnings: ~4k lines of
  deprecated-`CheckFeatureSupport` spam plus **11× `DispatchMesh: The current
  Pipeline State ('[mesh …] [mesh-emul-draw]') is a Mesh Shader Pipeline
  State. DispatchMesh() calls with a Vertex Shader set will do nothing`
  (id=951, severity=2)**, then the Close-fail ERROR with NO layer error in
  the queue ⇒ the message queue overflowed and the runtime's close error was
  dropped before `log_messages` read it (no storage filter, no raised limit
  in `create()`, host.rs:2044). (4) **Fix built (commit `f275d6c`):**
  `LARP_D3D12_DEBUG_ERRORS` adds a storage filter denying WARNING/INFO/
  MESSAGE severities (ERROR+CORRUPTION survive) and raises the message
  count limit to 64k; docs updated; check+tests+build EXIT=0; package exe
  SHA `12802E3F…`, EXE_MATCH=True, kept as `larp-v201.exe`; whitelist +=
  the knob; deney-debug.cmd sets it. (5) **Side lead (own strike, do not
  mix):** the DispatchMesh warnings expose `draw.rs:5344-5394` — when
  `quad_pipeline(p)` returns a variant whose `mesh_emul` is none, a mesh
  dispatch falls through to a REAL `DispatchMesh` on a Pascal host (does
  nothing); those 11 draws are lost geometry. Also all recording calls
  swallow their HRESULTs, so any invalid record surfaces only at Close.
  Next: run `series-s-deney-debug.cmd` (v201) → the queue now keeps only
  errors → the first `D3D12 debug layer:` ERROR names the invalid command.
- **E30 — THE WORLD OPENED (2026-12-10, 01:45 TR); S4 fix verified in the
  field; new symptom class logged as S12.** v2.1 (`ca7c83f`): first world
  entry in campaign history, no close failure; fps ramp 0.5 → 25 → 49,
  1.3-4.5k draws/frame, `dropped per frame: 0 without a host pipeline`,
  GPU 95-100 %, URAM 6.0-6.3/8.8/10.1 GB; intro cutscene reached (Lucia
  dialogue). Log archived `play-2026-12-10-world-open.log`. Visuals (4
  screenshots): geometry positions correct (trees, hair cards, head), but
  surfaces are smooth untextured gradients, alpha-tested foliage/hair draw
  as solid silhouettes, some draws absent (Lucia's body) — the signature of
  position inputs fine with UV+normal inputs reading constant. Counters:
  `buffer view … left null` ×1 (E21 family, not systemic), no vertex/input
  warnings, streamed textures resident 2.4-2.5 GB yet `placed textures kept
  12` constant (semantics to verify). S1 pacing holds in the world (38-49
  fps at 720p). Hypotheses and strike plan under **S12**; night-shift
  audits: code paths (input_buffers / mesh_vs attribute layout / sampler
  binding / texheap placed-count) + upstream Pascal visual-state recon.
  **Recon verdict (agent, same night):** our state is NOT stock upstream's
  Pascal limit (that is ~1,330 PSO refusals `0x80070057` → black world; our
  world-open log has ZERO refusals, `created_without_blob=0`) and NOT the
  known-good fork state either (cicicitroen/pascal-gtx10 and
  cgz12345/larp-nomesh-patch users see TEXTURED Pascal worlds at 15-30 fps);
  it matches the documented intermediate mesh-emulation stage: geometry
  right, per-vertex attributes (UV/normal) lost or mis-semantic'd between
  the compute mesh stage and the unpack VS. Published fix path: port
  larp-nomesh-patch `fe96bba` + `263f263` (mesh vertex/primitive semantic
  matching, integer attribute loading, native interpolation) + `6613dbe`
  (no-barycentrics `Eval::Weights` flat-UV collapse) + xroneyaa `2baecb0`
  (barycentrics copy corner 0); hunks live in `larp-shader/src/emit/lower.rs`
  (no_barycentrics fallback, `Eval::Weights`, interp modes),
  `emit/mesh_emu.rs` (`find_mesh_output` semantic match) and the caps
  wiring. Cumulative patch archived at
  `CNF-Larp\refs\larp-nomesh-compat-main.patch` (458 KB). Side findings:
  #2062/`a086408` auto-lowers stream budget under 10 GiB (explicit
  `stream_budget` dodges it); settings.ini (title's Series-S save) holds
  `tex_lod_scale_*=0.25`, `imposter/tree_quality=low` — a zero-code A/B
  cluster for the blurry half of the symptom; `frame_generation=2x`
  (fsr) on Pascal is a smear suspect. The code-audit agent was cut by the
  rig's shutdown; re-run or fold into the port strike in the morning.
- **E31 — S12 root cause found and struck the same night (2026-12-10,
  ~03:00 TR): view-heap truncation at 606,782; v2.2 `21324a6`.** The code
  audit (agent) verdicts: (a) vertex-input/byteviews UNLIKELY (mesh-emul
  draws bind no IA; the one null-view warn is the documented fed-heap
  case); (b) mesh-emul stride RULED OUT (writer/reader share one layout;
  correct positions prove alignment) but no semantic-name matching exists
  in our tree (the nomesh `find_mesh_output` fix is absent); (c)
  descriptor/sampler **LIKELY primary**: samplers fine, but the world-open
  log carries `host view heap: title slots past 606782 read a null slot
  count=1245184 end=606782` — the title's 1.245M-slot heap against a 1M
  shader-visible cap (NVIDIA refused the 2M probe), minus our SINGLES
  128k + STAGED 256k; every title slot past 606,782 reads the null slot,
  which zeroes the world's texture views while menus (low slots) stay
  fine — one mechanism for flat gradients, solid silhouette foliage and
  absent draws; (d) texheap `placed textures kept 12` RULED OUT (counts
  only placed views without objects; streamed textures live in texevents,
  12 is normal). Secondary mechanism kept open: `barycentrics=false` makes
  `Eval::Weights` non-p0 channels constant 0 and `SV_Barycentrics` 1/3
  (pull-model attributes per-primitive constant) — the nomesh port
  (S12-2) addresses it if v2.2 alone leaves shading flat. **Strike S12-1
  (v2.2 `21324a6`):** capped hosts quarter the regions (SINGLES_CAPPED
  32k, STAGED_CAPPED 64k, chosen once in `probe_view_limit`), title_end
  606,782 → ~901,694; fallbacks: staged views at single slots, exhausted
  single runs drop with a once-warn; descriptor/host.rs +40/-8; check +
  diag-check EXIT=0, tests 61/61, build EXIT=0, package SHA `A7137F6E…`
  (EXE_MATCH), kept as `larp-v22.exe`. **Morning protocol:** the view
  title limit is baked into translated shaders ⇒ blob scope turns over ⇒
  `precompile.cmd` FIRST (~20-25 min full sweep expected), then
  `series-s.cmd` world run: textures present? if present but blurry → the
  Series-S lod cluster A/B (settings.ini `tex_lod_scale_*=0.25`); if
  shading still flat → S12-2 nomesh port; watch for `dynamic descriptor
  slots: no free run` (quartered singles exhausted) and staged-fallback
  counts. **Standing order (Ozan, 03:20 TR): old cache scopes are NEVER
  deleted — they are the rollback pair of the v17-v21 exes, doubly so after
  the v2.2 scope turnover. Morning checklist lives beside the launchers:
  `CNF-Larp\SABAH-PROTOKOLU.md` (precompile first, series-s run, verdict
  tree, rollback path).**
- **E35 — two-agent consensus (2026-12-10, ~16:30 TR): S12's primary root
  cause is shader-side interpolation/attribute loss, NOT view-heap
  truncation.** Agent 1 (full-chain audit): barycentrics=false degrade
  LIKELY primary — `lower.rs:3959-3961` SV_Barycentrics constant 1/3,
  `12607-12611` Eval::Weights p0-only, per-vertex fetch off → per-primitive
  constant UV/color = flat gradients, solid silhouettes, smooth heads;
  menus (classic VS/PS) untouched; invisible to any CPU-side census.
  Truncation DOWNGRADED: neither field log carries "a title slot past its
  end, not made" → device writes and table reads stay under 606,782; and a
  null SRV reads (0,0,0,0) → the world would be BLACK, not flat-colored.
  Second candidate: streamed mips held at coarse levels (washed look;
  `texevents.rs:1628-1651`, `texlevels.rs:43-56`). Agent 2 (fix path): same
  signature matched to mesh-emul attribute loss (`lower.rs:14292-94` drops
  per-primitive exports; `mesh_vs.rs:97-108` zero-fills prims, `84-95`
  guesses interps; no semantic matching) plus the barycentrics collapse;
  plan S0 diag run → S1 barycentrics port (~40 lines; patch hunks 2baecb0
  corner-0 + 6613dbe native-interp) + S2 semantic matching (patch
  `find_mesh_output` + prim-ring, `OutputSource::Prim`) bundled under env
  toggles with ONE precompile; S3 view-heap compaction only if S0 shows
  truncation active (vkd3d-proton Forza PR #3033: the 1M cap is universal,
  two-heap rebase impossible → remap/LRU compaction is the only
  architectural path). **v2.2 beat-black explained and closed (S12-5):**
  32 indirect executions dropped per frame at the cutscene moment
  (`draw.rs:7140-7147` silent drop) after the quartered SINGLES/STAGED
  starved list resources; HUD/subtitles survive as direct draws. Decisive
  field test: diagnostics build (default filter `info,larp=debug`) world
  run, grep `placed texture views draws read as null`, `texture views
  stages bound lacking levels`, `title slots device calls wrote` — both
  censuses ~0 with highest < 606782 ⇒ interpolation collapse confirmed.
  Strikes re-ordered: S12-2 promoted to primary (S12-2a barycentrics port,
  S12-2b semantic matching), S12-4 conditional on S0, S12-5 closed.
- **E36 — S1 landed (v2.4-S1 `d30d488`, S12-2a) + community intel (2026-12-10
  evening TR).** Port applied from the archived nomesh patch: emit gains
  `set_no_barycentrics`/`no_barycentrics` (+`LARP_NO_BARYCENTRICS` force),
  host wiring follows the cap before first translation, lower.rs gates
  (`avoids_barycentrics`/`native_interp`, `LARP_NOMESH_INTERP` default on)
  route attribute reads to the rasterizer's own interpolation with the
  corner-0 copy, integer elements flat; shader_cache keys on the three
  switches. check + diag-check EXIT=0, tests exit 0; 4 files +123/-6.
  Community (Discord, user is the public maintainer "spoffer" of Vice
  Pascal): Zineu's GTX 1070 report ("models black/no colors or textures")
  is S12 in the wild — the bundle is its fix; LOStSOPHIA's streamable
  (today 16:45 TR, GTX 1080, fsr ultra + fg x2) shows a TEXTURED Pascal
  world under a build labelled **"Larp (shader heap) 2026.12.10
  09.37.51"** — field proof the heap-addressing side can alone restore
  textures (silent bindless clamp past title_end stays invisible to the
  CPU census: an S0 design gap, noted); the "619654" cross-ref was an
  accidental paste, withdrawn. Backlog: HDD streaming and
  1050Ti-8GB asks = S15 candidates after textures. S2 (semantic matching,
  option A: non-indexed ExecuteIndirect + primitive ring) in flight from
  the port agent; package + single precompile after its commit.
- **E37 — LOStSOPHIA field feedback (2026-12-10 ~19:50 TR): "everything
  flawless with the series-s-open until the crash on the first Cal mission,
  NVIDIA driver hung".** `series-s-open.cmd` in our package is the open-world
  perf preset (LARP_LEAVE_OUT foliage-off 34 mesh programs, half shadow,
  texture 1 level down, FG 2x, PRELOAD_THREADS=2), not an open-world jump —
  so their textured run used this preset on an as-yet-unidentified build
  (619654 cross-ref open). Their crash = the known in-field family: in-game
  pipeline-compile spike (TDR; the very reason PRELOAD_THREADS=2 exists) or
  the tile-mapping cross-queue race (debug-layer id=1047, `sparse.rs`
  update / `host.tiles_send` waits compute but not copy flights) — first
  field sighting; promoted to a logged strike candidate (S16) pending their
  crash log/offset. Note for verification runs: texture verdicts on
  `series-s.cmd` (foliage present), perf runs on `series-s-open.cmd`.
- **E38 — VICTORY: v2.4 field-verified, THE WORLD IS TEXTURED (2026-12-10
  ~20:40 TR).** Field run on `19421d8` after the 793 s precompile (17,393
  new blobs = the semantic scope; 90,582 reused from old scopes — the
  never-delete standing order paid for the speed): foliage with leaf
  detail, ocean with foam and reflections, cloud banks, jungle islands,
  hair cards with curls, the once-black "Just Like Paradise" cutscene now
  over a textured sky. Log verdict: `unpack vertex shader: refused` = 0,
  `pipelines: every queued one is made, made=103165`, zero ERRORs, only
  known WARN classes — and `title slots past 606782` STILL present while
  textures render: **truncation confirmed inactive; the two-agent
  consensus (interpolation/semantic loss as the S12 root) validated in
  the field.** S12 CLOSED; S13 (cinematic black) CLOSED (it was the same
  interpolation root plus v2.2's indirect drops). Residuals, new strikes:
  **S17** character bodies missing — floating hair/head shells and dark
  blob artifacts in foliage/water scenes (draws healthy at 2.5-5.7k/frame,
  refusals 0 → suspect the semantic plan's handling of skinning/blend
  integer attributes or prim-sourced position in body programs; audit
  agent dispatched); **S18** residual washed/blur beats on some cutscene
  moments (mip-coarse candidate from E35, `texlevels` census pending).
  Perf in band: 21-47 fps at 720p. Log archived
  `logs\play-2026-12-10-v24-textured.log`. Community: Zineu's report is
  answered by this build; "Fixed" post ready with evidence once S17 lands.
- **E39 — S17 root cause found (audit agent): the min(declared, threads)
  clamp eats bodies.** Semantic path writes vertex records at `record[flat]`
  and culls every primitive referencing `idx >= written_verts`
  (lower.rs:14538, 14677-14689); body meshlets declare more vertices than
  the program's thread count (skinning typical: 64 threads / 128+ verts) →
  most prims culled → whole body vanishes, while small meshlets (hair
  cards, the dog NPC) fit in threads and survive — exactly the field
  pattern (floating heads, walking dog). Dark blobs = multi-pass export
  overwrite / programs ignoring SetMeshOutputCounts leaving live garbage
  words (lower.rs:6263-6267 skips GS_ALLOC_REQ; foliage/water dynamic
  meshlets). Ruled out with line proof: integer/skinning attrs (MS reads
  raw buffer, S1 touches PS only), position row-alias (refusals=0), ring
  capacity (stride=group_bytes consistent, sentinel on overflow). Fix
  strike S17: multi-pass export in the semantic CS (passes over
  ceil(max/threads) for verts and prims, idx-based record addresses,
  pre-cull over max_primitives, args 3*max_primitives), toggle
  LARP_MESH_MULTIPASS default ON + shader_cache hash bit; draft hunks in
  flight from the port agent. USER PRIORITY (Ozan, same night): characters
  and world objects flawless first; vp-launcher polish deferred.
- **E40 — STANDING ORDER REVOKED BY USER + cache purged (2026-12-10 ~22:00 TR).**
  Ozan: "eski cache sil knk pc yer açılsın" — the 03:20 never-delete order is
  revoked by its owner for disk space. Consequence accepted and logged: the
  v17-v22 rollback pair loses its precompiled scopes; those exes will
  re-translate on demand (~25 min first launch) instead of rolling back
  instantly. `cache\pipelines\*` removed (all scopes, including the stale
  entries that served v2.4 translations under v2.5/v2.5.1 — the cache
  paradox dies with them: the next precompile translates everything anew
  with multi-pass ON). `series-s.cmd` reverted to the default cache path.
  Cache forensics note for the ledger: `larp-pipeline::cache::CacheKey` =
  blake3(converter.id + version + input[build|wave32|diag|rules|container]);
  the observed all-hit precompiles under changed builds remain unexplained
  by that formula (suspect: the precompile progress counters and the
  blobs-windows scope dir belong to the pipeline-blob layer, while shader
  translations live in content-addressed hex dirs that were never
  mtime-checked); with the purge the question is moot for the field.
  Next: full fresh precompile, then the S17 field verdict run. Precompile first, as the protocol
  demanded: 103,163 pipelines in 1557 s, 75,658 compiled (scope turnover, as
  predicted). In the field v2.2's heap line landed exactly
  (`title slots past 901694 read a null slot count=1245184 end=901694`),
  zero ERRORs, zero dropped draws, regions never exhausted; yet the
  prologue/mission cinematics rendered BLACK (HUD + subtitles over black)
  where v2.1 at the same beat renders washed but visible (bisect via new
  `series-s-v21.cmd`, launch.ps1 gained `-Exe`). A later beat renders black
  on v2.1 too ("Oh fuck! You gotta let me out") → the black is BEAT-
  DEPENDENT on both builds (cinematic assets whose views sit past title_end
  read null), and v2.2 additionally blacked beats v2.1 renders: mechanism
  open (stage region, layout math, fallbacks audited clean; no warn fired),
  queued as S12-5 instrumented diag run before any re-land of the
  quartering. **v2.3 = revert `2a9b9c1` + release build `AA164ED1…`
  (EXE_MATCH; hash differs from v21's `A29800E3…` = build nondeterminism,
  code identical): limits back to 606,782/999,999 ⇒ v2.1's blob scope is
  valid ⇒ NO precompile for v2.3.** v22 exe and its scope stay on disk
  (standing order).
- **E41 — v1.3 FIELD VERDICT: GOOD; the model regression is bisected into
  today's S1/S2 window (2026-12-10 ~22:45 TR).** User ran
  `series-s-v13.cmd` (bin\larp-v13.exe, tag v1.3, SHA 7C5BE50D): FULL
  models AND textures — prologue cutscene with both officers fully
  textured (2445 draws/frame), station interior with six textured peds
  (2740 draws/frame), F9 census healthy (streaming textures 2.5 GB,
  geometry 860 MB, mesh emul ring 160 MB, pipelines 69280); the first-run
  on-the-fly translation queue drained ~50k entries per 40 s
  (79967→29320), zero ERROR/panic lines. Evidence archived
  `logs\play-2026-12-10-v13-good.log`. Bisect anchors now solid: v1.3
  GOOD (models+textures) → v2.1 models present, untextured → v2.4/v2.5/
  v2.5.1 textures restored but models MISSING ⇒ the model breaker lies
  strictly inside today's S1 (d30d488) / S2 (19421d8) window (v2.2/v2.3
  were revert+packaging, code = v2.1). Next single-run discriminator,
  NO new build: `bin\larp-v24s1.exe` (built 20:01:52, between d30d488 and
  19421d8 = v2.1 code + S1 only) via new `series-s-v24s1.cmd`. Reading
  the 2x2: models present + textures present ⇒ S1 alone carries both
  wins, S2 is pure damage → revert S2; models present + flat ⇒ S2 broke
  models but owns the texture win → fix inside S2 (export/cull path),
  keep semantic matching; models missing + textures present ⇒ S1 broke
  models and owns textures → fix inside S1; models missing + flat ⇒
  both halves implicated, escalate to per-toggle runs on v2.5.1
  (LARP_MESH_SEMANTIC=0 / LARP_NOMESH_INTERP=0). v24s1's blob scope is
  empty post-purge → expect ONE on-the-fly queue screen (~1-2 min),
  same as v1.3's first launch; do not close it.
- **E42 — nointerp verdict: S1 off STILL missing on the semantic path; the
  two-bug picture (2026-12-10 ~23:55 TR).** `series-s-nointerp.cmd`
  (v2.5.1 + LARP_NOMESH_INTERP=0, S2+multipass ON): boot queue 78,330 =
  a fresh toggle scope (the toggle DID turn), drained ~4.5 min; 0 ERROR,
  0 WARN beyond the known heap/null lines; the coffee-shop sunset beat
  still shows the floating-head silhouette (1449 draws/frame, 241 ms
  spike at cutscene entry). Combined matrix: v2.1 legacy/S1-off =
  PRESENT; v24s1 legacy/S1-on = MISSING ⇒ S1 breaks the legacy path;
  nointerp semantic/S1-off = MISSING and v2.4+ semantic/S1-on = MISSING
  ⇒ the semantic path drops bodies independently of S1 (S17's multipass
  did NOT close it). Two separate bugs, not one. Next control run
  `series-s-legacy.cmd` (both toggles 0 on v2.5.1 = v2.1 behaviour on
  today's code): models present ⇒ the S2 commit's legacy-side refactor
  (draw.rs dual dispatch, host.rs unpack-VS build) is innocent and this
  env pair is tonight's playable-character config while the semantic
  body-drop gets fixed for textures+models; models missing ⇒ that
  refactor breaks legacy even with the gate off. Mechanism hunt in
  code: multipass cull bound/args in the semantic CS; S1's legacy-side
  damage via PS-side discard/alpha fed by mis-interpolated integer
  elements (the bitcast fallback returns the corner-0 copy for EVERY k,
  and integer elements go flat under native interp).
- **E43 — S19: the missing-models root cause is a 3-line UNGATED hunk of S1
  (2026-12-11 ~00:20 TR).** The owner's intuition ("sorun çok basit bir
  yerde") confirmed by code reading while the log-forensics subagent
  (deepseek-v4.1-flash) swept the archives: lower.rs:2528-2530
  `if s.pixel && avoids_barycentrics() { s.inputs.retain(|e| e.kind != 28); }`.
  On Pascal `avoids_barycentrics()` is always true (host.rs wires
  no_barycentrics from the cap; no env toggle can clear it), so EVERY
  build since S1 shifted the POSITION of every later input in `s.inputs`
  for pixel programs whose console signature carries barycentrics, while
  the mesh-emul export plans kept the pre-retain order (legacy: row/col
  guessed from the console signature; semantic: ring slots written by
  the CS). Body programs (pull-model interpolation ⇒ barycentrics in the
  signature) read misaligned attributes and vanish; barycentric-free
  programs (world surfaces, hair cards) stay aligned — exactly the field
  pattern: floating heads over a textured world (E38), every toggle run
  still missing (no toggle gates the retain), v1.3/v2.1 good (no retain
  there). Fix S19: revert the retain — the fold path and the native-interp
  path never READ kind-28 elements, and v2.1 proved the unread
  declaration harmless on this host. v2.6 PROVEN: check EXIT=0, tests 15/15, build EXIT=0, package SHA DD288D11 (EXE_MATCH), old exe kept as larp-v251.exe; precompile next (scope turns), field run series-s.cmd. Log-forensics subagent (deepseek-v4.1-flash)
  corroborates: after ANSI-stripping (the SGR codes sit INSIDE words, so
  naive greps read 0), the shader-replace hash set is identical 86/86 in
  GOOD and BAD (folder/replacements eliminated); view-heap 606782,
  dstorage, settings, capabilities identical; the ONLY BAD-only signature
  is `indirect execution: dropped` x3 at world entry (play.log L210-212,
  v24 L215-217, v251 L277-279; v13-good has ZERO) — consistent with the
  retain misalignment feeding pipeline-signature mismatches downstream.
  v2.6 acceptance line: those drops return to 0, like v1.3.
- **E44 — v2.6.1: the converter version bump we nearly forgot (2026-12-11
  ~00:40 TR).** The first v2.6 precompile returned `0 compiled, 83101
  cached`: the pipeline-blob key (converter id + version + game-side
  inputs) never turned for the S19 retain-revert, so the field run would
  have replayed v2.5.1's buggy blobs and produced a FALSE NEGATIVE
  verdict (the v2.5→v2.5.1 paradox, E40/d8b3bff, same lever). v2.6.1
  rotates converter version 3→4 (shader_cache.rs), build EXIT=0, package
  SHA E99B16F8 (EXE_MATCH), commit 4cef079, kept larp-v26.exe; second
  precompile in flight and MUST show compiled>0 (~83k, ~20-25 min)
  before the field run on series-s.cmd. Owner stands by for the GO call.
- **E45 — THE PARADOX DISSOLVES: compiled/cached was the PSO-blob counter,
  never the DXIL freshness (2026-12-11 ~01:00 TR).** Three precompiles
  (v2.6, v2.6.1, v2.6.1+fresh dir) all said `0 compiled, 83101 cached`,
  yet 75,681 NEW hex entries appeared under cache\shaders: shader_cache.rs
  build() hashes the translator's SOURCES (larp_shader::sources() +
  include_str!(shader_cache.rs)) plus every LARP_ switch a translation
  reads, so the content-addressed translation layer rotates on every code
  change and every toggle — correctly. The `compiled/cached` progress
  counts the pipeline PSO-blob layer (game-side state only, rightly
  stable), and blobs reference DXIL from the hex layer at load, so blob
  hits never serve stale code. Corollaries: E40's purge and v2.5.1's
  2→3 bump were theatre (harmless); tonight's toggle runs WERE valid at
  the DXIL level (switches are in the build key); v2.5's multipass DID
  reach the field; the v2.6 fix is ALREADY in the hex layer (75k fresh
  translations). LARP_PIPELINE_CACHE_DIR=pipelines-v26 wrote 0 files
  (precompile path ignores it) — moot. **GO issued on plain
  series-s.cmd**: translations cached, PSO blobs cached, zero queue
  expected; acceptance = bodies present + dropped indirect 0 + textures
  kept.
- **E46 — S19 FALSIFIED in the field; honest correction (2026-12-11
  ~01:15 TR).** v2.6.1 ran on series-s.cmd (boot queue 50,785, world
  3217/2557/4347 draws, 0 ERROR) and the 3 `indirect execution: dropped`
  (stride 12/20/16) are STILL present — but cross-checking the subagent's
  own table reveals the same 3 drops also fired on v2.1's first world
  opening (models PRESENT that night): the drops are a mesh-emul signature
  event, orthogonal to model loss, so E43's acceptance line "drops→0" was
  the wrong oracle and the retain revert did NOT restore bodies. Correct
  anchors restated: v1.3 = models+textures both good; v2.1 = models
  present/flat WITH the same 3 drops; v2.4/v2.5.1/v2.6.1 = models missing.
  Body loss therefore lives in S1(d30d488)/S2(19421d8) but NOT in the
  retain. Next: one clean anchor run on v2.1 TODAY (series-s-v21.cmd) to
  rule environment in/out; then a clean-worktree S1-only build (the 20:01
  v24s1 exe may have carried partial S2 WIP, invalidating it as a clean
  S1 probe). v1.3 remains the playable fallback meanwhile.
- **E47 — bisect lands on the v1.4..v1.8 window; #433 (v1.8) prime suspect
  (2026-12-11 ~00:45 TR).** Owner ran the rollback exes side by side on ONE
  session/environment: **v1.3 = bodies present** (officers by the car, full
  textured), **v1.8 = bodies absent** (floating hair blob over water — the
  exact symptom v1.9's message describes for #433's all-graphics-stages
  form), **v2.1 = bodies absent**. So the model regression entered in
  `v1.3..v1.8`, NOT today's S1/S2 — my whole S19 push was the wrong window
  (the "v2.1 had models last night" anchor was the moving baseline, now
  discarded). Window commits: v1.4 (NaN guard + LARP_SHADER_LOOP_LIMIT
  live), v1.5 (size-aware kept-texture trim), v1.6 (ambient 0.35f + elem2
  mask), v1.7 (LARP_NO_SHADOWS, toggle OFF by default), v1.8 (#433
  USER_ZERO). #433 adds a host-zero dword to every user-data ROW read on
  NVIDIA graphics stages (defeats driver stale-cache); v1.9 narrowed it to
  pixel-only, yet v2.1 (has v1.9) is still body-less ⇒ either the
  pixel-stage +zero still breaks the mesh-emul body PS, or a later commit
  re-broke it. Two decisive runs bracket it: **v1.7** (pre-#433; bodies
  present ⇒ #433 is the sole culprit in the window; absent ⇒ the GI/ambient
  v1.4-1.6 changes are) and **v1.9** (pixel-only #433; bodies present ⇒
  v1.9 fixed it and v2.0/v2.1 re-broke it; absent ⇒ #433 itself is guilty
  even narrowed). Exes ready: larp-v17, larp-v18, larp-v19, larp-v21.
- **E48 — v1.7 PRESENT: #433 (v1.8) is the single culprit commit
  (2026-12-11 ~01:00 TR).** Owner ran `series-s-v17.cmd`: FULL bodies +
  textures (three officers by the cruiser, the interior crowd with torsos
  and arms) — identical to v1.3. So the window collapses to exactly
  **v1.7 (good) → v1.8 (bad)**, and v1.8's only geometry-touching change is
  the #433 USER_ZERO port. Mechanism read: `draw.rs:2915 host_word` returns
  `0` for `USER_ZERO`, so `row + zero == row` numerically — the ONLY effect
  is making the row address data-dependent (defeat driver constant-fold).
  That is harmless for normal programs, but the mesh-emulation path builds
  its OWN root signature / binds `mesh_emul_bind`; if the post-#433 pixel
  program now expects a USER_ZERO root slot the mesh-emul pipeline never
  provides, the body PS binds short → reads garbage → bodies vanish. v1.9
  stopped the VS/mesh stages from requesting it but LEFT the pixel stage
  requesting it, and v2.1 (has v1.9) is still body-less ⇒ the pixel-stage
  #433 is the offender on the emulated path. DECISIVE FIX DIRECTION: gate
  `user_zero_wanted` to also require `!host_emulates_mesh()` (our Pascal
  case emulates mesh; #433's benefit was for native mesh-shader pixel
  programs we do not have). Confirm with the v1.9 run (pixel-only): if v1.9
  is ALSO body-less, the gate is the fix; then rebuild v2.7 and field-test.
- **E49 — v2.7-legacy FALSIFIES the two-killer model; body-killer #2 is a
  refactor, not a toggle (2026-12-11 ~02:00 TR).** `series-s-v27legacy.cmd`
  (v2.7 + #433 off + LARP_NOMESH_INTERP=0 + LARP_MESH_SEMANTIC=0) at the
  officers opening beat: **only hair + trees, no bodies** (owner's words).
  So disabling #433 AND both S1/S2 does NOT reproduce v1.7 ⇒ a THIRD,
  toggle-independent body-killer lives in the v1.7→v2.7 code that the
  toggles do not gate: the suspects are **v2.1's draw.rs dispatch-drop**
  (ca7c83f, "dispatch drops while its pipeline is made") and **v2.4's
  draw.rs/pipeline-host refactor** (19421d8: dual dispatch + unpack-VS
  built at pipeline creation — present even with LARP_MESH_SEMANTIC=0, so
  the legacy indexed path was refactored too). v2.0 (pacing), v2.5
  (multipass, off when semantic off), v2.6 (retain removed) and v2.7
  (#433 off) are exonerated by construction. DECISION: stop blind bisect
  for tonight; the only proven-good playable builds are **v1.7 / v1.3**
  (bodies + textures, field-verified) — hand those to the owner. Tomorrow:
  instrument an OBJECTIVE oracle (log per-program mesh-emul export/drop
  counts, or a DRED frame capture) so the body-killer is found by numbers,
  not screenshots (the agent cannot view images; the water/sunset beat is
  an S18 washed beat and was a bad oracle all night).
- **E50 — census FALSIFIES dispatch-drop; the killer is shader-side, not a
  drop (2026-12-11 ~08:20 TR).** v2.8-census (commit `7f88954`, SHA
  `843DEE18`) added always-on (release) counters for the three mesh-dispatch
  drop classes + a 5 s `mesh-drop census: A= B= C= drawn= dropped_pipelines=`
  line. Owner ran `series-s-v27legacy.cmd` at the officers beat. Readings:
  **A=0→310→322 (world-entry spike then PLATEAU), B=0, C=0, drawn
  18k→133k→457k (growing).** So mesh-emul dispatches RUN (run_mesh_emul
  true, nothing refused) and the draw count climbs — yet no bodies on screen.
  Class C is structurally impossible on an emulated-mesh host
  (`host.rs:625-651`: every mesh pipeline on an `emulates_mesh` host goes
  through `build_mesh_emul_pipeline`; `mesh=true, mesh_emul=None` is built
  only on the native path). The only permanent drop class is A
  (`make.rs:175-187` caches creation-`None` forever, no retry) — but A
  plateaus, so even A is not it. VERDICT: draws submit but produce no
  visible geometry ⇒ the body-killer lives in the SHADER EXPORT / signature,
  not the dispatch path. Dispatch-drop (v2.1 S4) is exonerated as the body
  cause (it stays for the world-door crash).
- **E51 — fulllegacy (EVERY toggle off) still body-less ⇒ toggle-independent
  killer confirmed (2026-12-11 ~09:00 TR).** `series-s-fulllegacy.cmd` =
  v2.8-census + #433 off (code) + LARP_NOMESH_INTERP=0 (S1) +
  LARP_MESH_SEMANTIC=0 (S2) + LARP_MESH_MULTIPASS=0 = v1.7's exact toggle
  behaviour. Result at the officers beat: **still only hair + trees, no
  bodies.** So the killer is in the ALWAYS-ON v1.7→HEAD code the toggles do
  not gate. Combined with E50 (draws run, no geometry) this points at an
  always-on shader-translation difference, not S1/S2/multipass/#433.
- **E52 — v2.9: subagent byte-diff names the killer = MY OWN S19
  retain-revert (2026-12-11 ~10:30 TR).** A qwen4-max#high subagent ran the
  v1.7↔HEAD byte-diff of the mesh-emul data path (`draw.rs`, `mesh_emul.rs`,
  `host.rs`, `lower.rs`) and proved the LEGACY path is byte-identical
  (`mesh_emul.rs` unchanged; `draw.rs` legacy `alloc_direct`+indexed
  ExecuteIndirect identical; CS legacy prologue/record-offset/cull identical;
  `mesh_vs::build` pass-through VS identical; USER_ZERO gated; the new
  `in_range` guard is visibility-neutral). The ONE always-on difference left:
  **S19 (v2.6, `919d91e`) removed v1.7's `s.inputs.retain(|e| e.kind != 28)`
  guard.** Mechanism: the body pixel shader carries **SV_Barycentrics
  (kind 28)** in its signature; the pass-through VS (`mesh_vs.rs:58`) never
  writes it and Pascal has no hardware path, so re-declaring kind-28 made
  body-PS draws submit but produce no visible geometry → the floating-heads +
  textured-world + no-bodies pattern, with EVERY toggle off (toggle-
  independent, matching E51). Barycentrics-free programs (world, hair) don't
  declare it and draw fine. S19's "misaligned attributes" theory was FALSE
  (rows are explicit `e.row`; dropping kind-28 shifts no other register — and
  v1.7 retained and was GOOD). FIX: restored the guard at
  `lower.rs:2550-2552`. Semantic unpack-VS (`build_output_plan`) already
  skips kind-28, so the S2 texture win is preserved. S4 crash-fix untouched.
  Commit `8efd873`, SHA `9A589BA7` (EXE_MATCH), packaged to `bin\larp.exe`
  (old census exe kept as `larp-v28census.exe`). Precompile: **compiled=3,
  cached=83119, EXIT=0** (translator-source change rotated the content-
  addressed hex layer ⇒ the 3 body programs re-translated; the
  `compiled/cached` PSO-blob layer is orthogonal). PENDING final field
  verification: owner runs `series-s.cmd` (DEFAULT toggles = S1+S2+multipass
  ON, since the fix is toggle-independent) at the officers beat — expect
  bodies + textures TOGETHER (the original goal). If bodies-only/missing,
  next oracle = program-per-export counters or DRED.
- **E53 — v2.10: the real body-killer = #433's read-side half, a constant
  collision in host_word (2026-12-11 ~14:30 TR).** A deepseek-v4.1-flash
  subagent found it, owner-verified by reading: `USER_ZERO = 0x10a` (#433,
  v1.8, `shader.rs:201`) and `USER_MESH_MAX_VERTS = 0x10A` (the mesh-emul
  ring slice capacity, `shader.rs:213`, present since v1.7) are the SAME
  code. `draw.rs host_word` tested `kind == USER_ZERO` BEFORE the
  `USER_MESH_MAX_VERTS` branch, so the mesh-emul COMPUTE shader asking for
  its slice capacity got 0: every group computed cap=0, claimed nothing,
  every vertex/index export was culled, and the ExecuteIndirect args stayed
  IndexCount/VertexCount=0 — the draw submitted and was counted (census
  `drawn` grows, B=C=0, no refusal warn) but rasterized nothing. This
  explains EVERY measurement: entered exactly at v1.8 (the day-1 bisect
  boundary v1.7 good / v1.8 bad), toggle-independent (fulllegacy bad),
  translation-clean (host_word is runtime: no 'Barycentrics' in any of the
  18931 cache blobs; v2.9's legacy translation byte-identical to v2.8's,
  legacy precompile compiled 0), and the cache forensics (semantic mesh
  translations read root word `Other(0x10A)`). S20 (v2.7) had gated only
  #433's TRANSLATION half (`user_zero_wanted`); the READ half stayed open in
  every build since v1.8. FIX (`draw.rs:2974`): `if kind == USER_ZERO &&
  !compute { return 0; }` — compute falls through to the max_verts branch;
  pixel keeps #433's zero (#433 was pixel-only by design, `lower.rs`
  `user_zero_wanted`). S4 crash-fix, the v2.9 retain and all translations
  untouched; `draw.rs` is not in the translation cache key
  (`shader_cache::build` hashes larp-shader sources only) ⇒ NO precompile
  needed. Commit `v2.10`, SHA `624FDCEC` (EXE_MATCH), previous exe kept as
  `larp-v29.exe`. E52's kind-28 theory DEMOTED: the retain guard matches
  v1.7 and is harmless, but was not the killer (v2.9 field run: translation
  clean, bodies still absent). PENDING field verification: `series-s.cmd`
  (default toggles) at the officers beat — bodies + textures together
  expected; `series-s-fulllegacy.cmd` should now show bodies too (the bug
  was toggle-independent).
- **E54 — v2.10 FIELD-VERIFIED: the four-day body-killer is dead; legacy =
  clean playable modern build, default toggles = new-infra body-path
  artifacts (new strike S21) (2026-12-11 ~15:30 TR).** Owner ran v2.10 (SHA
  `624FDCEC`) twice at the officers/coffee-shop beats. (a) `series-s.cmd`
  (default toggles): bodies drew for the first time since v1.7 — torsos,
  arms, heads — but surfaces corrupted: checker/triangle mosaic over
  clothing and the cruiser, needle triangles through the crowd, magenta
  patches, harsh bloom. Read: those are NEW-INFRA body-path bugs (S2
  semantic unpack / S1 native-interp / multipass) that were masked for four
  days because body draws exported nothing and could not corrupt what they
  never drew. (b) `series-s-fulllegacy.cmd`: CLEAN — three officers by the
  cruiser with uniforms, badges and patches, the suspect in a hoodie,
  readable VICE-DADE POLICE lettering, chain-link fence, warm sunset light;
  coffee-shop interior with the officer's badge/watch/patch, the pink polo
  with name tag and glasses, framed photos, the Spanish corkboard poster,
  wood panelling; 21-25 fps, 2270-3291 draws/frame, overlay shows mesh emul
  ring 160 MB (emulation live). VERDICT: the E53 constant-collision fix IS
  the body-killer fix (field-confirmed); **v2.10-legacy is the playable
  modern build** (v1.7 picture quality + census + every retained fix).
  NEW STRIKE **S21**: default-toggle (new-infra) body-path artifacts —
  scope the semantic unpack-VS attribute/texture feed and the index/vertex
  base for body programs; legacy path unaffected (byte-identical to v1.7 by
  E52's diff). Backlog order: S21, then S18 washed beats, S16, S14, S15,
  launcher polish. Community: owner cleared to post the evidence pack
  (screenshots + this ledger); the fix stays local (no push, standing order).
- **E55 — post-mortem recorded (2026-12-11).** `docs/post-mortem-body-loss.md`
  (Turkish, owner-facing) closes the incident as a PROCESS account: mistakes
  ranked by cost (distrusting the day-1 bisect boundary v1.7→v1.8; half-fixing
  #433 at S20 — translation side gated, read side left; no constant-table
  collision scan for 0x10A; wrong-theory swings S19/S12/S17/dispatch-drop/
  multipass; bad oracles — sunset beat and screenshot-only verdicts; cache
  theatre E40/v2.5.1; "translation byte-identical ≡ behaviour identical"
  confusion; over-promising GOs; adopting the unverified E52 subagent
  narrative), what worked (same-session bisect, rollback-exe and launcher
  discipline, playable fallback always in pocket, census/blob-forensics/
  precompile-count oracles, the ledger, no-push + exe backups, minimal fix),
  the ideal route (boundary → boundary diff → grep every use of the new
  constant → host_word branch order → one-line fix ≈ 1 day, 2-3 runs), and
  the adopted rules (bisect boundary = crime scene; no mechanism no fix, no
  oracle no GO; oracle hierarchy; grep every use of a gated constant; never
  remove an unknown-purpose guard; read the cache key before blaming cache;
  new root constant ⇒ collision scan; agent claims are not narrative until
  field-verified). Pointer only; the doc is the note.
- **E56 — S21 audit (deepseek-v4.1-flash, owner-verified by reading): 6 of 7
  hypotheses REFUTED with file:line + cache evidence; the surviving mechanism
  = the semantic output plan's silent row-alias/Zero attribute misfeed,
  consumed only under native-interp (2026-12-11 ~14:00 UTC).** REFUTED: H1
  9-bit index overflow (the prologue refuses threads>128 / maxv>256 /
  maxp>256, `lower.rs:6340`; 0 of the semantic cache blobs have maxv>256;
  the CS never stores edge-flagged words, `lower.rs:14915-14935` ⇒ the CS
  0x3FF vs VS 0x1FF mask asymmetry is real but inert); H2 stale index words
  (the per-pass pre-cull guarded stores cover every written_prims slot,
  `lower.rs:6466-6500`; per-draw counter slots `mesh_emul.rs:180-191`; the
  epoch reset zeroes args+counters, `mesh_emul.rs:309-377`); H3 claim-order
  permutation (slices are self-contained; args adds exactly 3*written_prims
  per successful claim, `lower.rs:6419-6428` ⇒ the triangle union is
  order-invariant; noted as a fragility invariant to test); H4 interp
  mapping (the PS's interpolation comes from the PS's own PSV0, not the
  unpack VS's; the mapping `mesh_vs.rs:611-619` is correct; the from_prim
  branch is inert: prim_dwords=0 in all 2451 semantic MS cache records); H6
  dword-offset asymmetry (the retain filters only s.inputs,
  `lower.rs:2550-2552`; layout, metadata and the exports all walk the same
  s.outputs enumeration); H7 multipass slot math (every semantic MS in the
  cache: threads=maxv=maxp=128 ⇒ cnt*threads+flat==flat, fold≡materialize);
  EK group_base plumbing (USER_GROUP_BASE is never injected into the mesh
  CS; the slice base is the same slice.vertex_gpu for the CS UAV and the VS
  SRV, `draw.rs:5273-5298`; units agree: claim dwords << 2). CONFIRMED as a
  real code path (H5): find_mesh_output's kind-0 row fallback ignores the
  semantic NAME and feeds any output sharing the row (`mesh_vs.rs:735-740`);
  an unmatched input falls to OutputSource::Zero silently (`mesh_vs.rs:600`).
  Cache forensics: PS inputs include NORMAL#0/1/2 and POSITION#0/1 names
  that appear in NONE of the 2451 semantic mesh outputs ⇒ a real MS+PS
  pairing that hits this feeds the PS another attribute (e.g. TEXCOORD) as
  its normal ⇒ per-triangle shading mosaic + magenta families; visible only
  under LARP_NOMESH_INTERP=1 (with interp=0 the reads fold to constants,
  `lower.rs:12844-12893`), which is exactly why legacy is clean. Needle
  triangles UNEXPLAINED by this (positions are numerically identical to
  legacy) — classed as alpha-tested card artifacts or a separate strike;
  UNCLEAR. NO FIX APPLIED (correct per the adopted rules): no proven
  in-use misfed pairing yet; the candidate fixes (drop the row fallback /
  prefer Zero) could break legitimate name-mismatched pairings; any
  mesh_vs.rs edit rotates the translation key. NEXT ORACLE (no field run):
  plan-feed census instrumentation at pipeline creation — the semantic-only
  arm `pipeline/host.rs:1255-1269`, out-of-band stats, VS bytes must stay
  identical — then a LOCAL precompile over all 83122 real pairings reads the
  per-pipeline semantic/row-alias/zero counts from the log; compiled-0 on
  both keys afterwards = the translation-neutrality certificate (the
  texture-safety proof). Only after the census: a targeted fix, then AT
  MOST ONE field run (series-s.cmd, officers beat). Owner verified the
  agent's load-bearing claims by reading lower.rs:6340, host.rs:1251-1269,
  lower.rs:12844-12893, mesh_vs.rs:711-741.
- **E57 — plan-feed census run: H5 REFUTED by the log oracle; the
  instrumentation proven translation-neutral (compiled 0 on both keys)
  (2026-12-11 ~14:26 UTC).** The census build (SHA `8365B77E`; deployed as
  `bin\larp-census.exe`, `bin\larp.exe` stays v2.10 `624FDCEC`) ran the
  precompile twice locally. Default key: `plan-feed census: pipelines=24437
  misfed=0 row_alias=0 zero=0` — across ALL 24437 real semantic mesh-emul
  MS+PS pairings not one input is fed by a register alias or by Zero: the
  silent fallback of `build_output_plan` never fires in this title (the
  NORMAL/POSITION PS inputs of the cache forensics never pair with a
  mesh-emul draw). H5 is DEAD as the artifact cause (the code path is real
  but unused here). Both keys: `0 compiled, 83122 cached` ⇒ the
  instrumentation changed no translation and no blob (the neutrality
  certificate = the texture-safety proof); runs took 172-183 s. The first
  attempt failed instantly (EXIT=1): the precompile needs `shader-replace\`
  and the Agility DLLs BESIDE the exe — fixed by running the census exe from
  `bin\`. Next, two tracks: (a) an S1 native-interp deep audit by the same
  deepseek session (eval_channel/Eval classes, find_input renumbering after
  the retain filter, Interp::Vertex modes in the unpack plan vs legacy
  build, needle-triangle taxonomy, an A/B prediction table); (b) the field
  isolation, scopes precompiled and launchers written:
  `series-s-isolateA.cmd` (SEM=1, INTERP=0, MULT=0) and
  `series-s-isolateB.cmd` (SEM=0, INTERP=1, MULT=0), both running
  `larp-census.exe` (the scopes were precompiled under that build's key).
  The C run (multipass isolation) is deliberately dropped: every one of the
  2451 semantic MS cache records has threads=maxv=maxp=128 ⇒
  fold≡materialize (H7 inert).
- **E58 — A/B isolation runs: both show the close-up speckle family; the
  mid-distance mosaic/magenta family is absent in BOTH ⇒ it is tied to
  MULTIPASS; the close-up speckles are likely settings/upscaler noise, not a
  scheme bug (new strike S22) (2026-12-11 ~15:00 TR).** Owner ran
  `series-s-isolateA` (SEM=1,INTERP=0,MULT=0) and `series-s-isolateB`
  (SEM=0,INTERP=1,MULT=0) on `larp-census.exe` through the officers,
  coffee-shop and office beats. A: 16-43 fps with in-game compile stutter
  (overlay `derleniyor 1 şimdi`); B: 25-44 fps, smoother (owner's feel
  agrees). Both: black speckle dots on skin/cloth at close zoom (pink shirt,
  orange-jumpsuit face), hair-card needles at silhouettes, red/cyan fringing
  on high-contrast edges; B also showed two needle spikes from a glove.
  NEITHER shows the E54-default mid-distance checkerboard/magenta family.
  Reading: (i) the mid-distance family needs MULTIPASS — the only toggle
  absent from both A and B but present in default ⇒ M4 (the multipass
  cnt/export path, `lower.rs:6436-6450`, `14640-14749`) PROMOTED; the
  isolating run is D (SEM=0,INTERP=0,MULT=1); (ii) the close-up speckle
  family appears in both schemes ⇒ toggle-independent ⇒ most likely the
  title settings + upscale chain (settings.ini as logged: 1280x720, FSR
  balanced + sharpening 0.3, frame generation 2x, ped_max_texture_quality
  low, lod/tex_lod scales 0.25, hair budget low) = cosmetic noise at close
  zoom, candidate strike S22, NOT a translation regression; the E54 legacy
  'clean' verdict stands for its mid-distance framing. B-run play.log:
  census B=0 C=0 drawn growing; one `buffer view: not on an element of its
  host copy, left null` warn (descriptor, once per kind — watched); RT walk
  warns (known family); no refusals. Note: launch.ps1 rewrites play.log per
  launch, so the A-run log was overwritten by B — future paired runs should
  copy the log between launches. Release decision (owner): package NOW with
  legacy as the default entry (A/B/default launchers as experimental) plus a
  recommended-settings note (ped textures medium, tex_lod 1.0, sharpening
  0.15 — softens family (i), zero code risk); owner tests the package to
  their own standard, distribution after their green light; D run + the M4
  fix ship as fast-follow v2.11.1.
- **E59 — the 1080p experiment is reverted; night playability and screen
  textures opened as strike S23; input lag read as frame-generation + fps
  (2026-12-11 ~16:10 TR).** Owner ran 1080p + borderless: 19-28 fps at
  5.6-7.1k draws/frame, %1 lows 6-11 fps (177-494 ms spikes), VRAM at the
  ceiling (7.1-7.2 of 8.4 GB), surfaces rendering FLAT (walls/floor/fridge
  without their textures, a TV screen black/corrupted at the trailer beat),
  severe input lag and physical discomfort (headache, nausea). Read: 1080p
  exceeds the 11 GB card's streaming budget (texture starvation renders
  albedo-flat surfaces and broken screen textures) and magnifies the
  title's low-LOD settings (tex_lod_scale 0.25, ped textures low); frame
  generation 2x over ~20 real fps doubles perceived latency and generates
  the nausea artifacts. Relief, settings-only, zero code: options.ini
  resolution back to 1280x720 (done, owner's live install); frame
  generation OFF via the F10 menu (owner); a LOD/ped-quality raise deferred
  as an optional experiment at 720p. Night: on the non-RT host the
  environment is nearly invisible without light sources — the RT GI/
  reflection fallbacks return misses; NEW STRIKE **S23** (night lighting +
  emissive/screen textures on non-RT hosts), no settings fix known,
  interim guidance daytime/headlight play; v2.11.x candidate. Input lag is
  NOT a separate strike: FG off + 720p fps recovery addresses it. Owner
  pointed at two community references to mine for S23/streaming ideas:
  github.com/skuza-oss/vodka and portwatch-vi.xyz. Vodka review (GPL-3.0
  larp fork, RTX-ONLY — Pascal excluded as a runtime, so no exe swap):
  portable candidates for later strikes, NONE applied tonight — OceanDrive
  (async depth/shadow/quad-mask PSO compilation, Series S TAAU upscaler
  fallback, NVIDIA shader-heap profile), Gimzzy v3 (audio-crackling pack,
  DXCache working-set trimmer, leak/settle-hitch cures), MiniXS (striped
  dirty tracking, spin-sleep, MMCSS Games boost), Darner post-process
  toggles (depth_of_field/vignette/aim_vignette/dark_edges/heat_haze —
  candidate relief for the owner's discomfort complaint), VI-Ultrawide;
  MFG-Unlocker is RTX-only, not applicable. Vodka credits this fork family
  (gamingwithhomie/larp) among its sources. portwatch-vi.xyz = community
  tracker/leaderboard (Lab scores builds at 1440p-to-4K without frame
  generation): a candidate channel for the release announcement, not a
  code resource. Release gate unchanged: the owner's green light after a
  relief run.
- **E60 — owner's "native / on-card / Pascal-correct" directive, reframed
  honestly into a measured backlog (2026-12-11 ~16:30 TR).** Owner: stop the
  CPU-​GPU chatter, keep everything resident in the card, make textures
  Pascal-appropriate, "run native, not translated." Honest reframe: literal
  native execution of a Series mesh-shader + RT build on Pascal is
  physically impossible (no SM 6.6 / mesh / RT hardware) — translation +
  emulation IS the bridge — but the real goals are adopted as a tracked
  backlog: (a) translation OFF the hot path (warm cache, no in-run
  compiles; the "chatter" = the %1 low 177-494 ms spikes and the preparing
  ms of play.log); (b) full on-card residency (the flat-albedo textures of
  the 1080p run read as the title's stream pool starving against the VRAM
  ceiling, 7.1/8.4 GB); (c) Pascal-correct translated output. New strikes,
  in order, each with its own oracle, after the release: **S24** Pascal
  shader output — port meshexact/interphigh/f16native-style passes
  (vodka/upstream; f16 + interpolation correctness; oracle = precompile
  compiled counts + fps); **S25** cut CPU-​GPU chatter — async
  depth/shadow/quad-mask PSO compilation + Series S TAAU upscaler fallback
  (OceanDrive-style; oracle = in-run "derleniyor N" count, %1 low);
  **S26** total on-card residency — DXCache working-set trimmer + leak and
  settle-hitch cures (Gimzzy) + a stream_budget / heap placement knob
  (oracle = VRAM row, shared column, streaming pop-in); **S27** comfort —
  Darner post-process toggles (vignette/dark_edges/aim_vignette/heat_haze)
  as headache/nausea relief candidates (primary fix remains fps + FG off).
  NO code changes tonight; release gate unchanged (owner's relief-run green
  light); zero promises until measured.
- **E61 — owner priority: playability above fidelity; per-complaint triage;
  a settings-only night lever found (2026-12-11 ~15:53 TR).** Owner: "even
  PS3-look is acceptable if it aims, explores and drives; this form is
  torture." ADOPTED as the guiding priority: stable playable frames beat
  fidelity; fidelity is secondary to aim/steer/explore. Complaints triaged:
  (a) late streamed texture load; (b) mosaic/glitched and corrupted
  textures; (c) "the game still runs as if made for RT cards — our
  weakness." Reading: (b) is the EXPERIMENTAL/default-toggle artifact
  family — the stable path (`series-s-fulllegacy`, legacy toggles) at 720p
  is E54-clean and has none of it ⇒ the immediate playable configuration is
  stable + 720p + frame generation off; (a) is the title stream pool
  starving against the VRAM ceiling (the 1080p run: 7.1/8.4 GB) — 720p
  relieves it, and a stream_budget knob is the S26-first-half follow-up;
  (c) is architectural — the Series renderer is RT-centric and the no-rt
  stubs return misses ⇒ dark nights and missing reflections; the biggest
  gap (S23 and beyond). With the PS3-grade acceptance, the cheap fix is
  exposure/ambient lifts rather than faking RT. Settings-only lever for
  tonight: the title's own exposure/brightness (settings.ini exposure=0.0;
  raise it in-game F10) lifts night visibility with zero code. Backlog
  order after the release gate changes to: S23 (night usefulness), S26
  first half (stream/VRAM knob), then S24/S25/S27. Playable recommendation
  until then: stable + 720p + FG off (+ exposure up for night). No code
  tonight.
- **E62 — isolateB as the owner's current best-feeling config; daytime
  verified playable (2026-12-11 ~15:46 TR).** Owner re-ran
  `series-s-isolateB` (SEM=0, INTERP=1, MULT=0, larp-census.exe) at 720p and
  reports it "biraz daha iyi"; their session was in-game DAYTIME. Log
  reading (play.log 12:45-12:46 UTC): steady 22-25 fps, preparing 2.9-3.2
  ms, GPU 0-2.0 ms, census A≈1142 B=0 C=0, drawn=153M growing, no refusals,
  no plan-feed lines; one 10.7 fps / 93.9 ms hitch on the last logged frame
  (scene-enter compile); the `indirect execution: dropped (stride 12/16/20)`
  warnings are the known-family said-once-per-signature entries, already
  ruled unrelated. Reading: isolateB = legacy scheme + native interp only,
  and it is the owner's current best-feeling configuration — candidate for
  the package's PLAYABLE default entry; `series-s-fulllegacy` remains the
  safe fallback (no native interp, no close-zoom speckle-family
  susceptibility). Daytime is clean and playable; the night-only visibility
  issue stays S23 (the title's exposure-up is the settings-only
  workaround). DECISION PENDING from the owner: package default entry =
  isolateB-flavored launcher vs fulllegacy.
- **E63 — FULL-OWNER MANDATE (owner stepped out, walking): "make textures
  load fast and make the infrastructure ~80% Pascal-suitable, you have full
  authority" (2026-12-11 ~16:00 TR).** Owner delegated this session's work
  explicitly: faster texture streaming + a Pascal-appropriate baseline
  (their phrasing: "yüzde yüz değil ama yüzde 80"). Acceptance contract set
  by the owner themselves: playability beats fidelity (E61), the release
  gate stays (their relief run green light), the legacy/safety certificate
  must survive any change (compiled-0 on both keys + cargo tests + local
  precompile as the oracles), no push, WAR-ROOM untouched-by-agents.
  Executed while the owner walks; no field runs, no new user test needed
  until they return (then: one relief run = their green light). Work is
  limited to what the LOCAL oracles can vouch for (build + tests + both-key
  precompile); any change that cannot be proven locally is deferred to a
  strike, not shipped blind.
- **E64 — first Pascal-80% lever landed (owner walking, full-authority E63):
  the texture-event upload arena is now `LARP_TEXTURE_UPLOAD_MB`-sized
  (default 32 MiB = byte-identical unless set) (2026-12-11 ~16:20 TR).**
  Mechanism found by reading (not guesswork): `texevents.rs` `ARENA` was a
  fixed `32 << 20` (line 110); `Queue::cut` (line ~1058) recreates the whole
  arena as a NEW upload buffer whenever a cut overflows it — a driver call +
  lock each time — which under heavy streaming (7k-draw beats) turns into
  upload-buffer churn and is a direct "textures load late" pressure point.
  Change: `arena_mib()` reads `LARP_TEXTURE_UPLOAD_MB` once (clamp 8..512),
  `arena_bytes()` feeds `make_upload` and `cut`; default 32 keeps today's
  behaviour exactly. `larp-gpu`-only change ⇒ OUTSIDE the translation cache
  key ⇒ no precompile needed; verified: cargo check EXIT=0, cargo test
  16/16, build SHA `7F365588`, deployed as `bin\larp-pascal.exe` (new file;
  `larp.exe` 624FDCEC and `larp-census.exe` 8365B77E untouched, zip backup
  made). `launch.ps1` $keep whitelist extended with `LARP_TEXTURE_UPLOAD_MB`
  (live CNF + pkg-v211). Test vehicle: `series-s-pascal.cmd` = isolateB
  toggles (SEM=0 INTERP=1 MULT=0, the owner's best-feeling config) + 128 MiB
  arena + borderless on `larp-pascal.exe`. Oracle on the owner's relief run:
  texture pop-in and the `texture events per frame` / drain window at the
  same beat vs `series-s-isolateB`, plus fps. GTX_EDITION.md documents it
  (E63 contract: only what local oracles can vouch for; this is a single
  knob, tuned after the owner compares).
- **E65 — the 3.5 s mono-frame stall is fixed behind
  `LARP_PIPELINE_RETRY_WAIT_MS` (default OFF = legacy); C4 traced to
  VRAM-pressure auto texture-drop at 1080p (2026-12-11 ~17:50 TR).**
  deepseek-v4.1-flash found it; owner verified by reading
  `pipeline/make.rs:344-483` + `play.log:201/244-245`. Mechanism: a
  non-lasting graphics pipeline that missed the 8 ms budget is waited for
  IN FULL at its next ask (`dropped_once` → `waits_for_all` → `wait_for`),
  and `wait_for` compiles it ON THE TITLE THREAD when no worker took it; one
  driver compile is ≤2.1 s ⇒ a single first-seen variant (not in the
  precompile list, `created_without_blob=0` proves the list was complete)
  held one frame for 3533 ms while the same window's median was 16.6 ms
  (`0.0 ms on the GPU` ⇒ CPU-side wait, not fence/GPU). Fix: gate
  `LARP_PIPELINE_RETRY_WAIT_MS` caps that later wait PER FRAME (shared
  `RETRY_SPENT`, not per-pipeline, so a thick frame waits ≤cap in total) and
  drops the draw, leaving the compile to the workers; `lasting` (compute +
  bake) keeps the unbounded wait; unset/0 ⇒ byte-identical legacy. Build
  `58DA2FC3` as `larp-perf.exe` (NOT in bin); cargo test larp-shader 16/16 +
  larp-gpu 61/61; protected exes untouched; git status showed only
  make.rs. Other findings (no code): GPU-bound outdoors CONFIRMED (p95−median
  ≈6 %, CPU prep 3-5 ms) so CPU↔GPU sync is NOT the bottleneck; the
  `retire` queue accumulation 73→2371 objects (host.rs:1094-1205) is the
  second VRAM suspect (not fixed, needs A/B); C4 flat textures at 1080p =
  cardmem auto `ask_texture_drop`=1 under VRAM pressure (`streamed textures
  1 levels below the title's choice`), free at 720p; C1/C5 = shadow acne +
  `directional_shadow_quality=low` (layer has skip knobs only, no bias);
  C2 = the no-rt GI clean-miss ambient 0.35f vs the intended 0.175f
  (WAR-ROOM :1472, gate-less shader constant ⇒ not touched); C3 =
  reflection/screen-probe stub miss falling to the title's 1.0 specular.
  Test: add `set LARP_PIPELINE_RETRY_WAIT_MS=32` to the pascal launcher;
  expect longest/99th to fall from ~3500/2930 ms to ≤~300 ms with a couple of
  pop-in draws at world entry, median unchanged.
- **E66 — larp-nomesh-patch mined; stall-fix exe deployed; whitelist bug
  caught; free win found in our OWN log (2026-12-11 ~18:10 TR).**
  (a) Deployment: `bin\larp-pascal.exe` is now `58DA2FC3` (arena knob +
  stall fix; 7F365588 lives in the zip backup); `LARP_PIPELINE_RETRY_WAIT_MS`
  was MISSING from launch.ps1 $keep (only `LARP_PIPELINE_WAIT_MS` was there)
  — added to live + pkg-v211, else the launcher would have swallowed the env
  and the stall fix would never have been tested (same trap as the fullscreen
  story). `series-s-pascal.cmd` now truly tests retry=32.
  (b) Free win from our own play.log: the layer's advisor line says
  `Yönetici PowerShell'de bir kez düzeltin: larp.exe nv-profile --mb 2048`
  (extra.rs:236-262) — the NVIDIA driver shader-cache heap is small by
  default and raising it to 2 GB cuts shader stutter; owner never ran it.
  One-time admin command, zero code risk.
  (c) https://github.com/cgz12345/larp-nomesh-patch (GPL-3.0, AI-built,
  base f2d29fe, full patched source tree in repo) — portable levers we
  LACK (grep: no RT_MISS/SKIP_SHADOW_MESH/AMBIENT_FLOOR/AMBIENT_SPECULAR/
  DSP_REVERB in our crates; we DO have nv-profile from upstream):
  1. `LARP_SKIP_SHADOW_MESH=far` — cascade-selective shadow-mesh skip
     (keep near cascades 0-1, skip far 2+): -40.7 % of square depth-only
     shadow draws, V100 measured 16-20→19-25 FPS native. Our knobs are
     all-or-nothing (LARP_NO_SHADOWS / LARP_HALF_SHADOW). Direct GPU-bound
     outdoors lever + C5 partial. TOP strike candidate.
  2. `LARP_RT_MISS` (credited to cicicitroen/pascal-gtx10) — lower
     ray-query sites as clean misses without DXR: eliminates 61 `0x80070057`
     pipeline refusals and uninitialized-VRAM blue/white/rainbow specks.
     Our play.log has ZERO 0x80070057 refusals (the 4 `refus*` hits are
     benign: DLSS NGX, rpcrt4 policy, byteviews text) ⇒ our no-rt
     replacement-shader path likely already covers this; LOWEST priority,
     verify-only (C3 white speck probably has another source).
  3. `LARP_AMBIENT_FLOOR` (0.15 cap, scene-adaptive `room_luma*0.25`,
     min 0.01) + `LARP_AMBIENT_SPECULAR` (SSR fallback after CS_RayMiss)
     — gated version of exactly our C2 problem (gate-less 0.35f constant,
     WAR-ROOM:1472). Their ambient.rs is the blueprint for a gated port.
  4. v0.6.2 memory-lifecycle safeguards — bounded retire/release of idle
     buffer heaps under VRAM/commit pressure, 256 cache-only pipeline+shader
     entries trimmed per pass when commit headroom <6 GiB, pending-retirement
     counters in logs. Maps onto our retire-queue 73→2371 suspect (E65).
  5. Smaller: `LARP_STREAM_PAUSE_RESERVE` (bounded 256 MiB prestream
     reserve), `LARP_DSP_REVERB=0` (bypass heavy CPU reverb), DittoSR
     alternative upscaler/FG (S22 artifact family is FSR+sharpening-driven),
     `LARP_KEEP_GRAPHICS_PIPELINES` / warm-manifest (our retain path is
     frozen — read-only comparison only).
  Decision: these are STRIKES S28-S31 for the deepseek port lane (clone
  their repo read-only, port gate-by-gate behind env knobs, legacy frozen,
  local oracles vouch); nothing copied blind. Order: SKIP_SHADOW_MESH (biggest
  ms win, isolated in draw path) → AMBIENT_FLOOR/SPECULAR (C2/night S23) →
  memory-lifecycle (1080p VRAM ceiling) → RT_MISS (verify-only, lowest).
- **E67 — S28 landed: `LARP_SKIP_SHADOW_MESH` cascade-selective shadow-mesh
  skip ported from larp-nomesh-patch (owner-approved "mucize"), build
  `1018F89C` deployed as `bin\larp-pascal.exe` (2026-12-11 ~18:40 TR).**
  Ported by deepseek-v4.1-flash (adapted, not blind-copied: their base
  f2d29fe differs), owner-verified by reading every load-bearing hunk:
  `draw.rs:5304-5388 skip_shadow_mesh` (policy OnceLock; KeepAll returns
  false at :5321 = legacy byte-identical, single getenv side effect),
  `:565-610 ShadowMeshPolicy::parse` (dictionary identical to reference:
  unset/0/off→KeepAll, 1/all→SkipAll, far/smart→KeepNear(2), keep=N,
  keep=0→SkipAll, garbage→KeepAll), `:2785-2804` OM capture (depth-only:
  tex W/H + Texture2DArray FirstArraySlice; no host commands added),
  `:5401-5403` single hot-path gate inside `run_mesh_emul` — SAME funnel as
  the existing half/no-shadow gates, so direct (:5635) and indirect (:7592)
  mesh draws both pass it. Cascade index = first_slice, else atlas math
  (cols=round(tex_w/vp_w), idx=row*cols+col) → the 1280x5120 4-cascade sun
  atlas skips far 2-3 under keep=2; the single-slice 1536² local square is
  idx 0 and STAYS. Diagnostics: startup INFO (policy label) + one-time WARN
  `shadow_mesh_policy summary (first 40k draws)` per tex/vp key with
  skipped/total — the owner's run PROVES which cascades dropped.
  git diff: draw.rs only, 188 insertions / 0 deletions, NO hunk near :2974
  (#433 untouched), lower.rs/S4/cache/WAR-ROOM untouched (verified via
  git status + hunk list). Tests: larp-gpu 62/62 (incl. new
  shadow_mesh_policy_parse), larp-shader 16/16, check EXIT=0, build 46.8 s.
  larp-gpu-only ⇒ outside the translation key ⇒ no precompile. Deployment:
  `LARP_SKIP_SHADOW_MESH` added to launch.ps1 $keep (live + pkg-v211);
  58DA2FC3 preserved as `bin\larp-stallfix.exe`; larp-pascal.exe = 1018F89C
  (arena + stallfix + shadow-skip); larp.exe 624FDCEC + census 8365B77E
  untouched (SHA-verified). Test vehicle `series-s-shadow.cmd` = pascal
  launcher + `LARP_SKIP_SHADOW_MESH=far` ONLY extra (single-variable A/B vs
  series-s-pascal.cmd, copied to pkg-v211). Expectation from the reference
  V100 data (-40.7 % shadow draws, +19-25 % fps): our 78 ms/12.8 fps
  outdoors → ~62-68 ms / ~15-16 fps; verify with the WARN summary (far
  cascades n/n skipped, near 0/n, 1536² 0/n) + same-scene ms compare.
  Risks logged: a non-shadow depth-only square-viewport pass could be
  misclassified (unexpected tex size in the WARN is the tell); a multi-slice
  local target would skip its row-1 slice (keep=3/4 rolls it back); visual:
  distant caster shadows vanish past cascade 1 by design, C5 blockiness NOT
  increased (resolution unchanged).
- **E68 — FIELD VERDICT: series-s-shadow is the new playable default;
  release v2.12 ordered with two agents; community install pain catalogued
  (2026-12-11 ~19:30 TR).** Owner ran both launchers on 1018F89C (clean
  single-variable A/B, screenshots + overlay):
  - series-s-pascal (shadow OFF): outdoors 10 fps / 95.3 ms, %1 low 1855 ms,
    longest 2665 ms, pipelines 4668, VRAM 5.8/8.8/10.1.
  - series-s-shadow (`far`): outdoors **22 fps / 45.5-46.0 ms** (%1 low 418,
    one window longest 99.7 ms), indoors 16-22 fps / 46-68 ms, night
    **16 fps / 61 ms playable** (S23 defused as a playability blocker),
    pipelines 4922→5235 in one session, VRAM 6.2-6.4/7.0-7.2/8.4.
  - Verdict: shadow skip beats the prediction (15-16 fps expected, 22
    measured); owner: "oynanabilir gibi, ms/fps dalgalanması çözüldü".
    series-s-shadow config = release default.
  - HONEST remainder: single spikes persist (longest 617/1239/1558/2120/929
    ms windows, %0.1 133-1679 ms, GPU 78-100 %) — world-entry/streaming
    family, NOT the non-lasting pipeline re-wait (retry=32 was ON in both
    runs) ⇒ agent P assigned to attribute them (lasting compile? mips/
    texevents drain? retire?) and port a gated fix only if certain.
  - Community (Discord screenshot): DB9 extracted the release INSIDE the
    game dir → layer refuses cache inside the larp source tree (exact error
    quoted); pas asks series-s vs series-s open; spoffer reports huge FPS
    drop with FSR off. All three = packaging/docs gaps, assigned to
    agent R for the v2.12 release (standalone folder, PLAY.cmd drag-drop,
    INSTALL.md answers, zip).
  - Release v2.12 = pkg staging + 1018F89C as the shipped larp.exe +
    PLAY.cmd (shadow config default) + install docs; sanitized branch +
    tag to vice after owner-verify (prior push authorization scope).
- **E69 — P+R agent reports verified; release v2.12 packaged; spike
  family attributed to lasting first-ask waits (no fix, by discipline);
  oracle PROVED the cascade layout (2026-12-11 ~20:00 TR).**
  (a) ORACLE (play.log:266, owner-verified by reading): `shadow_mesh_policy
  summary (first 40k draws)` — near cascades KEPT (128²/256²/768² s0-s1 and
  sun-atlas 768x3072 slices 0-1 all `0/n`), far DROPPED FULLY (s2..s5 `n/n`,
  atlas slice 2 `21617/21617`, slice 3 `586/586`), local 1024² `0/1` kept
  (1024 not 1536 because directional_shadow_quality=low — correct). Startup
  INFO :238 `policy=keep_near(2)`, retry INFO :146 `retry_wait_ms=32`; the
  retry cap NEVER dropped in this run (no wait_retry INFO) ⇒ it is now a
  safety net and the remaining spikes are by definition outside it.
  (b) Spike family (617/929/1239/1558/2120 ms single-frame freezes): the
  only unbounded layer wait left is `lasting` (compute/bake) FIRST-ask
  `wait_for` (make.rs:358 filter excludes lasting; :360-361 → :643-685
  compile on title thread); duration band matches bake-graphics (≤2.1 s,
  %90 <0.45 s, make.rs:841-855). NOT retire (the 1557 ms spike sits at the
  run's retire MINIMUM 477), NOT kept-trim (constant 12), NOT non-lasting
  (cap on, never fired). No fix: capping lasting = dropping compute/bake
  draws, which the code's own record says corrupted frames for minutes
  (make.rs:511-517); attribution run recipe instead:
  `LARP_LOG=info,larp_gpu::pipeline::make=debug` + `LARP_CARD_TIMES=1`
  (acceptance: same 5 s window longest_s≥0.5 with lasting_wait_ms≥500 or
  made_by_title_threads up ⇒ next strike = PREWARM those variants, not cap).
  (c) VRAM denominator explained: overlay triple = used/target/budget;
  budget is the SYSTEM's DXGI LocalBudget (10.1→8.4 between runs, not the
  layer), target = budget − max(budget/8, 1280 MiB) (cardmem.rs:117-130) ⇒
  7.15/8.85 match both runs. E65 correction: `ask_texture_drop` is the F10
  TextureDetail menu option, NOT auto VRAM pressure (settings.rs:302).
  (d) S-plan reordered: S31b FIRST = the advisor's own free win
  `larp.exe nv-profile --mb 2048` (admin once; shrinks the 0.45-2.1 s
  compile band); S29 ambient port DEFERRED (83 KB ambient.rs adds GPU work
  at 0 fps gain; the right C2 tool is a 0.35↔0.175 DXIL A/B pair in the
  existing no-rt shader-replace lane + owner's eye); S30 memory-lifecycle
  DEFERRED (retire queue drains; the 1557 ms spike sat at its minimum);
  S31 streaming reserve LAST (cardmem.rs:32-37 forbids cutting the title's
  stream budget; only a bounded pause-reserve, gated, if the measurement
  run proves CPU-side bursts).
  (e) Release R verified: pkg-v212 (no .larp-root/Cargo.toml/.git/WAR-ROOM/
  post-mortem; single bin\larp.exe 1018F89C; PLAY.cmd→bin\play.ps1 asks the
  game path once, remembers play-path.txt, writes options.ini, starts the
  S28 preset borderless), Vice-Pascal-2.12.zip 79 293 854 B SHA 5952A758,
  330 entries, PLAY.cmd at root. DB9's refusal root-caused: policy.rs:11/
  39-60 refuses caches under any ancestor with `.larp-root`; GitHub's
  auto-generated SOURCE zips carry it (pkg zips never did) ⇒ release notes
  + INSTALL.md say: binary zip only, extract outside the game folder.
  gh CLI absent ⇒ the zip asset must be uploaded by the owner on the
  GitHub release page (branch+tag push is mine).
- **E70 — v2.12 published by owner; devlog shipped; v2.12.1 = Lite mode for
  weaker cards (community-driven, DB9's overlay read) (2026-12-11 ~21:00 TR).**
  Release live: github.com/balci3/Vice-Pascal/releases/tag/v2.12 (owner
  uploaded the zip asset). DEVLOG-v2.12.md written (full + Discord-cut).
  DB9 field overlay (v2.12, weaker card): 12 fps / 81.8 ms GPU-bound,
  longest 4814 ms = the lasting COMPUTE compile band (≤14 s) on a slower
  CPU, first visit only (blob cache self-heals the second pass); VRAM
  5.2/6.7/7.1 = small-card pressure. Response, no Rust changes: play.ps1
  gains `-Lite` (SKIP_SHADOW_MESH=1 + HALF_SHADOW=1 on top of the preset,
  both whitelisted, parse-checked 0 errors), INSTALL.md §4b (lite, FSR
  Performance, FG 2x after stability, nv-profile, first-visit self-heal
  explanation + log+GPU reporting ask). v2.12.1 zip 79 295 224 B SHA8
  4A8114BB on the Desktop for the owner's asset swap; docs synced;
  release branch + tag v2.12.1 pushed. Deferred with reasons: S32 warm
  hotlist (PSO blobs are driver/GPU-specific ⇒ not portable; per-machine
  blob cache already self-heals), S34 lasting-bake cap (frame-corruption
  record), retire cap (queue drains; spike sat at its minimum).
- **E71 — v2.12.1 final code drop: AUTO-LITE (registry VRAM detection in
  play.ps1, launcher-only, zero Rust risk) (2026-12-11 ~21:40 TR).**
  Mechanism: `PLAY.cmd` (Series S) now reads the primary adapters'
  `HardwareInformation.qwMemorySize` (HKLM Class 4d36e968…, up to 16
  subkeys, max taken) — WMI's `AdapterRAM` was rejected because it wraps
  at 4 GB; detected < 7000 MB ⇒ auto stack `LARP_SKIP_SHADOW_MESH=1` +
  `LARP_HALF_SHADOW=1` with a console line (`auto-lite ON: detected N MB …`)
  so players on 6 GB cards get the lite preset without knowing the flag;
  `-Lite` still forces it; Series X path untouched; ≥ 7 GB cards keep the
  standard preset. Field-verified on the owner's machine: detection read
  **11264 MB ⇒ auto-lite OFF (correct)**; PowerShell parser 0 errors.
  Zip re-cut: Vice-Pascal-2.12.1.zip 79 295 693 B SHA8 E05D6A60 (Desktop,
  owner swaps the release asset). No Rust changes ⇒ no rebuild, no
  translation-key rotation, exe stays 1018F89C; repo tag v2.12.1 unchanged
  (pkg launcher ships only in the zip, not the repo tree).
- **E72 — horizon/night penalty attacked: `LARP_SKIP_SHADOW_MESH=sun`
  (SunNear) policy; build `C5190FCC` (2026-12-11 ~23:00 TR).**
  Owner's six-view field set proved the view-dependence: up 29 fps /
  down 15 fps (longest 200 ms) vs forward 8-10 fps / 99-137 ms; indoors
  corridor 10 fps, kitchen 16; night driving 7-9 fps — GPU 100 % in all,
  so the delta is visible-scene cost. Forensics on the E69 oracle summary:
  `skip=far` (KeepNear(2)) KEEPS every local-light shadow array (the
  128²/256²/768²/1024² square slice textures are cascade idx 0) — exactly
  the indoors/night weight (lamps, fluorescents, headlights, porch lights).
  New policy `SunNear(N)` (env `sun`/`sunonly`/`sun=N`): keep ONLY the sun
  atlas's near slices (first_slice==0 AND sub-rect viewport of the big
  non-square atlas) and drop everything else, local arrays included;
  outdoors daylight looks identical to `far`. Impl: draw.rs enum+parse+
  label (SunNear arm), decision `!(sun_atlas && cascade_idx < keep)`,
  parse tests extended (sun/SUNONLY/sun=3/sun=0). Legacy untouched: new
  variant unreachable unless env says sun*. check 0 / larp-gpu 62/62 /
  build C5190FCC; deployed as bin\larp-pascal.exe (1018F89C preserved in
  pkg-v212 bin + the shipped zips); test vehicle `series-s-night.cmd`.
  Expect: corridor/kitchen/night-street the local-shadow mesh draws vanish
  (oracle summary will show the square slice keys at n/n skipped, sun
  atlas slices 0-1 at 0/n); night 7-9 fps should climb; visual cost = no
  indoor contact shadows (flat lighting indoors, by design, rollback =
  series-s-shadow.cmd). Forward-daylight foliage/pixel cost is NOT touched
  by this strike — that one needs the CARD_TIMES attribution run
  (series-s-atif.cmd) or the resolution A/B.
- **E73 — S33b landed: `LARP_MESH_EMU_COMPACT` GPU stream compaction ported
  (INDEXED deliberately not ported); build `2D7F8197` as `larp-compact.exe`
  (2026-12-11 ~23:40 TR).** deepseek ported COMPACT from larp-nomesh-patch
  (709 insertions / 13 deletions over mesh_emul.rs + draw.rs +
  pipeline/host.rs; owner-verified: policy gate mesh_emul.rs:81-115 =
  Off unless env `1` AND discrete NVIDIA; flush gate draw.rs:5237-5303 with
  `use_compact` requiring a live compact pipeline, else the exact legacy
  `barrier_batch_after` at :5302; replay selection :5353+; no hunk near
  :2974 so #433 untouched; lower.rs/S4 untouched). Mechanism: semantic
  (group_bytes!=0) emulated draws get a cs_5_1 prefix-sum compaction pass
  writing culled-primitive indices into the ring's (previously idle) index
  partition + a second DRAW_INDEXED_ARGUMENTS set in the same args slot
  (stride 32→64, legacy words 0..20 preserved, unit-test-locked); replay
  becomes DrawIndexedInstanced so culled triangles never reach the unpack
  VS/IA. Fallbacks: capacity, missing pipeline, non-NVIDIA, Wine → legacy
  replay; counters + one-time `mesh-emul compaction summary` prove it per
  run. INDEXED not ported with reasons (needs a second unpack VS + PSO +
  blob-cache key in larp-shader; unsafe fallback unprovable). Tests
  larp-gpu 67/67 (5 new incl. HLSL cs_5_1 compile) + larp-shader 16/16 +
  check 0. Deployed bin\larp-compact.exe (new file; 624FDCEC/8365B77E/
  C5190FCC/58DA2FC3 all SHA-verified untouched); whitelist +
  LARP_MESH_EMU_COMPACT; A/B vehicle `series-s-compact.cmd` (shadow preset
  + COMPACT=1 on larp-compact.exe). Expect +3-10 ms on 9515-draw horizon
  windows (their WFI gain we already have via the 512 ring); watch
  alpha-blend edges for order-dependent shimmer (compaction reorders
  live triangles within a draw); capacity-dominated summary ⇒ raise
  LARP_MESH_EMUL_RING_MB. dxomg (Linux/Proton) case closed without code:
  his blob head = his own starvation settings (texture 2 down + stream
  budget 2500 + ped low + upgrades 2), his crash = vkd3d-proton family
  (FG off + VKD3D_CONFIG=fault log asked); COMPACT safely falls back to
  legacy under Wine.
- **E74 — S34 INVENTION landed: within-batch emulation-output memoization
  (`LARP_MESH_EMU_MEMO`), build `5DBC7971` as `larp-invent.exe`
  (2026-12-12 ~00:20 TR).** Owner mandate: "no standard tech — invent your
  own". deepseek killed seeds A (temporal cache: the emul compute IS the
  title's mesh shader translation, cull lives inside it, view-dependent,
  lower.rs:14828/15021-15045), B (depth-proxy occlusion: no per-draw
  bounds, no ring readback, coarser than the title's own meshlet cull),
  C (draw fusion: replay already one ExecuteIndirect per draw behind one
  batch barrier, draw.rs:5395-5405) — each with file:line tombstones —
  then invented D: an emulated mesh compute's output depends only on its
  own bindings (no RT/viewport/pass read), so a bit-identical compute bind
  later in the SAME batch reuses the first draw's ring slice and skips its
  dispatch; 128-bit key (PSO/root, sizes, quad bits, heaps, every title
  root value, indirect args); lifetime = batch (cleared at flush
  draw.rs:5230, State::reset :2477, epoch resets :5729/:5869); probe uses
  non-consuming peek_direct, wrap ⇒ None (owner-verified by reading
  draw.rs:5484-5505 + the peek==alloc unit test); legacy scheme only
  (group_bytes==0 = the shipped preset), disjoint from COMPACT; every miss
  runs the untouched legacy body; gate :5491 first-line return when
  unset/non-semantic/epoch-cold. Diff 411+/14− over draw.rs + mesh_emul.rs,
  no hunk near :2974, lower.rs untouched. Tests larp-gpu 68/68 (new peek
  test) + larp-shader 16/16 + check 0. Oracle: startup INFO + per-8192-draw
  WARN `mesh-emul memo summary ... hits=H (P%)`; P≥20 % ⇒ real win
  (~4.5-5 µs per hit), P=0 ⇒ inert measurement, not failure. Risk tell:
  same shape twice / geometry stuck to camera = wrong hit ⇒ drop the env.
  Bonus queued: legacy slice reservation 2× the shader's write
  (pipeline/host.rs:1405-1406 vs lower.rs:2789-2798) ⇒ ring wraps twice as
  often — next strike if P=0. Deployed bin\larp-invent.exe (new file),
  whitelist + LARP_MESH_EMU_MEMO (live CNF), A/B vehicle series-s-memo.cmd.
- **E75 — memo FIELD VERDICT: hits=0 (0 %) = inert by measurement; the
  owner's "one notch better" feel was his OWN settings change, not the
  memo; S35 (tight ring reserve) launched (2026-12-12 ~00:50 TR).**
  play.log (memo run, 19:17-19:38): `mesh-emul memo summary` windows all
  `0 hits / 8192 misses, cumulative 0 %` ⇒ no bit-identical compute binds
  within a batch in preset scenes; gate stays (zero cost when off), NOT
  preset material. The same log's settings line shows the owner moved to
  `resolution=1280x720 + upscaler_mode=native + taa=0 + frame_rate=60` —
  THAT is the smoothness he felt (720p native + no TAA pass + uncapped);
  honesty over credit. The 2 `device removed` grep hits are the benign
  byteviews explainer text; the 349 ERROR-hits are the known quad-mask
  WARN family; no crash in the run (owner: "çok çökme falan olmadı").
  Next strike S35 = the inventor's queued finding: legacy slice reserve
  ≈2× the shader's proven write (host.rs:1405-1406 vs lower.rs:2789-2798)
  ⇒ ring wraps twice as often ⇒ flush/barrier/epoch resets double ⇒ the
  512-batch gain erodes in the field; fix gated as
  LARP_MESH_EMU_TIGHT_RESERVE with a wraps/flushes oracle.
- **E77 — S36 chain-tax audit closed the "where is the 15 fps" question;
  LSFG chain preset shipped; K2 (per-list epoch/barrier) launched as S37
  (2026-12-12 ~01:50 TR).** deepseek's first-principles map: the title's
  ~15 fps is `15.6 ms fixed + ~7.6 µs/draw` (6.5k draws = 65 ms) — NOT a
  graphics setting; the owner's "comfortable 30" was Lossless Scaling
  3.2.2 LSFG ×2 doubling our 15 outside the chain. Internal FSR FG runs
  in OUR graphics queue AT OUTPUT RES (fsrfg.rs:298-378, pictures at
  `size` dlssfg.rs:1150-1162): ~2 ms @720p, ~5-7 ms @1440p per title
  frame; internal FG + LSFG together = double interpolation (+4-13 ms +
  HUD/edge ghosting) ⇒ VERDICT: one spatial upscaler + one frame
  generator per chain; Pascal default = internal FG OFF, LSFG ×2 outside.
  Present/blit absolved (copy-only ~0.04 ms; plane draw +0.4-0.9 ms at
  1440p); 1440p danger is the TITLE rendering 1440p native (4× pixel
  work), log tells which side pays (`the title's output size this run`).
  Shipped now (no Rust): whitelist + LARP_UPSCALER / LARP_FRAME_GENERATOR
  / LARP_RESOLUTION; `series-s-lsfg.cmd` = 720p pure render (upscaler off,
  FG off, tight reserve on) for LS FSR-scale + LSFG ×2; quality branch
  documented (1440p + internal FSR 0.5 + LS scaling off). Remaining
  structural levers ranked: K2 per-list epoch/barrier+640 KB copy
  (mesh_emul.rs:1001-1069, draw.rs:5727/5867; 3-7 ms) → S37 agent;
  K3 ~180 host lists → ~20 (host.rs:9586-9603; 4-6 ms) queued; 30 TITLE
  fps would need draw merging/instancing (not struck). Driver matrix for
  the owner (verified 2026): R580 = Pascal's last full-support branch,
  582.x security-only after; test 581.42 vs 472.12 with DDU + nv-profile
  re-run, same scenes.
- **E78 — S37 landed: shared mesh-emul epoch (`LARP_MESH_EMU_EPOCH_SHARE`),
  build `11A8ACA9` as `larp-epoch.exe` (2026-12-12 ~02:20 TR).** The
  per-title-list epoch reset cost 640 KiB of copies + 6 full-range
  barriers × ~180 lists/frame (mesh_emul.rs:1347); the share path moves
  args/counters epochs to a 64-slot block pool: each recording resets ONLY
  its own block inside its own list before its first compute
  (`record_block_reset` mesh_emul.rs:1243-1300, owner-verified: narrow
  offset/size barriers, copies into the passed list), 5 KiB + 4 narrow
  barriers instead; vertex/index state pairs stay (mandatory). Slice-life
  proof: block ownership (one recording at a time), one slot per list per
  traversal (unit test), wrap ⇒ flush-before-reset, D3D12 list atomicity;
  every miss/fallback = byte-identical legacy; gate off = old call order.
  Diff +476/−30 mesh_emul.rs + +90/−26 draw.rs, lower.rs 0 bytes, no hunk
  near draw.rs:2974. Tests larp-gpu 76/76 (5 new incl. two-recordings-
  never-share-a-slot) + larp-shader 16/16 + check 0. Oracle: startup INFO
  `mesh-emul epoch: shared` + ring line `shared=true`, `epochs` 180→~1.4/
  frame, `copy_kb` ~128× down; success = horizon p99 −2..−4 ms with no
  median regression; NULL result (p99 flat) kills the drain hypothesis
  and the env stays out of presets (honest either way). Risk tell:
  exploded/duplicated mesh = stale args ⇒ drop the env. Deployed
  bin\larp-epoch.exe (new file), whitelist + LARP_MESH_EMU_EPOCH_SHARE,
  A/B vehicle series-s-epoch.cmd (lsfg chain + share, larp-epoch.exe).
  K3 (180→20 host lists, 4-6 ms) remains queued behind the owner's A/B
  results; v2.13 will collect whatever survives the field.
- **E79 — S38 pascalvodka mine landed: `LARP_HITCH_MS` röntgen +
  `LARP_AGILITY` görünürlük/test; build `577B960D` = `bin\larp-next.exe`
  (the everything build) (2026-12-12 ~10:30 TR).** Hitch port (host.rs
  12863-12961, owner-verified: off ⇒ zero counter reads, byte-inert;
  per-gap WARN with preparing/card-wait/copyback/other + pipelines-made-
  on-waiting-title + being-made-now — the E69 spike family's surgical
  attribution tool, replaces the clunky CARD_TIMES recipe); agility: the
  runtime SELECTOR already existed in our fork (apps/larp/src/agility.rs
  c3f96fc) — S38 added the owner-visible startup INFO naming the chosen
  runtime + pure tested pick() (off/no-file/invalid ⇒ Windows own D3D12,
  else the Agility version beside the exe; OS version never read when
  Agility is chosen); tests larp-gpu 77/77 + larp 28/28 + shader 16/16.
  Design notes received: async PSO (OceanDrive lineage — only non-lasting
  depth-tested colored geometry may go async, depth-only/shadow MUST stay
  sync or shadow caches bake wrong; gate behind a world-loaded flag;
  PRECONDITION = port the ≥50 ms stall telemetry first, else the class
  choice is a guess) and list-merge (their 152→78 lists: prelude
  coalescing + barrier-only fold + title-tail append; our send_lists is
  already one ExecuteCommandLists so the win is host-list count; hazards
  = allocator lifetime across merged lists + set_again state continuity
  at draw.rs:2964-2978; separate gate LARP_LIST_MERGE). v2.13 candidate
  shelf: post-process shader toggles (DOF/vignette/aim_vignette/dark_edges/
  heat_haze, 0.5-2 ms), ambient-live.txt (C2), drivercache DXCache trimmer
  (settle-hitch/RAM), keep-world-load (world-entry 2-8 s, VRAM risk on
  11 GB), sendprep overlap (≤1.29 ms), sweepfree/cardwatch, FG turn-reset.
  Vehicles: series-s-hitch.cmd (röntgen + the Agility A/B switch),
  whitelist + LARP_HITCH_MS/LARP_AGILITY. First commit missed the two
  apps/ files (add path slip); second commit carries them + this entry.
- **E80 — CRASH ATTRIBUTED: `LARP_UPSCALER=off` is POISON on this title
  build (FSR4 shipping-config assert); epoch-share exonerated pending
  clean re-run (2026-12-12 ~01:10 TR).** Both series-s-hitch and
  series-s-epoch crashed with the title's own Breakpad handler; the line
  before: `title said: FSR_API_DEBUG_ERROR: Shipping FSR4 configuration
  mismatch: maxUpscaleSize must be 1920x1080; received 1280x720` — with
  the upscaler fully off the title falls into its fixed-1080p FSR4
  shipping path and asserts on our 720p output; stack = driver + title
  image dll, NOT the layer's epoch share (which was the shared variable
  of the two cmds and is now cleared of suspicion until a clean re-run).
  Fix shipped to the three LSFG-chain cmds (lsfg/hitch/epoch):
  `LARP_UPSCALER=fsr` + `LARP_UPSCALER_SCALE=1` (native) instead of off,
  with a warning comment; S36's recipe corrected accordingly (one spatial
  upscaler rule stands: internal FSR native OR LS FSR, never off+LS).
  Re-run order: hitch röntgen first (spike family), then epoch A/B.
- **E81 — CORRECTION: epoch-share is NOT exonerated, it is the CRASH
  CULPRIT; S37 QUARANTINED (2026-12-12 ~01:15 TR).** Both crashes (the
  22:02 larp-epoch run and the 22:05 larp-next hitch run) share ONE
  variable: `LARP_MESH_EMU_EPOCH_SHARE=1`. The 22:05 log order is
  decisive: ring allocated → `mesh-emul epoch: shared` INFO → first
  emulated-mesh use → `first-chance exception 0xc0000005 at
  nvwgf2umx.dll+0x6c0aea (read 0x18: nothing mapped)` → unhandled → title
  Breakpad. The earlier `FSR_API_DEBUG_ERROR … maxUpscaleSize` line was a
  NON-FATAL title WARN from the upscaler=off recipe (E80 fix stands on its
  own merit) — a red herring for the crash; my E80 "exoneration" of the
  epoch path was wrong and is hereby retracted. Suspect for the fix lane:
  the share path's first block reset (record_block_reset mesh_emul.rs:1243
  — reset-src resources / narrow barrier ranges at first use; fields exist
  at :1062-1063, creation/ordering in the shared path to audit). Action:
  env pulled from series-s-hitch.cmd and series-s-epoch.cmd with
  QUARANTINE comments; gate default stays OFF so every shipped preset and
  the release are untouched; S37 stays out of v2.13 until a fix agent
  proves the first-reset path on real hardware. Hitch röntgen (E79) is
  unaffected and re-runs clean without the share flag.
- **E82 — FIELD VICTORY: the LSFG chain + tight reserve CLOSE the
  fluctuation fronts; v2.12.2 packaged (2026-12-12 ~01:40 TR).** Owner ran
  the corrected cmds on the daytime town horizon (the old worst case):
  hitch run **14 fps / 69.2 ms, %1 low 95.4 ms, longest 95.5 ms**; tight
  run **15 fps / 66.6 ms, longest 320 ms** — versus 8-11 fps and
  617-2120 ms longest before. Flat cyan histogram, GPU 99-100 %, title
  14-15 + LSFG ×2 = ~30 presented, owner: "oyun baya oynanıyor". The
  winning chain: 720p output + internal FSR scale 1 + internal FG OFF +
  LS FSR scale + LSFG 3.1 ×2 perf mode + tight reserve + shadow far.
  Packaged as v2.12.2: pkg exe = larp-tight C8CEE5AC (quarantined epoch
  code NOT shipped), play.ps1 preset += LARP_MESH_EMU_TIGHT_RESERVE=1,
  INSTALL §4c = the LSFG chain recipe + the upscaler-off poison warning;
  zip 79 315 152 B SHA8 F161E158 on the Desktop for the owner's asset
  swap; release branch + tag v2.12.2 pushed. Hitch röntgen lines from the
  hitch run were lost to the play.log rewrite trap again (owner ran epoch
  after) — next hitch run must copy the log immediately; the daytime
  verdict stands on the overlay numbers.
- **E83 — V-front landed: exposure shoulder + postfx strips (vignette/DOF);
  C2 killed honestly with a build plan; build `0A4C3FE7` = `bin\larp-vis.exe`
  (2026-12-12 ~11:00 TR).** (a) `LARP_EXPOSURE_SOFT` (planes.rs:160-178,
  owner-verified: at 0 EV / mul=1 the shoulder is an IEEE identity ⇒ legacy
  byte-for-byte; only raised EV reads it) adds the filmic highlight
  shoulder the washout needed — +EV no longer clips highlights flat.
  (b) New `crates/larp-shader/src/emit/postfx.rs` (301 lines, 3 tests):
  shape-matched GFX10 strips gated by `LARP_NO_VIGNETTE` / `LARP_NO_DOF`
  (default = code byte-identical, unit-test-locked); honest scope limit:
  the final composite `7c649c422f6208e4` is a full replacement shader so
  its vignette branch is out of reach — documented in
  shaders/replace/POSTFX-STRIPS.md with the build.rs 4th-pass plan.
  (c) C2 (0.35 ambient) KILLED for now with evidence: 36 sites in 6
  no-rt HLSL files, WAR-ROOM E10 says 0.35 was a DELIBERATE v1.6 fix so
  the default stays; runtime DXIL byte-patch rejected (LLVM VBR6 bit-field,
  digest/cache risk); the gated `no-rt-c2/` DXIL-pair plan is written in
  shaders/replace/AMBIENT-C2.md (97 lines, satır numaralı, A/B protokollü)
  for a future session. Cache rekey warning: first launch of a vis build
  retranslates shaders once (short hitch), then normal. Tests larp-shader
  19/19 + larp-gpu 78/78; vehicle series-s-vis.cmd; whitelist +4 env.
- **E84 — S37 KILLED WITH HONOR + stall telemetry landed; build
  `96DC4807` = new `bin\larp-next.exe` (2026-12-12 ~12:30 TR).** The epoch
  crash root cause was proven by PDB symbols + UMD disassembly, not
  guesswork: the AV is `ID3D12GraphicsCommandList::SetComputeRootDescriptorTable`
  (draw.rs:3603 bind, first emulated-mesh compute bind) hitting a NULL
  root-signature/table object INSIDE nvwgf2umx (`mov ecx,[rcx+18h]`,
  rcx=0); all four code-side suspects eliminated (reset-src predates S37,
  barrier ranges exactly at budget, EpochBlocks ordering test-proven,
  share-head barriers identical to legacy) ⇒ the fault is driver-side
  state left by the shared path's different command flow, unfixable
  without a field crash to verify against ⇒ per discipline S37 was
  KILLED: `epoch_share_enabled()` unconditionally false (owner-verified
  mesh_emul.rs:181-189: env still parsed, askers get a WARN, machinery
  stays type-checked+tested but unreachable, every run byte-for-byte
  per-list). Stall telemetry (`LARP_STALL_MS`, make.rs:602-662 + five
  wait sites) ports the pascalvodka ≥50 ms classifier: kind =
  compute/bake/graphics_depth/graphics_no_depth + made_here + draws +
  being_made in one WARN per over-threshold wait; off = byte-inert
  (owner-verified :604-615). This is the E69 spike-family classifier:
  `graphics_depth + made_here=true` under a hitch line ⇒ async-PSO gate
  is the real fix; `graphics_no_depth`/`compute`/`bake` ⇒ worker/prewarm
  lane; `made_here=false` ⇒ worker scheduling. Tests larp-gpu 79/79 +
  larp-shader 19/19; diff +196/−30 over 4 files, draw.rs hunk = comment
  only, #433/retain/S4 untouched, V-front files clean. series-s-hitch.cmd
  now carries LARP_STALL_MS=200 (the one-run attribution protocol);
  whitelist + LARP_STALL_MS. Old larp-next (577B960D, crash-capable gate)
  replaced in bin.
- **E76 — S35 landed: tight ring reservation `C8CEE5AC` as `larp-tight.exe`;
  police-scene discrimination protocol armed (2026-12-12 ~01:20 TR).**
  deepseek corrected the finding while fixing it: 256 = D3D12 spec
  threadgroup maxima, and the 2× bloat is on the VERTEX side only
  (threads ≤128 guard, lower.rs:6340); the index side's 256 was the
  shader's own declared ceiling, so tight caps = vertex min(declared,
  threads)+8, prims declared+8, clamped 256 (mesh_emul.rs:212-231), fed
  from the console MS stage data through Translated.mesh (pipeline.rs,
  host.rs:1404-1423 — owner-verified: gate off/semantic/no-data ⇒
  DEFAULT 256/256 byte-identical). lower.rs UNTOUCHED (read-only).
  Oracle: startup INFO + per-65536-draw `mesh-emul ring: wraps=W (vertex=
  index= slots=) flushes=F draws=D (avg X.X draws/flush …)`; A/B success =
  avg draws/flush up 1.0-1.9×, wraps/1000 down, horizon p99 small win,
  median no regression; honest null if index=/slots= dominate. Risk tell:
  missing meshlets/popping + vertex=/index= cause rise ⇒ drop env.
  Tests larp-gpu 71/71 (3 new incl. caps-cover-write + peek-with-tight)
  + larp-shader 16/16 + check 0; diff +326/−6 over 4 larp-gpu files, no
  hunk near draw.rs:2974. Deployed bin\larp-tight.exe (new file),
  whitelist + LARP_MESH_EMU_TIGHT_RESERVE, A/B vehicle series-s-tight.cmd.
  Parallel front (owner's instinct, E76b): "looking at police sinks fps"
  ⇒ 3-run discrimination armed: shadow(far) → night(sun, drops local
  light shadows incl. cop beacon arrays) → noshadow(1, drops ped sun
  shadows too); verdict table decides whether the preset flips to sun
  by day, or a new `sun-noped` policy (drop character casters, keep
  world) gets invented, or the cost is per-draw overhead (S35's lane).
- **E33 — the stream-budget lever is dead for S12:** `--stream-budget 2000`
  (options.ini) lowered the pool budget 3977→2000 MB with category budgets
  following, but the title's view-heap reservation stayed
  `count=1245184` → the heap demand is a title-side constant, not
  budget-derived; options.ini back to `default`. The 1.245M reservation
  against D3D12's 1M shader-visible cap is structural: no region sizing can
  fit it (even zero regions leave it 245k short).
- **Strikes, post-mortem update:** **S13** = cinematic-beat black (assets
  past title_end; present on every capped-host build; shrinks as title_end
  rises). **S12-4 (new primary)** = the architectural fix: give the title
  its full heap on a 1M-cap host — two shader-visible view heaps with index
  rebasing in translated shaders, or title-heap compaction. Note the
  existing hook: `shader_replace.rs:225,365-384` selects `heap-2097152/`
  wide variants when `view_heap_limit == (1<<21)-1`, but the probe
  `fits(UNCAPPED_VIEWS)` (a single 2M shader-visible heap) can never pass on
  D3D12 (spec cap) → the wide path is dead code on every PC host today;
  S12-4 starts by reading whether it was meant as a two-heap rebase.
  **S12-5** = instrumented v2.2 diag run at a black beat (shows::heap
  bounds, nullview reasons, DEVICE_WRITES high-water) to kill the v2.2
  black mystery. v2.3 is the packaged baseline meanwhile: visible world,
  untextured (S12 open), no precompile needed.

## 3. Strike order

- **S1 — Pacing shield. IMPLEMENTED v2.0 (2026-12-09, agent A + orchestrator
  review):** `make.rs:368-428` (default 8 ms budget, `0` = old selection,
  garbage → default + warn), `make.rs:1290-1353` + `1404-1419` (steady/hold
  split, `LARP_HOLD_THREADS`, hold clamped ≥ steady so the Pascal shield can
  never shrink), boot log lines with `steady_from`/`hold_from`, 2 new tests
  (9/9 pass), `cargo check` EXIT=0. `ready()`/`dropped_once`/`lasting()`
  untouched by design. Package: `launch.ps1` whitelist carries both new names;
  `series-s.cmd` unchanged (its `PRELOAD_THREADS=2` now means steady-only ⇒
  menu prewarm returns to the 12-worker formula on Ozan's rig).
  1. `LARP_PIPELINE_WAIT_MS`: make the worker-only budgeted wait the **default**
     (8 ms; its `dropped_once` guard, fix #335, already re-waits a dropped
     pipeline in full next time); `0` restores today's selection (E14). Keeps
     `lasting()` waits untouched (E9).
  2. Split worker counts: `LARP_PRELOAD_THREADS` keeps setting the **steady**
     (in-game) count — series-s.cmd's `2` stays as the Pascal hang shield — but
     the **menu-hold** count returns to the `hold_workers_for()` formula unless a
     new `LARP_HOLD_THREADS` overrides it. Faster first-run/prewarm without
     changing in-game compile concurrency. A/B on the Pascal rig: menu-hold
     duration + hang watchdog.
  3. Log both decisions at boot (they are already logged; extend the hold line).
- **S2 — Lighting truth under NO:RT.**
  1. **S2-1 — DONE (v1.6 `d6e10e6`, 2026-12-09):** `1043542835u` →
     `1051931443u` (0.35f) at all 36 sites (6 families × 3 assignments + 3
     guard folds); stale `// 0.5f` comments corrected. Three DXC variants
     rebuilt; package `bin\shader-replace` refreshed (303/303 files verified
     identical to build output). Field test: night/interior brightness.
  2. **S2-2 — DONE (v1.6 `d6e10e6`):** all 8 neighbor sites now write
     `asfloat(330u & 255u)` (=74) for elem2 — the cell's own masked encoding —
     elem3 stays 169 (= `128|((10570>>8)&127)`), identical to the cell's for
     0.35. Bit-8 leak cut. Field test: open-world boiling on 1080 Ti (bob).
  3. **S2-3 (the v1.5 shelf, E8/E12):** early-miss store surgery — on loop-limit
     abort, run the miss-path stores (clean-miss ambient + sentinel records)
     before `Ret`/`discard`, so truncated lanes leave valid output instead of
     last frame's bytes. Translator-level (`lower.rs` abort block) or per-family
     epilogue; A/B with `LARP_LOOP_REPORT=1` diag build to enumerate hit programs.
  4. **S2-4:** A/B `LARP_HALF_SHADOW=0` and check driver band for the cascade
     replacement skip (Finding G) for residual daytime shadow shimmer.
  5. Later (vision, not blocking): time-of-day-aware ambient term (sky tint) —
     needs a title sun-state hook that does not exist yet (agent A §1.9).
- **S3 — VRAM diet & descriptor truth.**
  1. Measure E4 with a diagnostics build (`DEVICE_WRITES`: highest title slot a
     device call wrote). If >606,782 is live traffic → design the fix (shrink
     `SINGLES`/`STAGED`, or two-tier staging); if not, close E4 as benign.
  2. Trim churn: read `KEPT_DROPPED` / `FROM_KEPT` / `NOT_FOUND` on a driving
     route (diag line `mips.rs` L2696-2717). If churn confirmed, v1.6 candidate:
     protect names re-requested within N seconds, or drop cheapest-to-restream
     instead of largest.
  3. Per-VRAM-class recommended profile (stream_budget, card_budget, shadow/GI
     caps, tex_lod scales) consistent with the motto — shipped as **launcher
     defaults**, not docs-only advice.
  4. Drain-side sync detile: move the `Maker::Drain` fallback off the submitting
     thread (or raise `BOUND` with a frame-time guard).
  5. One diag run with `LARP_KEPT_CHECK=1` to clear the kept-store premise.
- **S5 — Playable profile (config-only, applied to the package 2026-12-09).**
  `settings.ini`: upscaler **balanced**; directional & local shadows **low**;
  GI **low**; lighting **medium**; particles **medium**; subsurface **medium**;
  tessellation **low**; volumetrics **low**; water **medium**. Backup:
  `settings.ini.pre-s5.bak`. Rationale: under NO:RT the GI quality knob scales
  probe/dispatch work with zero visual return; ultra shadows/water/volumetrics
  are pixel+dispatch multipliers on a GPU-bound Pascal open world (12–18 fps at
  GPU 100 %, 3.9–6.3k draws). Acceptance: 20–25 fps open world, direction
  dependence tamed; artifacts must be unchanged (they get S6).
- **S6 — Artifact verdicts via diagnostics build.** `--profile diag --features
  diagnostics` run on boat/police/cutscene: `DEVICE_WRITES` (E4 verdict: highest
  title descriptor slot written vs 606,782), nullviews counters, rt UNBUILT
  dispatch counts. Names the white-speckle/streak and foliage-speckle culprit.
- **S7 — Cutscene black characters.** A/B the gather families with
  `LARP_LEAVE_OUT` deney launchers on the police-station cutscene; find which
  family feeds ped probes there (v1.2 iter7 left it open).
- **S8 — NO:RT shadow bypass knob (`LARP_NO_SHADOWS=1`, default off), spec:**
  skip shadow-map rendering (square depth-only DSV draws at the four
  `skip_half_shadow_dsv` sites in `draw.rs` + `list.rs clear_dsv`) and the raster
  cascade dispatch family (`191ecaed66eea3b1` + translated siblings
  `CS_ShadowRenderTiledCascadesAlpha/Misc`, `CS_ShadowUnifiedClearRaster`,
  `CS_DensityShadowMapMips`), but KEEP a per-frame clear of the maps at the
  unshadowed value so consumers read fully-lit instead of stale/garbage.
  RT shadow families are already stubs under no-rt. Look = flat GTA5-style
  lighting + `shadow_lift`; kills shadow flicker by removing what flickers;
  cuts cascade render + trace cost. Risks: volumetrics sun shafts / water
  specular masks go fully lit (washout) — tune with `LARP_SHADOW_LIFT`.
  First implementation step: read the clear value + compare func semantics
  (`list.rs clear_dsv`, shadow sampler compare) so "unshadowed" is provably lit.
  Maintainer question answered 2026-12-09: title has no shadow "off" (E18), so
  this must be layer-side. Awaiting green light.
- **S4 — Crash chase.** Symbolize E5 RVAs from `target/release/larp.pdb`;
  reproduce; fix or guard. Next repro run carries `LARP_D3D12_DRED=1` (+
  `LARP_STACKS_AT_KILL=1` if it hangs) — both already in our tree (E23-b).
- **S10 — Upstream port queue (E23 recon, 2026-12-09).** Each item = its own
  scope-locked commit + §4 protocol; translation-level changes re-run
  `precompile.cmd`. Ordered by expected value for the 20-25 fps flat-line goal:
  1. **#464 settle() 5-s hitch removal** (v1.1.8; with #497) — periodic
     stutter; pair with S1. **Design ready (E25)**: 3 scope-locked commits,
     implementation queued behind the S1 field verdict (one variable per run).
  2. **v1.1.9 perf bundle** — #926 once-per-submission buffer uploads (doubles
     as the Vs upload-path proof material), #899 AVX2 shadow diffing, #820
     lock-free RangeSet, #811/#827/#868/#866 DirectStorage scratch reuse.
     Upstream's measured RTX 3070 Ti A/B: +12 % median fps, −20 % p95, −21 %
     p99, −41 % longest spike.
  3. **#641/#887 `LARP_KEPT_MIPS_MB=512`** — 8-12 GB VRAM pressure relief →
     folds into S3.
  4. **`drawn-pipelines.txt` hot-PSO residency** (v1.1.11; 4 GiB commit-headroom
     guard, `LARP_KEEP_DRAWN_PIPELINES=0` opt-out) — first-use driving hitches;
     our precompile holds translations but not host-PSO creation residency.
  5. **#531 bounded parallel DXC builds** — hardens the `LARP_PRELOAD_THREADS=2`
     Pascal shield.
  6. **View-heap/null family** — larp-amd #906 heap-first-lane (E4), #819 typed
     null UAV (E21).
  7. **Live-quads gate A/B** (#353/#430/#1039) — for the spectacle-lens and
     neon-green-band artifacts, after the S6 verdicts.
  8. **Cache hygiene** — #376 driver/adapter-scoped PSO blobs (matches our
     blob-scope-dir practice).
  Cross-check with S6 verdicts before porting the texture-fix class: #211 BC7
  decode, #240 d16 integer view, the water-mosaic fix, #335 BRDF/LUT drop (also
  a washed-cutscene-frame candidate).
- **S11 — Mesh-emul hardening (E24 ecosystem patterns).**
  1. **S11-1 — stale-scratch audit:** read `mesh_emul.rs` output-buffer
     recycling against VIctory #1648's guard (index words pre-flagged culled,
     records above the last lane never trusted, quiet-NaN position for culled
     primitives). If our ring can serve a previous draw's records → that is a
     floating-geometry source (whip antenna, hood quad, debris class) and gets
     the bit-31-style guard. Audit first, then decide — no blind port.
  2. **S11-2 — cloud/fog cost A/B:** Old Wolf measures clouds ~29 ms/frame on
     RX 580 (+35 % fps when off). One `series-s-deney-bulut.cmd` run with the
     title's cloud/fog paths at their cheapest (settings or `LARP_LEAVE_OUT`
     family isolation) on the boat route; if the win is real on Pascal, ship a
     knob.
  3. **S11-3 — hang-guard pattern (S4 mitigation):** Old Wolf's crash blocklist
     (record the drawn object at a hang; skip it next launch; clearable). Only
     after the DRED repro names our hang's command class — the blocklist keys
     on what DRED reports.
  4. **S11-4 — boat physics cap:** below ~30 fps the title's boats go wild
     (Old Wolf caps physics at 33). Repro check on the boat route; if seen,
     a settings/layer cap is a tiny quality-of-life win for Ozan's commute.

- **S12 — World renders untextured/flat (E30, opened 2026-12-10).** Positions
  right, UV+normal inputs read constant: surfaces are smooth gradients,
  alpha-tested foliage/hair draw as solid silhouettes, some draws absent
  (Lucia's body). Leads, one strike each when proven: (a) vertex input slots
  beyond position not bound or read zero (`draw.rs` `input_buffers`,
  `byteviews` null-view family E21); (b) mesh-emul pass-through VS carries
  position only (ring stride vs attribute layout, `mesh_vs.rs`); (c) shader
  translation/replacement gap for world material shaders on SM 6.1;
  (d) sampler heap not bound. Counters to watch: `placed textures kept`
  (12, constant — semantics to verify), streamed textures resident 2.4 GB.

## 4. Measurement protocol (every strike)

1. `play.log.err` "times between presents" windows: compare median / p95 / p99 /
   max and change-p95 before vs after, same save, same route, day and night.
2. Wait-episode lines (`host pipelines` episode report) and `being made` counts.
3. F9 HUD: fps + VRAM row; note private bytes.
4. `crashes.log` diff: zero new signatures.
5. A/B via `series-s-deney-*.cmd` pattern; one variable per run.
6. Streaming health lines to capture per run (agent B): cardmem account line
   (`hostmem.rs` L405-475: target vs used, `KEPT_DROPPED`, `PAST_TARGET`),
   kept-mip line (`mips.rs` L2696-2717), pager line (`pager.rs` L1001-1043:
   `refused for the budget`, commit ms), and on diag builds the mip-stream line
   with `starved`/`pressure`/`reserve` (`texevents.rs` L4881-4895).
7. Lighting acceptance: bob (1080 Ti) light flicker, gtaenjoyer (1060 6GB) sun
   lights — their yes/no after a build is the acceptance test for S2.
8. Shader rebuild note: replacement DXILs compile at build time
   (`apps/larp/build.rs`, dxc); any `shaders/replace/**.hlsl` edit needs a
   rebuild + package `bin\shader-replace` refresh (base + `heap-2097152` +
   `no-rt` variants).

## 5. Knob inventory (living)

| Knob | Default here | Note |
|---|---|---|
| `LARP_PIPELINE_WAIT_MS` | **8 (v2.0, S1)** | `0` = old selection; garbage → default + warn (`make.rs:373-428`) |
| `LARP_PRELOAD_THREADS` / `_CPU` | formula | **steady (in-game) count only** since v2.0; series-s.cmd forces 2 (Pascal shield) |
| `LARP_HOLD_THREADS` | hold formula, ≥ steady | menu-hold worker count (v2.0, S1); same vocabulary as PRELOAD |
| `LARP_SHADER_LOOP_LIMIT` | per-stage 128/258/4096 (pixel/mesh/compute); env overrides all | museum: 16 = confetti (E8); abort semantics E12 |
| `LARP_LOOP_REPORT` | off | enumerate limit-hit programs (diag) |
| `LARP_SHADOW_LIFT` | **0.45 on non-RT**, 0 on RT; series-s sets 0.2 | `planes.rs:105-133` |
| `LARP_HALF_SHADOW` | off | parity shimmer by design when on |
| `LARP_NVIDIA_SHADOW_REPLACE` | auto-skip on NV 616-620 | `shader_replace.rs:710-734` |
| `LARP_SHADER_REPLACE` | package folder | `0` = all translated (A/B bisect) |
| `LARP_LEAVE_OUT` | unset | family A/B isolation (deney cmd'ler) |
| `LARP_EXPOSURE` / `exposure` | 0 | live EV offset `planes.rs:139-151` |
| `--stream-budget` / `menu_style.ini stream_budget` / options.ini | title console constant (X 6236 / S 3977 MB) | only ever **lowers** title pool + 10 category budgets (`pager.rs` L189-227) |
| `--card-budget` / `card_budget` | system budget | caps cardmem budget → target/reserve/place-limit |
| `texture_detail` / `LARP_TEXTURE_DETAIL` | full (0 drop) | band drop 0–2 (`hooks.rs` L1941) |
| `LARP_ALIAS_SHARE` | auto: share iff budget < 11 GiB | `cardmem.rs` L307-327 |
| `LARP_MESH_EMUL_RING_MB` | 80 MiB ≤10 GiB else 160 | `mesh_emul.rs` L22-24 |
| `LARP_DSTORAGE_WORKERS` / `_STAGING_MB` | logical cores / 32 | decode pool (`dstorage.rs` L449, L363) |
| `LARP_KEPT_CHECK` etc. | off (diag builds) | premise verifiers |
| `LARP_MESH_EMUL_INDIRECT_GROUPS`, `LARP_DENORMALS`, `LARP_PRIORITY_BOOST` | see GTX_EDITION §2 | launch.ps1 whitelist |
| `LARP_D3D12_DRED` | off | **in our tree** (`host.rs` L2794): names the faulting command/address on device removal — S4 runs carry it (E23-b) |
| `LARP_STACKS_AT_KILL` / `LARP_TITLE_WATCHDOG` | off / on | **in our tree** (`crash.rs` L390, `run.rs` L695): freeze diagnosis pair |
| `LARP_BYTE_VIEWS` / `LARP_AGILITY` | on / on | **in our tree**: `0` = element-wise views / Windows' own D3D12 runtime (device-removal bisect, E23-b) |
| `stream_budget` (options.ini) | package = `default` | already honoured (`run.rs` L683); upstream 8-12 GB advice = `2500` (E23-d) — A/B next field run |
| `frame_rate` (options.ini) | package = `60` | pacing target; A/B `30` on this machine (E23-d) |
| `LARP_KEPT_MIPS_MB`, `LARP_KEEP_DRAWN_PIPELINES`, `LARP_HEAP_FIRST_LANE`, `LARP_NO_LIVE_QUADS`, `LARP_AUDIO_LOCK` | **not in tree** | upstream knobs of the S10 port queue (E23-c) |

## 6. Subsystem maps (agent reports)

### 6.1 VRAM / texture streaming (agent B, 2026-12-09)

**Architecture (one line each):**
| Concern | Module |
|---|---|
| Budget/target/reserve policy ("the brain") | `crates/larp-gpu/src/cardmem.rs` |
| Kept-texture cache + v1.5 trim | `crates/larp-gpu/src/mips.rs` (`Store`) |
| Streamed-texture heap pool (64 MiB D3D12MA) | `crates/larp-gpu/src/texheap.rs` |
| Title stream-pool replacement (stream_budget) | `crates/larp-gpu/src/pager.rs` |
| Mip-streaming title functions replaced whole | `apps/larp/src/mips.rs` |
| Band (mip level) selection hook | `apps/larp/src/hooks.rs` (`stream_band` L1925-1974) |
| Placed-view registry / uploads / `larp-textures` thread | `crates/larp-gpu/src/texevents.rs` |
| Async read + zlib/BCPack decode | `crates/larp-hle/src/modules/dstorage.rs` |
| Per-pool VRAM accounting (14 pools) | `crates/larp-gpu/src/hostmem.rs` |

**Key policy facts (why the system behaves as it does):**
- The layer **never steps the title's stream budget down at runtime**
  (`cardmem.rs` L32-38): an earlier attempt made the title retry refused loads
  tens of thousands of times per frame. Runtime relief = kept-cache drops +
  `may_place` gating only.
- Trim invariant (`mips.rs` L153-174, L1675-1702): drop until
  `heap_free(+going 3 frames) ≥ used + reserve − target`. Measures **heap free
  space**, not the OS figure. No budget figures ⇒ drop everything kept.
- v1.5 (`mips.rs` L1704-1725): among the **32 oldest** kept, drop the **largest**.
- v1.3 (`cardmem.rs` L147-157): reserve on ≤12 GiB = `clamp(budget/8, 768 MiB, 2 GiB)`.
- Heaps return to the system only when **empty** (`texheap.rs` L165-170) ⇒
  apparent VRAM stays reserve-high by design.
- **No D3D12 residency management anywhere** (zero `Evict`/`MakeResident`
  matches): past the system budget Windows spills to shared memory ⇒
  seconds-long stalls, then device removal (`cardmem.rs` L5-9).
- Upload path is async (dstorage workers → detile on worker → upload ops drained
  at submission), **except** the `Maker::Drain` fallback when >256 MiB queued
  (`texevents.rs` L104-107) and loaded textures (detile sync at place).

**Ranked suspects (agent B):** trim invariant vs OS usage (#1), v1.5 largest-drop
(#2), v1.3 reserve (#3), static-only stream_budget (#4), drain-side sync detile
(#5), swizzle shortcut (#6), kept-store premises (#7), fail-open `may_grow` (#8),
place_limit 80 % / 4 GiB windows (#9), min-mip clamp bookkeeping (#10), no
residency management (#11), band-hook table fidelity (#12).

### 6.2 Lighting / GI / shadows (agent A, 2026-12-09)

**The six gather families** (`shaders/replace/*.compute.hlsl`, all carry the
clean-miss ambient + NaN-guard + sentinel surgery; `WithFar` variants also the
neighbor fill): `3592426e3e9142d8` (Primary_GatherVBuffer_WithFar),
`aeb93e0888250bd3` (Primary_GatherVBuffer), `36f04a4ed0ad1d9b`
(GatherAlphaVBuffer_WithFar), `3d121c93c7f9a057` (GatherAlphaVBuffer),
`b58eb3ca6ee46427` (IrradianceCache_GatherVBuffer_WithFar),
`a74a0746279f960d` (IrradianceCache_GatherVBuffer).
GI record = 6×float4; elem[+2] low 8 bits of RGB555 pack, elem[+3] =
`128 | high 7 bits`.

**Reflection/trace families (sentinel-only):** `RaytraceVBuffer_*` binning set
(`08e50a38`, `8e5d070d`, `0fa0a1fc`, `381ef164`, `41d94341`, `6d7fe774`,
`be59cd59`), ScreenProbes BVH set (`f76abe01`, `d5f6125b`, `ca91c139`,
`0f9382de`, `f22a76fc`, `9ac4b1d1`, `3adb6fc8`, `306e8053`), DeferredGather
consumers (`47c46db3`, `645f9200`, `be1e7049`, `c44697c4` — header documents the
sentinel contract).

**Shadow path under no-rt:** rasterized sun cascades = replaced
`CS_ShadowRenderTiledCascades` (`191ecaed66eea3b1`, skipped on NV 616-620 unless
`LARP_NVIDIA_SHADOW_REPLACE=1`); RT shadow families (`RTShadowTrace32*` ×19,
`TraceShadowRays_*` via `trace_shadow_rays.hlsli`, `RTDistantLODLightShadow`
`b0f711280e298008`, distant temporal upsamplers `17829ac7`/`a1b20bc4`/
`afeea48b`/`e8c96235`) all stub-miss ⇒ **no RT shadows at all**; indoors lit
*only* by the gather clean-miss ambient; present-time `shadow_lift` (default
0.45 non-RT) brightens crushed shadows (`planes.rs:31-133`).

**Variant selection:** no-rt DXIL chosen when host RT tier < 1.1
(`shader_replace.rs:216-229`); wide `heap-2097152` variant when view heap is 2^21
(`descriptor/host.rs:279-317`); replacements compiled 3-way at build time
(`apps/larp/build.rs:167-171`). Loop-limit instrumentation only on **translated**
programs (`larp-shader/src/emit/lower.rs:14707-14775`); the 64 hand replacements
implement the console's own caps.

**Findings (ranked):** A = 0.175-not-0.35 ambient (E10); B = neighbor-fill
encoding mismatch (E11); C = abort-without-stores truncation (E12); D = night
dispatch load + 4096-iter walk tails; E = constant gray ambient + lift wash;
F = half-shadow parity shimmer; G = NV 616.x cascade fallback; H = inert NaN
guard (E13); I = v1.3 already fixed the zero-element UAV flicker (`008a92f`).

### 6.3 Frame pacing / stalls (agent C, 2026-12-09)

**Frame flow:** title drives its own loop through the console frame-timing device
(`frame.rs` tick clock: origin event begins a frame, flip event gates present;
absolute ticks, lateness never accumulates). Threads: update (`ingame_tick`,
Reflex sleep) → render (`frame_post_frame_token`) → submit (queue + present).
Recording threads' lists submit **sent ahead** (`host.rs late()`); present copies
the title texture into the swap chain (`host.rs Host::present :13237-13471`,
`Present(0, tearing)`); with FG on, `dlssfg.rs::present` takes over and the
**pacer thread** (:1823-1876) spaces generated pictures from an anchor taken when
the GPU *made* the first one (#186). FPS/judder metered in the presenter: the
5-second **"times between presents … change from one to the next"** line is the
primary judder metric (`host.rs:12849-12874`).

**Wait-path selection (`make.rs ready() :334-366`):**
1. `LARP_PIPELINE_WAIT_MS` set → `wait_budgeted` (worker-only wait, never compiles
   on title thread; `dropped_once` guard #335 re-waits in full next time).
2. else watchdog heartbeat known (`waits_for_all`) → **unbounded** `wait_for`
   (compiles on the waiting thread; feeds watchdog). ← Ozan's runs (E14).
3. else 500 ms shared frame budget (`WAIT_BUDGET :322`) + `wait_lasting` (4 s per
   frame + 8 s bank) for once-work (hair, sky/light caches).

**Prewarm:** menu hold queues `created-pipelines.bin` (+ quad variants only for
keys in `quad-pipelines.txt`, `6a288ae`); input neutralized while held
(`gameinput.rs:756`); world entry held at `wait_until_all_made` (:946-976);
offline `larp precompile` (compute-first). Night-only variants absent from the
quad list compile on first use in play (E16-iii).

**Spike suspects (agent C triage order):** 1 first-use PSO waits in play;
2 no-rt GPU loop tails (`lower.rs:603/:14735`, hang note :6501); 3 FG pacing
(anchor shift cap `interval/4`, `catch_up` drops); 4 VRAM thrash (heap alloc +
kept-texture churn); 5 night lighting compute (classification/shadow/GI
dispatches, wave64-retry pipelines); 6 settle storms / title memory-value spin
(`queue.rs:130-175`); 7 title `Sleep(1)` pool loops (`framewaits.rs`); 8 worker
CPU contention; 9 diagnostics left on (`LARP_GPU_TIMING` forces sync submission!);
10 input feel (8 ms poll, FG +1 frame, Reflex off by default).

**Log grep kit (release/INFO):** frame line every 5 s (`fps, ms/frame … dropped
per frame: N without a host pipeline (M being made)`); judder line every 5 s;
`pipelines: every queued one is made, the title gets its input`; WARN `pipeline:
a draw or dispatch is still waiting for it`; `stall: no frame begun for N s`;
F9 panel (fps, frame-time graph, slowest 1 %, card busy %, VRAM used/target/
budget, pipelines being made); window caption 1 s. DEBUG adds settles breakdown,
mips-vs-target line, input change→present line, `LARP_CARD_TIMES` per-program
card ms.

## 7. Change log

- **v2.0 (2026-12-09) — S1 pacing shield (agent A + orchestrator line-by-line
  review).** Worker-only wait budget is now the **default**: 8 ms per frame for
  non-lasting graphics pipelines (`LARP_PIPELINE_WAIT_MS`; `0` restores the old
  selection; garbage → default + warn; `dropped_once` re-wait and the
  `lasting()`/`waits_for_all()` unbounded path untouched). Worker-count split:
  `LARP_PRELOAD_THREADS`/`_CPU` now set the **steady (in-game)** count only —
  series-s.cmd's `2` stays the Pascal hang shield — while the menu-hold count
  returns to the `hold_workers_for()` formula (12 on Ozan's rig) unless
  `LARP_HOLD_THREADS` overrides it (clamped ≥ steady so the shield can never
  shrink). Boot log gained `steady_from`/`hold_from` fields. Files:
  `crates/larp-gpu/src/pipeline/make.rs` (+141/−33), `docs/environment-variables.md`
  (+3/−2). Evidence: 9/9 tests pass, `cargo check --workspace` EXIT=0,
  `cargo build --release -p larp` EXIT=0 (44.9 s), package `bin\larp.exe` =
  v2.0, SHA-256 `B60269C9…51D69`, EXE_MATCH=True, `larp-v20.exe` kept beside
  v17/v18/v19. **No `shaders/replace` change ⇒ no DXC-variant / shader-replace
  refresh; runtime-only change ⇒ pipeline blobs stay valid, no precompile
  needed.** Package: `bin\launch.ps1` whitelist += `LARP_HOLD_THREADS`,
  `LARP_PIPELINE_WAIT_MS`; new `series-s-deney-ring.cmd` (E26 A/B). Field plan:
  run 1 `series-s.cmd` (pacing verdict vs the E22 p99 band), run 2
  `series-s-deney-ring.cmd` (hood-quad/debris → E26 confirmation).
- **v1.9 (`857134b`, 2026-12-09) — USER_ZERO narrowed to the pixel stage.**
  Bisect verdict (E20): v1.8's all-graphics-stages gate detached character
  heads/hair over water and washed a cutscene frame on our mesh-emul path;
  v1.7 was clean of both. `user_zero_wanted` is now `host_nvidia() && stage ==
  HwStage::Ps` — #433's stale reads live in pixel programs, which keep the
  fix; vertex/mesh stages go back to plain rows until their upload side is
  proven (later strike). 2 files, +12/−4. Translation changed for Vs/Ms only;
  their blobs match the v1.6-era precompile and Ps blobs match v1.8's, so the
  refresh precompile is mostly cache hits. No `shaders/replace` change ⇒ the
  three DXC variants and `bin\shader-replace` needed no refresh (evidence:
  BUILD_EXIT=0, package exe SHA-equal to target, EXE_MATCH=True).
- **v1.8 (`24fed89`, 2026-12-09) — ported upstream #433/#2811 (NVIDIA stale
  user-data).** Internet trawl (maintainer's ask: "tek başımıza aramayalım")
  found the ecosystem had already root-caused our exact symptom class
  (larpcity #433, #2835, #1682, discussion #3333: black/flickering objects,
  texture shimmer "as if the sampled texel jumps", motion trails — NVIDIA
  only): NVIDIA drivers (gens 20–50, drivers 566–621) return **stale
  root-constant values for reads at rows the code names**, in pixel programs
  of mesh-shader pipelines. Fix: on NVIDIA graphics stages every user-data row
  reads as `row + USER_ZERO` (a host dword set to 0, root 0x10a) — a row the
  driver cannot know at compile time, which it always reads correctly.
  Ported: `shader.rs` USER_ZERO, `lower.rs` (HOST_NVIDIA, `user_zero_wanted` =
  nvidia && stage != Cs, row add in `user_at`), `mod.rs` re-exports, `draw.rs`
  root resolver returns 0 for USER_ZERO, `host.rs` vendor detect at device
  create, `shader_cache.rs` vendor in the translation cache key, test arms in
  buffer_tests/dispatch. Blob cache self-invalidates (blob name hashes the
  translated code). 8 files, +71/−4. First start after update re-translates
  once → run `precompile.cmd` before playing.
- **v1.7 (`31671f0`) — S8 `LARP_NO_SHADOWS`** (see §3 S8). Field: open-world
  13-16 → 23-26 fps; flicker/speckle remained ⇒ shadows were not the (only)
  flicker source; maintainer's reflection hypothesis stands for the rest (S9).
- **v1.6 (`d6e10e6`, 2026-12-09) — P0 lighting truth (S2-1 + S2-2).**
  Scope: exactly six files, `shaders/replace/{3592426e3e9142d8, aeb93e0888250bd3,
  36f04a4ed0ad1d9b, 3d121c93c7f9a057, b58eb3ca6ee46427, a74a0746279f960d}.compute.hlsl`
  (44 insertions / 44 deletions). Verification: 36/36 sites now `1051931443u`
  (`0x3EB33333` = 0.35f), zero `1043542835u` left; 8/8 neighbor elem2 writes
  masked `330u & 255u` (=74), elem3 169 untouched and consistent with the cell;
  zero stale `// 0.5f` comments. DXC three-variant rebuild via
  `cargo build --release -p larp` (EXIT=0): base and no-rt hashes changed for
  all six, heap-2097152 byte-identical **by construction** (the fixed blocks
  are inside `#ifdef LARP_NO_RT`, excluded from those two variants). Package
  `CNF-Larp\bin\shader-replace` refreshed from `target\shader-replace`:
  303/303 shared files SHA-256-equal after copy, 0 mismatches.
  `cargo check --workspace` EXIT=0.
  **Package leftovers flagged, NOT touched (behaviour change ⇒ separate strike):**
  `0aa7934094794dbf.compute.dxil` (+ its `heap-2097152` copy) has no source in
  the tree anymore yet was still replaced at runtime (play.log L51);
  `6871d6e4b3ac9a10.compute.interface` and `926c46bab3b86bd6.compute.interface`
  are package-only (boot log `with_interface=7` = 5 tree + 2 extras).
  Acceptance: gtaenjoyer (1060 6GB) sun/night lights, bob (1080 Ti) open-world
  flicker; measure with the §4 protocol (judder line, F9, crashes.log diff).

## 8. Side quests

- **i18n translation pipeline — ON HOLD by maintainer (2026-12-09).** Research
  landed in `docs/i18n-translation-pipeline.md` (commit `571d5dc`); decisions
  (Turkish casing, font bundling, review home) deferred until the NO:RT
  stability campaign settles. Do not start work here without a green light.
  (flash-agent research, no code touched). Headlines: locales are flat
  `locales/<tag>.json` (405 keys × 9 langs, ICU `{0}` placeholders); English
  lives twice (`en.json` + hard-coded defaults in `settings.rs`) → parity gate
  proposed; render = GDI with system fonts only (Latin: Consolas→Segoe UI→
  Tahoma; CJK: YaHei/JhengHei), silent truncation on overflow in the classic
  overlay; recommended MT = Qwen3-8B via Ollama (temp 0) with Bergamot fallback
  (NLLB excluded: CC-BY-NC vs GPL redistribution); optional bundled Noto Sans
  SC/TC subsets (~752 Han glyphs in corpus) + fonttools glyph-coverage gate.
  **Open questions for the maintainer:** (a) Turkish `to_uppercase()` gives
  `i→I` not `İ` in new-menu headings — fix casing or drop auto-upcase?
  (b) bundle fonts vs stay system-only? (c) review home: Weblate vs
  per-language `review/<lang>.json` PRs; are MT drafts accepted at all?

