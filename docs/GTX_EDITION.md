# larp-gtx-edition (Non-RT / Pascal & General Optimization Fork)

Experimental fork of `larp` focused on bringing up **non-RT / non-Mesh-Shader GPUs** (tested on **NVIDIA GeForce GTX 1080 Ti 11 GB, Pascal, FL 12_1**) and adding general stutter, VRAM, and frame-pacing optimizations that also benefit RTX 20/30/40/50 cards.

## v2.12.2 (2026-12-12) — the smooth-chain release

- **Field-verified smooth chain.** 720p output + internal FSR at scale 1 + internal frame generation OFF + Lossless Scaling (LSFG 3.1 ×2, performance mode) + the tight ring reserve measured **14-15 rendered fps with a 95 ms worst frame** on the daytime town horizon of a GTX 1080 Ti — the same view previously spiked to 2 s. INSTALL.md §4c carries the recipe and the rule: one spatial upscaler and one frame generator per chain.
- **Tight ring reserve by default** (`LARP_MESH_EMU_TIGHT_RESERVE=1` in PLAY.cmd): legacy mesh-emulation slices are sized by the emitter's proven write ceiling instead of the D3D12 spec maxima, halving ring wraps and flush resets.
- **Never set the upscaler fully off:** the title's FSR4 shipping configuration asserts on non-1080p outputs and crashes; use FSR scale 1 / native mode instead.
- Shipped executable `C8CEE5AC` (includes the shadow-skip family, stall cap, upload arena, tight reserve; the quarantined epoch-share experiment is NOT in this build).

## v2.12 (2026-12-11) — the playable Pascal preset, one-click install

- **Field-verified playable.** With the S28 preset (`LARP_SKIP_SHADOW_MESH=far`, 128 MiB upload arena, 32 ms pipeline retry cap) a GTX 1080 Ti runs the open world at **22 fps / 45 ms** outdoors (10 fps / 95 ms without the shadow skip), 16-22 fps indoors, **16 fps at night**; %1-low frame time fell from 1855 ms to 418 ms in the same scenes. `PLAY.cmd` ships exactly this preset.
- **The 3.5 s stall, capped.** A first-seen graphics pipeline that missed the warm cache used to be compiled on the title thread at its next ask (one 3533 ms mono-frame measured). `LARP_PIPELINE_RETRY_WAIT_MS` caps that later wait per frame and leaves the compile to the workers; `32` ships in the preset, unset keeps the old behaviour.
- **One-click install.** `PLAY.cmd` asks once for the game's exe (drag & drop), remembers it in `play-path.txt`, writes the game folder into `options.ini` and starts borderless with the preset. `INSTALL.md` covers extraction, first start, F10 settings, logs and rollback. `PLAY.cmd -Lite` (v2.12.1) stacks `LARP_SKIP_SHADOW_MESH=1` + `LARP_HALF_SHADOW=1` for cards weaker than the 1080 Ti, with FSR Performance / FG 2x guidance in INSTALL.md §4b.
- **Extract OUTSIDE the game folder.** The layer refuses caches under any folder tree marked by a `.larp-root` file (a larp source tree). GitHub's auto-generated *Source code* zips contain that marker — **use the binary release zip** (`Vice-Pascal-2.12.zip`), never the source archive, and never inside the game directory.
- **One exe.** `bin\larp.exe` is the only executable shipped; rollback = keep the previous release folder and swap back.

## v2.11 (2026-12-11) — character models restored on mesh-emulating hosts

