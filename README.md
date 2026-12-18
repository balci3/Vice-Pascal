# Vice-Pascal (GTX / Pascal Community Edition)

> **v2.13.1 — Zero-Hitch Release (Field-Verified on GTX 1080 Ti / GP102)**  
> Download the release binary zip from the [**Releases**](https://github.com/balci3/Vice-Pascal/releases) page — **do not** download GitHub's auto-generated *Source code* zip as your install.

A modified version of **Victory / larp**, a D3D12 compatibility layer that runs a console-class Xbox Series title natively on Windows from files the user supplies, specifically engineered and tuned for **NVIDIA Pascal (GTX 10-series)** and non-RT / non-Mesh-Shader GPUs.

**This repository contains no game files, code, or assets.** You need your own copy of the game. It is not affiliated with or endorsed by the game's developer or publisher.

- **Vice-Pascal Discord (GTX / Pascal):** https://discord.gg/hVjc3fyC77 — release drops, GTX 1080 Ti benchmarks, preset sharing, and troubleshooting.
- **Community & Backup Channel (Fluxer):** https://fluxer.gg/AIsq2bg7 — AMD/Linux testing and backup updates.
- **Engineering Wiki:** [Vice-Pascal Wiki](https://github.com/balci3/Vice-Pascal/wiki) — deep-dive into Pascal hardware limits, falsified hypotheses, and the 3-regime performance model.

---

## Quick Install & Upgrading

### Fresh Install
1. Download the latest `Vice-Pascal-*.zip` from [**Releases**](https://github.com/balci3/Vice-Pascal/releases).
2. Extract it **outside** your game folder (e.g. `C:\Vice-Pascal\`).
3. Run `configure.cmd` and point it to `game_scarlett_master.exe`.
4. *(Optional)* Run `precompile.cmd` to pre-build the shader cache.
5. Launch with **`series-s-opt.cmd`** (recommended — uses `larp-opt.exe` with all v2.13.1 Pascal optimizations enabled).

### Upgrading from v2.13.0 (Keep Saves & Shader Cache)
1. Extract the new release into a **fresh folder**.
2. Copy your existing `cache/` and `data/` folders from your old install into the new folder.
3. Run `configure.cmd` once, then launch with **`series-s-opt.cmd`**.

> **`PLAY.cmd` vs `series-s-opt.cmd`:** `PLAY.cmd` launches the stock `larp.exe` build, while `series-s-opt.cmd` launches **`larp-opt.exe`** with the full v2.13.1 zero-hitch, `smart3` shadow, and DirectStorage optimizations active.

---

## FPS Benchmarks (GTX 1080 Ti / GP102, 11 GB)

Measured on **18 December 2026** across four sessions (142 minutes total, 860 samples) with **Frame Generation OFF**, `1664×936` output (`FSR Quality 0.667`, internal `1104×624`), `30 FPS` cap, `smart3` shadows, and `stream_budget = 2400–3000`:

| Scene / Load | Median FPS | Avg FPS | Frame Time | Notes |
|---|---:|---:|---:|---|
| **Overall (C+D Combined, 860 samples)** | **20.4 FPS** | **21.2 FPS** | **47.2 ms** | `p95: 30.0 FPS` (cap), `min: 13.2`, `max: 30.8` |
| **Dense Outdoor / Traffic (6k–8k draws)** | **18–20 FPS** | — | **50–56 ms** | Street / intersection with vehicles & shadows |
| **Standard Outdoor / Storefront (4k–5k draws)** | **22–23 FPS** | — | **43–46 ms** | Verified in F9 overlay (`4480–4489` draws) |
| **Light Scenes / Interiors (<2k draws)** | **28.9 FPS** | — | **33–35 ms** | Hits the `30 FPS` cap |

- **Memory Footprint:** `VRAM ~6.6–7.8 / 8.2–10.3 GB`, `Process RAM ~10.7–11.1 GB`, `Shared RAM ~1.0–1.1 GB`.
- **Hitches:** Zero `500 ms+` streaming hitches during gameplay; rare `154–211 ms` region transitions.

| Dense Outdoor / Truck (18 FPS · 54.2 ms) | Storefront (22 FPS · 46.1 ms) |
|---|---|
| ![Truck 18 FPS](docs/screenshots/bench_truck_18fps.jpg) | ![Storefront 22 FPS](docs/screenshots/bench_storefront_22fps.jpg) |

| Street / Traffic (18 FPS · 56.1 ms) | Storefront (23 FPS · 43.0 ms) |
|---|---|
| ![Traffic 18 FPS](docs/screenshots/bench_traffic_18fps.jpg) | ![Storefront 23 FPS](docs/screenshots/bench_storefront_23fps.jpg) |

---

## What's New in v2.13.1 (Measured on GTX 1080 Ti)

| Improvement | Technical Change | Measured Impact |
|---|---|---|
| **Zero Streaming Hitches** | Fixed multi-threaded **Upload Arena Thundering Herd** (`ARENA_MAKE` double-checked lock in `texevents.rs`, `64 MB` arena) | **`0` hitches ≥ 150 ms** over 2m43s (`20.4M` draws); `dstorage wait_max` dropped `1,173 ms → 22.6 ms` |
| **DirectStorage Core Isolation** | `LARP_DSTORAGE_PIN_BG=1` pins decompression workers to background cores (`16–31`) + `128 MB` staging (`LARP_DSTORAGE_STAGING_MB=128`) | Eliminates CPU contention with title threads (`0–15`) and staging starvation (`refused = 0`) |
| **Mesh Emulation Batching** | `768 MB` ring (`85/15` vertex/index split), `KEEP_SLOTS=1`, `DEFER_FIXED=1`, `DEFER_PS_STORES=1` | **`-85%+` flushes & `-89%` barriers** (`5.8 → 59.0` draws/flush; `ps=heap=fixed=0`) |
| **Smart Far Shadows (`smart3`)** | Keeps Cascades `0–1` & indoor `256×256` local lights intact; culls `93%` of Cascade `2` small clutter; caps far sun indirect groups at `64` | Preserves hair/beard & indoor shadows with major ring-bandwidth savings |
| **Vice Pascal TrueType Overlay (F9)** | Win32 GDI anti-aliased `Bahnschrift`/`Segoe UI` HUD with animated sunset header | Stage 1 compact pill beside minimap + Stage 2 full telemetry glass card |
| **Pascal Interior Lighting** | `LARP_SHADOW_LIFT=0.35`, `LARP_EXPOSURE=0.25`, `LARP_EXPOSURE_SOFT=1` | Compensates for missing hardware RTGI bounce lighting without blowing out highlights |

---

## Known Pascal Tips
- **Alt+Tab `0x887A0006` (Device Hung):** Disable **Discord Hardware Acceleration** & **Game Overlay**, and run in `borderless` mode.
- **Do Not Set `LARP_UPSCALER=off`:** Triggers an FSR4 assertion crash; use `LARP_UPSCALER=fsr` (`scale=0.667` for Quality or `1.0` for Native).
- **Do Not Lower `stream_budget` Below `2200`:** Causes active buildings/water to unload; `2400` is the verified stability corridor on 11 GB VRAM.

---

## License
GNU General Public License v3.0 or later ([LICENSE](LICENSE)).
