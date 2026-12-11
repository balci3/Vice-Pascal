# i18n: Machine-Translation & Font Pipeline (Design)

Status: **proposal / design only** — nothing here changes code. Target audience: the
maintainer plus community translators. Scope: keeping the 9 bundled UI languages current
as English strings change each release, using *local, offline, freely-licensed* tooling.

This doc is grounded in the current tree. Paths below are real.

---

## 1. Current state (verified against the repo)

### 1.1 Locale format
One JSON file per language under `locales/`: `en.json`, `de.json`, `fr.json`, `es.json`,
`pl.json`, `pt-BR.json`, `tr.json`, `zh-CN.json`, `zh-TW.json`. Shape:

```json
{
  "tag": "tr",
  "name": "Türkçe",                 // native name shown in the F10 language menu
  "aliases": ["tr-TR", "tr-CY"],     // matched against OS locale tags for auto-detect
  "messages": { "look.heap.label": "NVIDIA gölgelendirici yığını", "...": "..." }
}
```

- `messages` is a **flat dotted-key map** (not nested). 405 keys, identical across all 9 files.
- Key prefixes name the subsystem: `advisor.`, `look.` (new settings look), `menu.`,
  `overlay.`, `perf.` (F9 panel), `pool.` (VRAM rows), `setting.<key>.label`/`.about`, `status.`.
- Placeholders are **ICU-style indexed braces only**: `{0}`, `{1}`, `{2}` (confirmed: no other
  token forms appear). Formatting is done by `larp_core::i18n::format_template`.
- Strings use typographic Unicode: curly quotes `'` `"` `"` (U+2018/201C/201D), en/em dashes
  (U+2013/2014), `€` (U+20AC), even in English (`en.json` has 2 non-ASCII code points).
  Translators must keep these; they are *not* placeholders.

### 1.2 Source of truth — there are currently TWO
The authoritative display strings live in `locales/en.json`, but the same English text is also
**hard-coded as defaults in the setting definitions** (e.g. `crates/larp-game/src/settings.rs`,
consumed in `crates/larp-hle/src/settings/menu.rs:792` via
`lookup("setting.<key>.label").unwrap_or(def.label)`). `def.label`/`def.about` are the fallback;
`en.json` normally shadows them. **Drift risk:** a code default edited without updating `en.json`
(or vice-versa) renders inconsistently. The pipeline (§4) must reconcile these; pick `en.json` as
canonical and add a parity check against the code defaults.

### 1.3 Compile step (already exists)
`crates/larp-core/build.rs` parses `locales/*.json` (its own tiny JSON parser, no serde) into a
generated `$OUT_DIR/locales.rs` as a `CATALOGS: &[Catalog]` static. Keys are emitted sorted and
looked up by `binary_search` in `crates/larp-core/src/i18n.rs`. At build time it already panics on:
empty tag/name, duplicate tags, malformed keys (only `a-z0-9_` per dot-segment), and any non-English
key with no English entry.

### 1.4 Selection & fallback chain
`i18n::initialize` resolves in order: explicit `--lang` → `LARP_LANGUAGE` env → OS preferred
languages (`GetUserPreferredUILanguages`) → English. `en`→aliases `en-US/en-GB`, `pt`→`pt-BR`,
`zh-Hant-HK`→`zh-TW`, etc. Runtime switch via the F10 menu calls `i18n::set_language`. A missing
key falls back per-key to English (`lookup_in`).

### 1.5 Rendering / font paths (three, all Windows-GDI based, NO bundled fonts)
| Path | File | How glyphs come | Faces used | Overflow behavior |
|---|---|---|---|---|
| **Classic overlay** (F9 perf panel, classic text menu) | `crates/larp-gpu/src/overlay/font.rs`, `overlay.rs` | ASCII 0x20–0x7E → hand-drawn 5×9 bitmap, Scale2x→10×18. **Everything else → per-glyph GDI rasterise** (`rasterize_unicode`) into a cached cell mask | Latin (width-1 non-ASCII, incl. Turkish accents): `Consolas`→`Segoe UI`→`Tahoma`. CJK SC: `Microsoft YaHei UI`→`YaHei`→`SimHei`. CJK TC: `Microsoft JhengHei UI`→`JhengHei`→`YaHei UI` | Grid is fixed-width: `if col + cw > panel.columns { break }` → **silent truncation, no ellipsis** |
| **New settings look** | `crates/larp-hle/src/settings/look.rs` (Canvas) | Direct GDI proportional text (`CreateFontW`/`TextOutW`, measured with `GetTextExtentPoint32W`) | `TITLE_FACE`/`HEAD_FACE`=**Bahnschrift SemiBold Condensed**, `BODY_FACE`=**Verdana**; when language starts with `zh` (`chinese` flag) **all** faces are swapped to `CHINESE_FACE`=**Microsoft YaHei UI** | `fitted()` truncates with **`…`**; `wrap()` breaks by measured pixel width (per-char for CJK) |
| **Button prompts / key caps** | `crates/larp-game/src/prompts*` | Vector contours (not bitmaps) for gamepad/keyboard labels | Letters/arrows: `Segoe UI`(bold)→`Tahoma`; symbols: `Segoe UI Symbol`→`DejaVu Sans`→`MS Gothic` | n/a (short ASCII tokens) |