- **The body-killer, found and fixed.** A constant collision: upstream #433's user-data zero (`USER_ZERO = 0x10a`) shared its code with the mesh-emulation ring's slice capacity (`USER_MESH_MAX_VERTS = 0x10A`, present since v1.7). The host user-data resolver answered the emulated mesh compute shader's capacity query with 0, so every emulated character draw was submitted with 0 primitives since v1.8 — the draw ran and was counted, nothing rasterized. One-line fix (the zero is now gated to non-compute reads; #433's pixel-side intent and the no-mesh-host crash fix are untouched). Bodies, uniforms, badges, patches and crowds render again on Pascal.
- **Oracles added.** A mesh-drop census (per-branch drop counters, `mesh-drop census:` lines in the log) and a plan-feed census (classifies how the semantic unpack plan feeds every pixel input; a full offline sweep of 24,437 real mesh-emul pipeline pairings found zero misfeeds).
- **Launchers.** `play-stable.cmd` = the verified playable configuration (legacy interpolation + legacy semantic path). `play-experimental.cmd` = the new semantic / native-interp / multipass path (artifacts tracked, see below). `precompile.cmd` warms the pipeline cache offline before first play. `series-s-isolateA/B.cmd` isolate single toggles for v2.11.1 verification.
- **Rollback.** `bin\larp-v210.exe` is the previous field-verified build; copy it over `bin\larp.exe` to roll back.
- **Display mode.** `Alt+Enter` toggles borderless fullscreen in game (the layer owns the key; DXGI's own is disabled); `LARP_DISPLAY_MODE=borderless|windowed` sets it at start and the shipped launchers start borderless. The swap chain keeps the title's output size and stretches to the window, so borderless fills the monitor without bars.
- **Cascade-selective shadow skip (S28, experimental).** `LARP_SKIP_SHADOW_MESH` gates emulated mesh draws into depth-only shadow targets by cascade: `far` (default recommendation) keeps the near sun cascades 0-1 (characters, vehicles, streets) and the local 1536² target, skipping the far cascades — the reference project measured -40.7 % shadow draws. `1` skips all shadow mesh draws, `keep=N` keeps cascades `0..N`; unset keeps the frozen legacy path. `series-s-shadow.cmd` ships it at `far`; the run's log proves the layout with a one-time `shadow_mesh_policy summary` line.
- **Pascal streaming tuning (E64, experimental).** The texture-event upload arena was a fixed 32 MiB; under heavy streaming a full arena is recreated as a new upload buffer (driver call + churn), pressuring texture loading. `LARP_TEXTURE_UPLOAD_MB` (8..512) now sizes it; default 32 MiB keeps today's behaviour. `series-s-pascal.cmd` ships it at 128 MiB with the legacy-scheme + native-interp toggles on `larp-pascal.exe` (existing exes untouched; rollback is `bin\larp-v210.exe`).

### Known issues (v2.11)

- **Experimental path (play-experimental.cmd):** mid-distance checkerboard/mosaic and magenta patches tied to the multipass export path; isolated by toggle matrix, fix planned for v2.11.1. Play on `play-stable.cmd` until then.
- **Close-up speckle / hair-strand noise:** at 720p + FSR + low LOD title settings, skin and cloth show speckle noise and hair cards show strand needles at close zoom, in every configuration including the stable one. Settings-driven (see recommended settings), not a translation regression; tracked as S22.

### Recommended settings (close-up quality)

`ped_max_texture_quality = medium+`, `lod_scale = 1.0` and `tex_lod_scale_* = 1.0` where VRAM allows, `upscaler_sharpening <= 0.15`; frame generation off if stability matters more than smoothness.

### Honest benchmark (GTX 1080 Ti, 720p + FSR balanced, story beats, v2.11)

- Officers / coffee-shop / office close-up beats: **16-44 fps** at 1.2-4.4k draws/frame on the stable path; the experimental path runs a few fps faster in open beats but carries the artifacts above.

## What's Included

### 1. Non-RT GPU Support (64 `no-rt` Compute Shader Fallbacks)
- Added `#ifdef LARP_NO_RT` `NoRtAS` / `NoRtQuery` miss-returning stubs to all 64 DXR 1.1 compute shaders in `shaders/replace/*.compute.hlsl`.
- Eliminates pitch-black interiors and brings `refused error` pipeline count to **0** on GPUs without DXR 1.1.
- Leaves native DXR 1.1+ GPUs untouched.

### 2. Software Mesh Shader Emulation Tuning (`crates/larp-gpu/src/mesh_emul.rs`, `draw.rs`)
- Per-list `RingCursor` bump allocation (fixes neon/polygon geometry corruption).
- Lowered `LOW_VRAM_BUDGET_BYTES` from `12 GiB` to `10 GiB` so 11 GB cards (GTX 1080 Ti) receive a **160 MiB** mesh emulation ring instead of 80 MiB.
- Added `MeshEmulRing::record_slot0_reset` (48-byte reset instead of 384 KiB full epoch reset for `MeshEmulRun::Indirect`).
- Increased `MESH_BATCH_MAX` from `256` to `512` to reduce UAV barrier flushes.

### 3. Offline Pipeline Precompiler (`larp precompile`)
- Added `larp precompile [--jobs N] CLI subcommand (`crates/larp-gpu/src/pipeline/precompile.rs`) to pre-warm `cache/pipelines` ahead of launch.
- Tested result: `93,682` pipelines processed in `26 s` (`3,600/s`), eliminating multi-second compilation freezes (`3135 ms -> ~299 ms`).

### 4. Frame-Pacing, VRAM & Threading Optimizations
- **Native Swap Chain (`host.rs`):** Keeps swap chain at title output resolution instead of expanding to 4K for the UI plane (~100–120 MB VRAM saved).
- **Zero-Stutter F9 HUD (`overlay/perf.rs`):** Uses `private_bytes()` instead of `private_resident()`.
- **Idle List Cap (`host.rs`):** Reduced `KEEP_BYTES` from `256 KiB` to `64 KiB`.
- **Denormal Float Flush (`placement.rs`):** Sets `FTZ|DAZ` (`0x8040`) on title threads (`LARP_DENORMALS=0|off|keep` to disable).
- **Wake-up Priority Boost (`placement.rs`):** Keeps Windows process wake-up priority boost enabled (`LARP_PRIORITY_BOOST=0|off` to disable).
- **NVIDIA Reflex Default Off (`reflex.rs`):** Defaults to `Off` (auto-enables when DLSS Frame Generation requires it).
- **Optional Half-Rate Shadow Maps (`LARP_HALF_SHADOW=1`):** Updates square depth-only shadow maps every other frame (off by default).

## Honest Benchmark & Limitations (GTX 1080 Ti, 720p + FSR Performance)
- **Close-up / indoor scenes (~1,000–2,800 draws/frame):** `16–36 FPS` (`27–61 ms`).
- **Medium scenes (~5,000 draws/frame):** `9–11 FPS` (`92–115 ms`).
- **Open world (~8,000–12,000 draws/frame):** `2–7 FPS` (`140–475 ms`) — bottlenecked by software Mesh Shader emulation on Pascal (~20–25 ms per 1,000 draws).
- **Visual caveats on non-RT GPUs:** Occasional white specular/reflection speckles on wet floors and glowing eye reflections due to missing hardware RT passes.
- **Hardware Mesh Shader + DXR 1.1 GPUs (RTX 20/30/40/50, RX 6000/7000+):** Bypass software mesh emulation and `no-rt` fallbacks automatically while benefiting from `larp precompile`, native swap chain, and thread/frame-pacing improvements.

## Build
```bash
cargo build --release -p larp
```
