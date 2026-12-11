# vp-launcher — Vice Pascal Updater & Launcher (Windows MVP)

Standalone GUI (Rust + `eframe`/`egui`, dark theme) that keeps a **Larp
package** (the Vice Pascal D3D12 compatibility-layer distribution) up to date
from GitHub Releases and launches the game profiles.

> This crate is intentionally **not** a member of the parent `larp` workspace
> (`Cargo.toml` carries an empty `[workspace]` table). It never touches
> `crates/` or `apps/`.

## Build

```powershell
cd tools\vp-launcher
cargo build --release     # -> tools\vp-launcher\target\release\vp-launcher.exe
cargo check               # quick verification
cargo test                # protected-region unit tests
```

Windows x86-64 only (taskkill / powershell / MoveFileExW integration).

## Features (MVP)

- **Settings** — package root (the *Larp* folder holding `series-*.cmd`,
  `bin\`, `options.ini`; NOT the `game_dir` from options.ini), GitHub repo
  (`owner/repo`, default `gamingwithhomie/larp`), channel
  (`stable` = Latest release, `nightly` = newest pre-release), UI language
  TR/EN. Stored in `%APPDATA%\VpLauncher\settings.json`.
- **Release check** — GitHub Releases API: tag, assets, release notes;
  compared against `<root>\version.txt`.
- **Update via `manifest.json`** — expected release asset format:
  `{"files": {relpath: {sha256, size, url?}}, "url_base"?, "archive"?, "version"?}`.
  Delta against local sha256 hashes; only changed files are downloaded
  (HTTP `Range` resume supported), each verified with sha256.
- **Full-zip fallback** — when the release has no `manifest.json` (or it has
  no per-file URLs), the FULL zip is downloaded (optional `<zip>.sha256`
  sidecar verification), extracted, and the hash delta is still applied —
  only changed files are swapped into the live tree.
- **Atomic apply** — everything is staged in `<root>\.vp-update\stage`,
  verified, then swapped with rename-over. Locked targets (e.g. a running
  `larp.exe`) get retry + `MoveFileExW(MOVEFILE_DELAY_UNTIL_REBOOT)`; a hard
  failure rolls back from `<root>\.vp-bak` copies. Staging is deleted on
  cancel/failure so the old install always survives.
- **Protected regions (never touched, 🔒 in the UI)** — `data\`, `cache\`,
  `logs\`, `options.ini`, `bindings.ini`, `controls.ini`, `game-dir.txt`, and
  any `saves\`/`storage\` folder at any depth.
- **Launcher** — profiles discovered from the package root; `series-s` /
  `series-x` run through `bin\launch.ps1 -SeriesS|-SeriesX` when present, any
  other `*.cmd`/`*.bat` runs directly. Child stdout/stderr streams into the
  Log tab; Stop kills the whole tree (`taskkill /T /F`).
- **Verify install** — full sha256 scan against the manifest (release asset or
  the cached `<root>\.vp-update\installed-manifest.json`), corrupt/missing
  list + one-click repair.

## UI flow

Left nav: **Status / Update / Launch / Log / Settings**; content on the right.
Status shows versions + protected regions. Update shows the release card
(notes), the delta plan (changed files + sizes), per-file and per-phase
progress bars with cancel, and the verify/repair section. Launch picks a
profile and streams output to Log. Settings holds root/repo/channel/language.

## Known gaps (MVP)

See the delivery report in the parent session for the full list (no GPG
signature checks, no removal of files dropped from the manifest, single
manifest URL scheme, UTC-less local timestamps, no self-update of
vp-launcher.exe itself, zip mode needs 2x disk space transiently).
