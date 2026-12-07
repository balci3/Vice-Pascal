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
- Added `MeshEmulRing::record_slot0_reset` (48-byte reset instead of 384 KiB full epoch reset for `MeshEmulRun::Indirect`).
- Increased `MESH_BATCH_MAX` from `256` to `512` to reduce UAV barrier flushes.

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