CJK Simplified-vs-Traditional is chosen **once per active language** (`overlay.rs:404` and the
`chinese` flag in `look.rs:482`), not per glyph. All faces are **system fonts shipped with Windows**;
nothing is embedded. On Wine / "N" SKUs / stripped images a face can be missing → GDI draws its own
tofu (new look) or the char is skipped (classic overlay).

### 1.6 Glyph inventory of the actual corpus (drives font decisions)
Measured over `locales/*.json` messages:
- **810 distinct non-ASCII code points total.** Blocks: CJK Han **752**, Latin-1 Supplement 32,
  Latin Extended-A 15, Halfwidth/Fullwidth Forms 6, General Punctuation 3, CJK Symbols 2.
- Distinct non-ASCII per language: en 2 · de 7 · fr 13 · es 8 · pl 12 · pt-BR 17 · tr 14 ·
  **zh-CN 535** · **zh-TW 532**.
- Turkish: `İ ı ğ ş Ş ç ö ü` (U+0130/0131/011F/015E/015F/00E7/00F6/00FC) all present. (Uppercase
  Ğ U+011E is not currently used.)

**Implication:** the Latin/Turkish/European set is tiny (~50 code points) and every font in use
covers it; the only large surface is the ~752 Han glyphs — an easy subsetting target (§3).

### 1.7 Validation already in place
`crates/larp-core/src/i18n.rs` test `every_catalog_is_sorted_unique_complete_and_keeps_english_
placeholders` asserts at `cargo test`: exactly 9 catalogs, sorted+unique keys, every catalog has
all 405 keys, and **placeholder parity vs English** per key. `display_width`/`char_width`
(CJK=2, else 1) already exist for length math. The pipeline below adds only what is *missing*:
length budgets, glyph coverage, MT-review markers, and en↔code parity.

---

## 2. Local machine-translation engines

Requirement recap: offline, free license, run on Windows by a maintainer, ~405 strings per release
across en→{de,fr,es,pl,pt-BR,tr,zh-CN,zh-TW}. Small, batch, per-release.

| Engine | Offline | License (weights) | Scripting on Windows | Model size | Quality on our 9 (TR/PL/PT-BR/ZH) | Notes |
|---|---|---|---|---|---|---|
| **Ollama + Qwen2.5:7b / Qwen3:8b** (LLM, prompted) | ✅ | **Apache-2.0** | ✅ `localhost:11434` HTTP, trivial from PowerShell/Python | 4.7–5.2 GB (Q4) | **Best overall**; ZH is native-grade, TR/PL/PT-BR strong; consistency comes from glossary injection | Follows "keep `{0}`", JSON-in/out, temp 0 = reproducible. Needs a decent GPU/16 GB RAM |
| Ollama + llama3.1:8b | ✅ | Llama-3.1 **Community** (restrictive, non-OSI) | ✅ | ~4.9 GB | Good for DE/FR/ES/PL/TR; **weaker ZH** than Qwen | License is the reason to prefer Qwen here |
| **Bergamot / Firefox Translations** | ✅ | engine MPL-2.0, **models CC-BY-4.0** | ✅ `bergamot` CLI + `.must` files per pair | 40–160 MB/pair | Solid for short UI/EU text; **zh-Hans, zh-Hant, tr all supported** | Turnkey, deterministic, no LLM. Sentence-level |
| **OPUS-MT / Helsinki-NLP** (`opus-mt-en-*`) | ✅ | **Apache-2.0 / CC-BY-4.0** (check card) | ✅ transformers or CTranslate2 | 80–320 MB/pair | Decent, uneven; en→tr ~BLEU 23–42; subtitle/general-domain lean | Dedicated bilingual model per direction; `{…}` braces leak through |
| NLLB-200 (distilled 600M/1.3B) | ✅ | **CC-BY-NC-4.0 ⚠️ non-commercial** | ⚠️ transformers/CT2, Ollama ports unofficial | 600M–3.3B | Broad but research-grade; **not for production**, 512-token cap | **NC conflicts with a GPL-3 repo's redistribution** → avoid as primary |
| Argos Translate | ✅ | engine GPL-3.0; **bundled model licenses vary (many CC-BY-NC)** | ✅ Python pkg + CLI | ~per-model | Mid | Provenance of its `.argosmodel` packages is opaque re: NC |

