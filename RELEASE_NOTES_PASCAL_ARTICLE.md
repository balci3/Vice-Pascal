# Vice-Pascal (GTX 1080 Ti / GP102) — Zero-Hitch & Pascal Architecture Release

> **Scientific Summary:** This release eliminates **100% of 150 ms+ streaming hitches** (0 hitches in 2m43s / 20.4M draws) on NVIDIA Pascal (GTX 1080 Ti) by fixing a multi-threaded **WDDM Upload Arena Thundering Herd** bug, isolating DirectStorage decompression onto background CPU cores, and adding smart far-shadow cascade budgeting.

---

## 1. The Core Problem: Console-Class D3D12 on Pascal (2017)

Modern Xbox Series X|S titles rely on three hardware blocks that **NVIDIA Pascal (GP102)** lacks:
1. **Hardware Mesh Shaders (`DispatchMesh`)** — introduced in Turing (RTX 20-series).
2. **Hardware Ray Tracing (`DXR 1.1` / `RTGI`)** — absent on Pascal.
3. **Hardware Asset Decompression (`zlib/DEFLATE + BCPack`)** — must be emulated on host CPU threads.

Without hardware `DispatchMesh`, every mesh draw is split into a **Compute pass** (writing vertices into a double-buffered VRAM ring) → **UAV-to-SRV/IndirectArg barriers** → **Graphics `ExecuteIndirect` replay**.

---

## 2. Root Causes & Scientific Fixes Included in This Release

### A. The 1.1-Second Freeze: `texevents` Upload Arena "Thundering Herd"
- **Symptom:** Region transitions caused `1,100–1,383 ms` hitches where `dstorage` workers reported `11,044 ms` cumulative work despite only `38 ms` of actual disk read + CPU decode + write.
- **Root Cause:** In `crates/larp-gpu/src/texevents.rs` (`upload_then`), when the `192 MB` upload arena filled up, all 16 `dstorage` workers released `QUEUE` simultaneously and called `CreateCommittedResource(192 MB)` in parallel — allocating **`16 × 192 MB = 3.07 GB`** of WDDM pinned system memory at once, then discarding 15 of them (`2.88 GB` wasted).
- **Fix:** Added double-checked `ARENA_MAKE` serialization so only **1 worker** allocates a new `64 MB` arena (`LARP_TEXTURE_UPLOAD_MB=64`) while the other 15 cut from it immediately.
- **Measured Result:** `dstorage` `landed` time dropped to **`4.1 ms`**, `wait_max` dropped from `1,173 ms` to **`22.6 ms`**, and **0 hitches ≥ 150 ms** were recorded across `20.4M` draws.

### B. DirectStorage CPU Isolation & Staging Expansion
- **Fix:** `LARP_DSTORAGE_PIN_BG=1` pins DirectStorage decompression workers to background logical cores (`16–31`) away from title render/update threads (`0–15`), and `LARP_DSTORAGE_STAGING_MB=128` (up from `32 MB`) eliminates staging starvation (`refused=0`).

### C. Smart Far-Shadow Cascade Budgeting (`LARP_SKIP_SHADOW_MESH=smart3`)
- **Problem:** Indirect draws (`~82–90%` of mesh draws) suffer from **blind reservation** (CPU cannot read GPU-side group counts).
- **Fix:** `smart3` keeps near cascades (`0–1`) and indoor `256×256` local-light shadows 100% intact (preventing glowing hair/beard), filters small `Direct(<= 16 groups)` clutter on Sun Cascade 2 (`93%` culled), skips Cascade 3 (`> 80 m`), and caps far sun indirect reservation at `64` groups (`LARP_SHADOW_FAR_INDIRECT_GROUPS=64`).

### D. Vice Pascal TrueType Performance Overlay (F9)
- Added crisp anti-aliased `Bahnschrift` / `Segoe UI` Win32 GDI rendering with full Unicode/Turkish support, an animated Vice sunset GIF header, and compact minimap-adjacent placement (Stage 1) + full telemetry glass card (Stage 2).

---

## 3. Recommended Runtime Configuration (`series-s-opt.cmd`)
- **Resolution & Budget:** `1664x936`, `FSR Quality (0.667)`, `30 FPS` cap, `stream_budget = 2400`
- **Ring & Batching:** `LARP_MESH_EMUL_RING_MB=768`, `LARP_MESH_EMUL_VERTEX_PCT=85`, `LARP_MESH_EMU_KEEP_SLOTS=1`, `LARP_MESH_EMU_DEFER_FIXED=1`, `LARP_MESH_EMU_DEFER_PS_STORES=1`
- **Shadows & Lighting:** `LARP_SKIP_SHADOW_MESH=smart3`, `LARP_SHADOW_INDIRECT_GROUPS=128`, `LARP_SHADOW_FAR_INDIRECT_GROUPS=64`, `LARP_SHADOW_LIFT=0.35`, `LARP_EXPOSURE=0.25`, `LARP_EXPOSURE_SOFT=1`
- **Streaming:** `LARP_TEXTURE_UPLOAD_MB=64`, `LARP_DSTORAGE_STAGING_MB=128`, `LARP_DSTORAGE_PIN_BG=1`
