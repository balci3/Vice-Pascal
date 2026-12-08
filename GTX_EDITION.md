# larp-gtx-edition (Non-RT / Pascal & General Optimization Fork)

Experimental fork of `larp` focused on bringing up **non-RT / non-Mesh-Shader GPUs** (tested on **NVIDIA GeForce GTX 1080 Ti 11 GB, Pascal, FL 12_1**) and adding general stutter, VRAM, and frame-pacing optimizations that also benefit RTX 20/30/40/50 cards.

## What's Included

### 1. Non-RT GPU Support (64 `no-rt` Compute Shader Fallbacks)
- Added `#ifdef LARP_NO_RT` `NoRtAS` / `NoRtQuery` miss-returning stubs to all 64 DXR 1.1 compute shaders in `shaders/replace/*.compute.hlsl`.
- Eliminates pitch-black interiors and brings `refused error` pipeline count to **0** on GPUs without DXR 1.1.
- Leaves native DXR 1.1+ GPUs untouched.

### 2. Software Mesh Shader Emulation Tuning (`crates/larp-gpu/src/mesh_emul.rs`, `draw.rs`)
- Per-list `RingCursor` bump allocation (fixes neon/polygon geometry corruption).
- Lowered `LOW_VRAM_BUDGET_BYTES` from `12 GiB` to `10 GiB` so 11 GB cards (GTX 1080 Ti) receive a **160 MiB** mesh emulation ring instead of 80 MiB.
- Increased `MESH_BATCH_MAX` from `256` to `512` to reduce UAV barrier flushes.
- **Batched `MeshEmulRun::Indirect` draws:** indirect draws no longer isolate on the full ring with a per-draw slot-0 reset, ~9-11 barriers and an immediate draw each. They now take a bounded disjoint slice sized by an assumed per-record group budget (default **512 groups/record**, tunable via `LARP_MESH_EMUL_INDIRECT_GROUPS`; the emulated compute clamps its writes to the slice) and their pass-through draw joins the same deferred `mesh_batch` as direct draws: one epoch reset + one batch barrier amortized across the whole batch. Indirect executions with a large `MaxCommandCount` clamp to the full ring and isolate as before. The unconditional batch flush at `execute_indirect` entry now only runs for non-emulated kinds.
- **No-RT miss contract fix (`shaders/replace`):** the no-rt stubs now return the ray's `TMax` as the committed `t` (the translated programs treat `t >= tmax` as a miss; `t = 0` made them take the hit path at distance 0). The diagnostic `rt_counts` UAV (`u252`) is gated behind `LARP_RT_COUNTS` so replacements match the title's interface on programs that do not declare it (five replacements were refused before).
- **Launch env whitelist (`bin/launch.ps1` in the package):** `LARP_HALF_SHADOW`, `LARP_MESH_EMUL_INDIRECT_GROUPS`, `LARP_MESH_EMUL_RING_MB`, `LARP_DENORMALS`, `LARP_PRIORITY_BOOST`, `LARP_CARD_TIMES`, `LARP_SHADOW_LIFT`, `LARP_LEAVE_OUT` survive the launch-time clearing of `LARP_*` (they were silently dropped before).

### 3. Offline Pipeline Precompiler (`larp precompile`)
- Added `larp precompile [--jobs N]` CLI subcommand (`crates/larp-gpu/src/pipeline/precompile.rs`) to pre-warm `cache/pipelines` ahead of launch.
- Tested result: `93,682` pipelines processed in `26 s` (`3,600/s`), eliminating multi-second compilation freezes (`3135 ms -> ~299 ms`).

### 4. Frame-Pacing, VRAM & Threading Optimizations
- **Native Swap Chain (`host.rs`):** Keeps swap chain at title output resolution instead of expanding to 4K for the UI plane (~100–120 MB VRAM saved).
- **Zero-Stutter F9 HUD (`overlay/perf.rs`):** Uses `private_bytes()` instead of `private_resident()`.
- **Idle List Cap (`host.rs`):** Reduced `KEEP_BYTES` from `256 KiB` to `64 KiB`.
- **Denormal Float Flush (`placement.rs`):** Sets `FTZ|DAZ` (`0x8040`) on title threads (`LARP_DENORMALS=0|off|keep` to disable).
- **Wake-up Priority Boost (`placement.rs`):** Keeps Windows process wake-up priority boost enabled (`LARP_PRIORITY_BOOST=0|off` to disable).
- **NVIDIA Reflex Default Off (`reflex.rs`):** Defaults to `Off` (auto-enables when DLSS Frame Generation requires it).
- **Optional Half-Rate Shadow Maps (`LARP_HALF_SHADOW=1`):** Updates square depth-only shadow maps every other frame (off by default).

### 5. No-RT GI & Hit-Record Surgery (v1.2)
- **Clean-miss ambient:** under `LARP_NO_RT` the probe-gather shaders store a bounded uniform ambient (`0.35`) instead of re-reading the miss record as a fake hit (geometry index 16383 -> random texels / white 1.0 fallback). Removes floor speckles, backlight blowout, eye/glass glare and character blotches while keeping interiors lit (skipping these shaders entirely makes interiors pitch-black — they are the only indoor light source).
- **Full invalid sentinel hit records:** dword0 = half `-1` t with geometry/barycentrics 0, dword1 = kind `1023` only, dword2 = flags 0, across the gather and reflection-trace families, so native deferred/reflection consumers never re-read a miss as a hit.
- **Neighbor-voxel ambient fill:** the eight neighbor voxels of each probe cell receive the same ambient radiance under no-rt, so the native GI cache never blends an uninitialized (black) neighbor — kills the boiling black dither clusters on object/character edges.
- **Diagnosis launchers:** `series-s-deney*.cmd` (`LARP_LEAVE_OUT` A/B lists) isolate the reflection / deferred-gather / shadow families; the fixes above were applied only to families confirmed by those A/B runs.

## Honest Benchmark & Limitations (GTX 1080 Ti, 720p output; FSR ultra-performance internal 432x240, balanced ~742x418, quality ~853x480)
- **Cutscenes / indoor scenes (~2,000–5,000 draws/frame):** `20–44 FPS` at ultra-performance; `16–30 FPS` at quality (the clarity trade).
- **Open world (~6,000–12,000 draws/frame):** `12–22 FPS` at ultra-performance; `~15–20 FPS` at quality — GPU-bound on Pascal after the indirect mesh-emul batching.
- **v1.2 fixed:** white floor speckles, backlight blowout, eye/glass glare, character blotches and the boiling black dither clusters (clean-miss ambient + sentinel records + neighbor fill).
- **Remaining (cosmetic, resolution-bound):** fine temporal dither on posters/walls and exterior mosaic at low internal resolution (native GI temporal + FSR). Shrinks as internal resolution rises (quality, or 1080p output + quality); not a stability issue.
- **Hardware Mesh Shader + DXR 1.1 GPUs (RTX 20/30/40/50, RX 6000/7000+):** Bypass software mesh emulation and `no-rt` fallbacks automatically while benefiting from `larp precompile`, native swap chain, and thread/frame-pacing improvements.

## Build
```bash
cargo build --release -p larp
```