**Recommendation**
- **Primary engine: Qwen3:8b (fallback tag `qwen2.5:7b`) via Ollama.** Apache-2.0 is clean for a
  GPL-3 project, it is the only offline option that reliably *obeys* "preserve `{0}`/`{1}`, keep
  technical terms, match glossary, return JSON", and it translates Chinese natively. Batch a whole
  language (405 short strings fit in one 8–32k context call, or ~40-string chunks) at `temperature:0`,
  `top_k:1`, and pin the model tag + a `Modelfile` so drafts are reproducible.
- **Fallback engine: Bergamot** (per-language `.must` pairs, MPL-2.0 + CC-BY-4.0, single `.exe`) as a
  no-LLM deterministic drafter — use it for high-resource EU pairs and whenever the LLM is
  unavailable/oversized, or as a second opinion to diff against. OPUS-MT via CTranslate2 is the
  alternate if you prefer per-pair bilingual models in one Python process.
- **Explicitly deprecate** NLLB-200 and Cohere Aya as primaries (CC-BY-NC ⇒ can't cleanly ship
  derived strings in a redistributable GPL project), and llama3.1 (Community license) — keep Qwen.

### 2.1 Prompt template (LLM drafter) — rules that matter
```
SYSTEM: You are a professional localiser for a PC game's settings overlay.
Translate the VALUE of each key from English to <Language, e.g. Turkish (tr)>.
RULES (non-negotiable):
1. Output ONLY valid JSON: {"key": "translation", ...}. Same keys, same order, no prose, no markdown fence.
2. Copy every {0}/{1}/{2} placeholder verbatim; never translate, rename, add, or drop them. Reorder only if the sentence needs it, keeping the SAME set.
3. Leave these terms untranslated (or per GLOSSARY): DLSS, FSR, DittoSR, NVIDIA, AMD, VRAM, MiB, MT/s, XMP, EXPO, BIOS, F9, F10, Alt+Enter, larp.exe, --lang.
4. Keep UI tone: short, sentence-case labels; neutral register; no trailing period on menu labels.
5. Keep length within ~<N> columns; expand the fewest words possible (values sit in fixed panels).
6. Preserve typographic characters already present (' " – € …).
GLOSSARY (EN -> target): <from i18n/glossary.md>
USER: <JSON object of the strings to translate>
```
Consistency across batches: prepend the glossary + a small handful of already-approved example keys
(few-shot) to every call so a term translates the same way in batch 3 as in batch 1. JSON round-trip
safety: parse the reply with a strict reader and reject on any key mismatch before anything is written.

---

## 3. Fonts & glyph coverage

### 3.1 Turkish
Needs Latin Extended-A pairs `İ/ı ğ/Ğ ş/Ş ç/Ç` plus `ö ü é â`. **All faces currently in use cover
Turkish** (Consolas, Segoe UI, Tahoma, Verdana, Bahnschrift are full Latin-1 + Extended-A), so there
is no missing-glyph risk today. Two real caveats:
- **Mixed rendering in the classic overlay:** the 5×9 bitmap font only has ASCII, so the letters `i r
  k e` of `Türkçe` come from the hand-drawn font while `ü` comes from GDI/Consolas in the same line →
  slightly inconsistent weight/width. Acceptable now, but bundling one Latin font (§3.3) removes it.
- **Turkish casing bug (flag):** the new look uppercases headings via `upper()` =
  `str::to_uppercase()`, which is **locale-independent** and maps `i`→`I` (dotless). Correct Turkish
  needs `i`→`İ` (U+0130) and `ı`→`I`. See open-questions §6.

### 3.2 CJK (简体中文 / 繁體中文)
Today: **per-glyph** fallback is chosen by `char_width`, but SC-vs-TC is a **whole-run** switch on the
active language (JhengHei for zh-TW, YaHei for zh-CN). Fallback chain is system-only. For an overlay:
- Prefer **per-glyph** resolution so a zh-CN screen with an occasional traditional-only glyph (or a
  mixed label) still renders. The classic overlay already rasterises per-glyph; keep the run-level
  SC/TC *preference* but allow the other face as a second fallback.
- **Hinting:** the classic overlay bakes each glyph into a cell-sized grey mask and blits — no
  subpixel/ClearType, deliberately, so text stays legible at the integer panel scale (`overlay.rs`
  scale via `look.scale`). If you switch to DirectWrite, disable subpixel-antialiasing (greyscale)
  over the game frame and let the existing scale factor do sizing.
- YaHei/JhengHei are the safe Windows defaults; **Noto Sans SC / Noto Sans TC** are the embeddable
  equivalents (§3.3) and are visually close.

### 3.3 Embeddable, OFL-licensed fonts + subsetting
Current design ships **zero** fonts (relies on the host). That is fine on stock Windows but breaks on
Wine/"N" editions and creates the §3.1 mixed-line. Recommended hardening (optional but low-cost):
- **Latin/EU + Turkish:** bundle **Noto Sans** (SIL OFL 1.1) — full Latin-1, Latin Extended-A, General
  Punctuation. Single weight (Regular) is enough for the overlay.
- **CJK:** bundle **Noto Sans SC** and **Noto Sans TC** subsets (OFL).
- **Subsetting tools:** `fonttools`/`pyftsubset` (`fonttools subset … --unicodes-file --no-ignore-
  missing-unicodes --layout-features='*'`) is the primary tool; `glyphhanger` (wraps pyftsubset) is an
  alternative. Because rendering is native (GDI/DirectWrite), emit **`.otf`/`.ttf`** subsets, *not*
  `woff2` (woff2 is a web-only container; GDI can't load it). Our corpus is only ~752 Han glyphs, so
  an exact-subset face lands in the low hundreds of KB (full Noto CJK is ~16 MB; measured ~594-glyph
  web subsets are ~0.25 MB, so a native OTF of the used 752 is well under ~1 MB).
- **OFL obligations:** subsets of OFL fonts stay OFL; keep an `OFL.txt` + copyright per bundled face;
  if a family declares a Reserved Font Name, ship the subset under a new name.

### 3.4 Glyph-coverage gate (fail the build on an uncovered glyph)
Add a small check (Python + fonttools, invoked from a pre-build `xtask`/script or extended
`build.rs`) that runs over the **actual** corpus:
1. Collect the union of code points from every `locales/*.json` value **plus** the English defaults in
   `crates/larp-*/src/settings.rs` (so untranslated fallbacks are covered too).
2. For each bundled face (or, pre-bundling, a manifest of the intended fallback list), read
   `TTFont.getBestCmap()` and assert every required code point is present.
3. **Fail loudly**, printing `lang / key / U+XXXX char` for each miss.
This turns "invisible CJK char on the F9 panel" and "missing Ş" into a build error, not a shipping bug.

---

## 4. Recommended pipeline (community, offline-first)

Suggested layout (additive; does not disturb the existing JSON format the code already reads):

```
locales/                 # compiled catalogs (unchanged format, still the shipped artifact)
i18n/
  glossary.md            # EN -> each language; terms that must stay consistent (kept technical terms)
  tooling/
    extract.py           # reconcile code defaults <-> locales/en.json; emit translation memory
    mt_draft.py          # Ollama(Qwen3) primary, Bergamot/OPUS fallback -> <lang>.draft.json
    validate.py          # key parity, placeholder parity, length budget, glyph coverage, MT markers
    compile.py           # (optional) draft/review -> locales/<lang>.json  [already done by build.rs]
  drafts/<lang>.draft.json
  review/<lang>.json     # human-approved overrides (source that becomes locales/<lang>.json)
```

Step-by-step, per release:

1. **Freeze source strings.** Run `extract.py`: read `locales/en.json`; cross-check against the English
   `label`/`about` defaults in `crates/larp-*/src/settings.rs` and report any key present in one and not
   the other. `en.json` is canonical; the code default is the last-resort fallback.
2. **Diff against last release** (git). Produce `added/changed.json` — only keys whose English value
   changed since the previous release tag. Translating the whole 405 each time wastes review effort.
3. **MT draft (local).** `mt_draft.py <lang>` sends the changed English strings to **Qwen3:8b via
   Ollama** with the §2.1 prompt + `i18n/glossary.md`, temp 0, JSON in/out; parse strictly; fall back to
   **Bergamot/OPUS** for any key the LLM mis-emits (invalid JSON, dropped placeholder). Output
   `drafts/<lang>.draft.json`. Mark every value with a `"@mt": true` sidecar or a leading sentinel so
   the reviewer sees it is machine-raw.
4. **Human review queue.** Community translators approve/correct the draft. Two low-friction options:
   - **Self-hosted Weblate** (GPL, reads the flat JSON, enforces placeholder & punctuation checks,
     hosts the glossary, "needs-editing" flags) — best for distributed contributors, no code edits.
   - Or plain GitHub: a labelled issue per language (`lang:tr`) + a PR that edits only
     `review/<lang>.json` (one file per language ⇒ no merge conflicts). Reviewers delete the `@mt`
     marker to signal "human-checked".
5. **Compile.** `compile.py` merges approved `review/<lang>.json` (overdrafted from `drafts/`) into
   `locales/<lang>.json` in the existing `{tag,name,aliases,messages}` shape. `build.rs` then bakes it
   into the binary as today.
6. **Validate gates (run in CI / pre-build — see §5).** Reject the release if any gate fails.
7. **Version & tag.** Stamp the release into each file (e.g. add `"source_version": "1.1.2"`) and/or a
   `locales/VERSION` line; never repurpose a key whose meaning changed — retire the old key and add a
   new one so stale drafts can't be silently reused. Contributors submit corrections without touching
   Rust by editing only `review/<lang>.json` (or Weblate) — code never changes for a wording fix.

---

## 5. Validation gates (what CI must enforce)

Already enforced today (keep): sorted+unique keys, 9 catalogs, full key set, English exists for every
key, `{n}` placeholder parity (`build.rs` + the `i18n.rs` test).

Add for the MT pipeline (new):
1. **Key parity** — `locales/<lang>.json` key set == `en.json` exactly (no extra/missing).
2. **Placeholder parity** — multiset of `{0..n}` identical to English per key (already tested; extend to
   reject *renamed* tokens like `{foo}` and duplicate `{0}{0}`).
3. **Length budget** — per key-class max `display_width` (reuse `i18n::display_width`; CJK counts 2):
   - labels/values: ≤ 24 cols; foot/hint: ≤ 32 cols; `*.about`: ≤ N×panel columns for the wrap row-height
     budget (define a table in `i18n/limits.json`). Flag over-budget strings because the classic overlay
     **silently truncates** (§1.5) and the new look hides text behind `…`.
4. **Glyph coverage** — every code point in every translated value is present in the bundled faces (or the
   declared system fallback list) — §3.4. Fails on the first uncovered char.
5. **MT-review markers** — no string still carries a `@mt`/`[MT]`/`TODO-translate` sentinel in a shipped
   `locales/*.json`; untranslated values identical to English (except whitelisted technical strings)
   are reported.
6. **No-HTML / no-stray-brace** — reject `{`/`}` that are not valid `{0..2}`; reject `<`, `>` markup a
   bad draft may introduce.
7. **en ↔ code parity** — every `setting.<key>.label/about` in the Rust defaults has an `en.json` entry
   and vice-versa (§1.2), to stop drift.
8. **JSON parse** — strict (already via `build.rs` parser); reject non-UTF-8 or BOM surprises.

---

## 6. Open questions for the maintainer

1. **Turkish uppercasing.** The new look uppercases headings/footers with locale-independent
   `str::to_uppercase()` (`look.rs:457`), which renders Turkish `i` as `I` instead of `İ`. Do we add a
   Turkish-aware casing path (`ı`/`i` special-casing for `tr`) or stop auto-uppercasing translated
   headings and store them already-cased? This affects shipped text correctness, not just the pipeline.
2. **Bundle fonts, or stay system-only?** Shipping ~1–2 MB of Noto subsets (OFL) makes rendering
   deterministic on Wine/"N" editions and fixes the §3.1 mixed-line, but adds assets + an OFL notice to
   the GPL-3 build. Keep system-font fallback as primary, or replace it? This decides whether the
   §3.4 coverage gate runs against bundled faces or an assumed Windows fallback manifest.
3. **Where does human review live, and how is authority granted?** Weblate (self-hosted, best checks,
   needs hosting) vs. GitHub `review/<lang>.json` PRs (no infra, one file per language). Related: who is
   the gatekeeper per language, and do we accept MT drafts at all, or human-only with MT as a
   suggestion? Also confirm whether CC-BY-NC tooling is truly out of bounds given the GPL-3 distribution
   (assumed yes → Qwen/Bergamot chosen), and set the per-release length budgets in `limits.json`.
