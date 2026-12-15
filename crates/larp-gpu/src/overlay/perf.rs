//! The performance panel, in the output's top left corner
//! ([`super::show_in_corner`]): the title's frame rate and frame time over
//! the last second (with the rate frame generation presents at, while it
//! runs, in brackets after the title's) and a graph of the last frames'
//! times, the same pair
//! for the slowest hundredth and thousandth of the last minute's frames and
//! for its longest frame, how busy the card is and what a frame copies, the
//! process's and the card's memory (the card's as use / the limit of the
//! kept textures / budget), what of the card's memory each of the layer's
//! pools holds (`crate::hostmem`), and the host pipelines made and being
//! made. Toggled with F9 (`larp_hle`'s
//! gameinput), shown from the start with `LARP_PERF_OVERLAY=1`. The
//! settings menu, in the middle, shows beside it.
//!
//! Hidden, a present reads one atomic here. Shown, each of the title's
//! frames at the host's present notes its time ([`frame`]), and four times a
//! second the panel is made anew from counts kept elsewhere: atomics, the
//! frame line's per-second figures ([`second`]) and the system's memory
//! queries; no lock of the submission path is taken.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Toggles of the panel so far (`% 3`: 0 = hidden, 1 = compact FPS pill,
/// 2 = full telemetry panel); [`UNREAD`] until the environment was read.
static TOGGLES: AtomicU32 = AtomicU32::new(UNREAD);
const UNREAD: u32 = u32::MAX;

/// [`TOGGLES`], read from the environment the first time.
/// `LARP_PERF_OVERLAY=1` starts in compact mode, `2` in detailed mode.
fn toggles() -> u32 {
    let t = TOGGLES.load(Ordering::Acquire);
    if t != UNREAD {
        return t;
    }
    let stage = match std::env::var("LARP_PERF_OVERLAY").as_deref().map(str::trim) {
        Ok("2") => 2,
        Ok("") | Ok("0") | Err(_) => 0,
        Ok(_) => 1,
    };
    let _ = TOGGLES.compare_exchange(UNREAD, stage, Ordering::AcqRel, Ordering::Acquire);
    TOGGLES.load(Ordering::Acquire)
}

/// Cycles the performance HUD: Hidden -> Compact (Stage 1) -> Detailed (Stage 2) -> Hidden.
pub fn toggle() {
    toggles();
    // Under the sampler's lock, so that a panel being made as it is hidden
    // is not shown after.
    let _sampler = sampler::lock();
    if TOGGLES.fetch_add(1, Ordering::AcqRel).wrapping_add(1) % 3 == 0 {
        super::hide_corner();
    }
}

/// Swap chain presents so far, on either path (the title's frames, and
/// frame generation's own with them).
static PRESENTS: AtomicU64 = AtomicU64::new(0);

/// A swap chain present was made.
pub(crate) fn presented() {
    PRESENTS.fetch_add(1, Ordering::Relaxed);
}

/// The frame line's figures of its last second, as f32 bits (NaN before
/// the first): the card's busy share in percent, and the megabytes of title
/// memory a frame copied.
static BUSY: AtomicU32 = AtomicU32::new(u32::MAX);
static COPIED: AtomicU32 = AtomicU32::new(u32::MAX);

/// The frame line's figures of the second just counted (`host`'s meter).
pub(crate) fn second(busy_percent: f64, copied_mb: f64) {
    BUSY.store((busy_percent as f32).to_bits(), Ordering::Relaxed);
    COPIED.store((copied_mb as f32).to_bits(), Ordering::Relaxed);
}

pub(crate) use sampler::frame;

mod sampler {
    use std::collections::VecDeque;
    use std::sync::{Mutex, MutexGuard};
    use std::time::{Duration, Instant};

    use super::super::{Band, Panel, Row, Span, Tone};
    use crate::hostmem::{Place, Pool};
    use super::{BUSY, COPIED, Ordering, PRESENTS, TOGGLES, toggles};

    /// The panel's width in characters. Wide enough for Turkish/English labels
    /// plus detailed values (e.g. "derleniyor" + "12 şimdi, 85133 sırada").
    const COLUMNS: u16 = 36;
    const GRAPH: usize = COLUMNS as usize * 4;
    /// How often the panel is made anew.
    const REFRESH: Duration = Duration::from_millis(250);
    /// The frames the rate and the time are of: the last second's.
    const RATE_OVER_MS: f32 = 1000.0;
    /// The frames the lows and the longest frame are of: the last minute's.
    const LOWS_OVER_MS: f32 = 60_000.0;
    /// The lows have a figure from this many frames on.
    const LOWS_LEAST: usize = 100;
    /// The samples of the presents' count the presented rate is over (the
    /// last second's, at [`REFRESH`]).
    const PRESENT_SAMPLES: usize = 5;

    /// What the panel is made from, kept while it shows.
    pub(super) struct Sampler {
        /// The [`TOGGLES`] it was started at: shown again, it starts anew.
        toggles: u32,
        last: Instant,
        /// The last frames' times, milliseconds, oldest first.
        times: VecDeque<f32>,
        /// The times of the last [`LOWS_OVER_MS`] of frames, oldest first,
        /// and their sum.
        minute: VecDeque<f32>,
        minute_ms: f32,
        refreshed: Option<Instant>,
        /// The presents' count at the last refreshes, oldest first.
        presents: VecDeque<(Instant, u64)>,
    }

    static SAMPLER: Mutex<Option<Sampler>> = Mutex::new(None);

    pub(super) fn lock() -> MutexGuard<'static, Option<Sampler>> {
        SAMPLER.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// One of the title's frames reached the host's present (on either
    /// path).
    pub(crate) fn frame() {
        if toggles() % 3 == 0 {
            return;
        }
        let mut held = lock();
        let t = TOGGLES.load(Ordering::Acquire);
        let stage = t % 3;
        if stage == 0 {
            return;
        }
        let now = Instant::now();
        if held.as_ref().is_none_or(|s| s.toggles != t) {
            *held = Some(Sampler {
                toggles: t,
                last: now,
                times: VecDeque::with_capacity(GRAPH + 1),
                minute: VecDeque::new(),
                minute_ms: 0.0,
                refreshed: None,
                presents: VecDeque::with_capacity(PRESENT_SAMPLES + 1),
            });
        }
        let s = held.as_mut().expect("made above");
        if s.refreshed.is_some() {
            let ms = now.duration_since(s.last).as_secs_f32() * 1000.0;
            s.times.push_back(ms);
            if s.times.len() > GRAPH {
                s.times.pop_front();
            }
            s.minute.push_back(ms);
            s.minute_ms += ms;
            while s.minute.len() > 1 && s.minute_ms - s.minute[0] >= LOWS_OVER_MS {
                s.minute_ms -= s.minute.pop_front().unwrap_or(0.0);
            }
        }
        s.last = now;
        if s.refreshed.is_some_and(|at| now.duration_since(at) < REFRESH) {
            return;
        }
        s.refreshed = Some(now);
        s.presents.push_back((now, PRESENTS.load(Ordering::Relaxed)));
        if s.presents.len() > PRESENT_SAMPLES {
            s.presents.pop_front();
        }
        if stage == 1 {
            let (fps_text, gen_text, ms_text) = s.compact_metrics();
            super::super::show_corner_animated(std::sync::Arc::new(move |_w, _h, anim_t| {
                Some(paint_compact_pill(&fps_text, gen_text.as_deref(), &ms_text, anim_t))
            }));
        } else {
            let (fps_text, gen_text, ms_text) = s.compact_metrics();
            let panel = s.panel();
            super::super::show_corner_animated(std::sync::Arc::new(move |_w, _h, anim_t| {
                Some(paint_detailed_card(&panel, &fps_text, gen_text.as_deref(), &ms_text, anim_t))
            }));
        }
    }

    fn span(column: u16, text: impl Into<String>, tone: Tone) -> Span {
        Span {
            column,
            text: text.into(),
            tone,
        }
    }

    /// A span that ends at the panel's right edge.
    fn right(text: impl Into<String>, tone: Tone) -> Span {
        let text = text.into();
        span(COLUMNS.saturating_sub(larp_core::i18n::display_width(&text) as u16), text, tone)
    }

    /// Truncates `text` to at most `max_cols` display columns, adding `…` if cut.
    fn fit_label(text: &str, max_cols: u16) -> String {
        if larp_core::i18n::display_width(text) as u16 <= max_cols {
            return text.to_owned();
        }
        let mut out = String::new();
        let mut w = 0u16;
        let limit = max_cols.saturating_sub(1);
        for c in text.chars() {
            let cw = larp_core::i18n::char_width(c) as u16;
            if w + cw > limit {
                break;
            }
            out.push(c);
            w += cw;
        }
        if max_cols >= 1 {
            out.push('…');
        }
        out
    }

    /// A row of a label at the left and its value at the right, guaranteed
    /// never to overlap even with long localized labels or large counters.
    fn line(label: &str, value: impl Into<String>, tone: Tone) -> Row {
        let value = value.into();
        let val_w = larp_core::i18n::display_width(&value) as u16;
        let max_label = COLUMNS.saturating_sub(val_w.saturating_add(1));
        Row {
            band: Band::Plain,
            spans: vec![span(0, fit_label(label, max_label), Tone::Dim), right(value, tone)],
        }
    }

    /// A frame time as the rate it makes and itself, in the columns every
    /// such row shares: "<rate> fps  <time> ms", the time with a decimal
    /// under 100 ms.
    fn rate_and_time(ms: f32) -> String {
        let time = if ms < 99.95 { format!("{ms:.1}") } else { format!("{ms:.0}") };
        format!("{:>3.0} fps {time:>6} ms", 1000.0 / ms.max(0.001))
    }

    fn gb(bytes: u64) -> f64 {
        bytes as f64 / f64::from(1u32 << 30)
    }

    /// A size as the pools' rows give it: GB with a decimal from 1 GB on,
    /// else MB.
    fn size(bytes: u64) -> String {
        if bytes >= 1 << 30 { format!("{:.1} GB", gb(bytes)) } else { format!("{} MB", bytes >> 20) }
    }

    /// A pool's colour, distinct from the others' on the panel's dark
    /// ground.
    fn colour(pool: Pool) -> [u8; 3] {
        match pool {
            Pool::Streamed => [86, 156, 255],
            Pool::Textures => [255, 146, 72],
            Pool::Copies => [96, 206, 124],
            Pool::FedHeap => [236, 206, 76],
            Pool::Geometry => [184, 124, 255],
            Pool::RayTracing => [255, 98, 124],
            Pool::Bind => [80, 214, 214],
            Pool::FrameGen => [244, 124, 206],
            Pool::Sharpen => [140, 232, 176],
            Pool::Upload => [168, 196, 92],
            Pool::ReadBack => [204, 164, 126],
            Pool::Diagnostics => [164, 164, 196],
            Pool::AliasPool => [226, 232, 120],
            Pool::MeshEmul => [116, 224, 180],
        }
    }

    /// The rate frame generation presents at, in the head.
    const GENERATED: [u8; 3] = [132, 204, 148];

    /// The free space of the layer's heaps, what is under [`ROW_LEAST`]
    /// together, and the card's memory no pool names.
    const FREE: [u8; 3] = [112, 132, 162];
    const OTHER: [u8; 3] = [136, 140, 150];
    const UNNAMED: [u8; 3] = [84, 92, 110];

    /// A pool with less than this on the card has no row of its own.
    const ROW_LEAST: u64 = 64 << 20;

    /// The card's memory by the layer's pools, under the `VRAM` row: a bar
    /// of the pools and the free space of the layer's heaps stacked,
    /// largest first, and the memory no pool names after them, on a scale
    /// whose whole width is the larger of `budget` and `used` (or of what
    /// the pools hold), with a mark at the budget; then, largest first, a
    /// row for each of these of [`ROW_LEAST`] or more, its name in its
    /// colour and its size, with a bar of its share of the same scale
    /// under it; the smaller ones, whatever they are, in one row.
    fn memory(rows: &mut Vec<Row>, budget: u64, used: u64) {
        let a = crate::hostmem::now();
        let mut parts: Vec<(&str, u64, [u8; 3])> =
            a.largest(Place::Card).into_iter().map(|(p, bytes)| (p.name(), bytes, colour(p))).collect();
        if a.free[Place::Card as usize] > 0 {
            parts.push((larp_core::i18n::text("perf.heaps_free"), a.free[Place::Card as usize], FREE));
        }
        parts.sort_by_key(|&(_, bytes, _)| std::cmp::Reverse(bytes));
        let named = a.total(Place::Card);
        let unnamed = used.saturating_sub(named);
        let scale = budget.max(used).max(named).max(1);
        let share = |bytes: u64| (u128::from(bytes) * u128::from(u16::MAX) / u128::from(scale)) as u16;
        let meter = |parts: Vec<(u16, [u8; 3])>, mark: Option<u16>, thick: u8| Row {
            band: Band::Meter { parts, mark, thick },
            spans: Vec::new(),
        };
        let stacked = parts.iter().map(|&(_, bytes, c)| (share(bytes), c)).chain([(share(unnamed), UNNAMED)]).collect();
        rows.push(meter(stacked, Some(share(budget)), 4));
        if unnamed > 0 {
            let at = parts.iter().position(|p| p.1 < unnamed).unwrap_or(parts.len());
            parts.insert(at, (larp_core::i18n::text("perf.unnamed_vram"), unnamed, UNNAMED));
        }
        let small: u64 = parts.iter().filter(|p| p.1 < ROW_LEAST).map(|p| p.1).sum();
        parts.retain(|p| p.1 >= ROW_LEAST);
        if small > 0 {
            parts.push((larp_core::i18n::text("perf.smaller_pools"), small, OTHER));
        }
        for (name, bytes, c) in parts {
            // The remainder's name in the panel's dim tone: its colour is
            // dimmer, as its bar's place is.
            let tone = if c == UNNAMED { Tone::Dim } else { Tone::Rgb(c) };
            let spans = vec![span(0, name, tone), right(size(bytes), Tone::Text)];
            rows.push(Row { band: Band::Plain, spans });
            rows.push(meter(vec![(share(bytes), c)], None, 2));
        }
    }

    /// Draws a single ASCII string onto an RGBA buffer using the overlay's smoothed 10x18 font.
    fn draw_ascii(buf: &mut [[u8; 4]], bw: u32, bh: u32, mut x: u32, y: u32, text: &str, col: [u8; 3]) {
        for c in text.chars() {
            if c == ' ' {
                x += 8;
                continue;
            }
            let g = super::super::font::glyph(c);
            for (gy, row) in g.iter().enumerate() {
                let py = y + gy as u32;
                if py >= bh {
                    continue;
                }
                for (gx, &on) in row.iter().enumerate() {
                    if !on {
                        continue;
                    }
                    let px = x + gx as u32;
                    if px < bw {
                        buf[(py * bw + px) as usize] = [col[0], col[1], col[2], 255];
                    }
                }
            }
            x += 11;
        }
    }

    /// Blends a single pixel over `buf` with alpha `a` in `[0.0, 1.0]`.
    fn blend_px(buf: &mut [[u8; 4]], bw: u32, bh: u32, x: i32, y: i32, col: [u8; 3], a: f32) {
        if x < 0 || y < 0 || x >= bw as i32 || y >= bh as i32 || a <= 0.0 {
            return;
        }
        let a = a.min(1.0);
        let p = &mut buf[(y as u32 * bw + x as u32) as usize];
        for i in 0..3 {
            p[i] = (f32::from(p[i]) * (1.0 - a) + f32::from(col[i]) * a).round().clamp(0.0, 255.0) as u8;
        }
        p[3] = (f32::from(p[3]) + (255.0 - f32::from(p[3])) * a).round().clamp(0.0, 255.0) as u8;
    }

    /// Draws an anti-aliased line segment onto `buf`.
    fn draw_seg(buf: &mut [[u8; 4]], bw: u32, bh: u32, (ax, ay): (f32, f32), (bx, by): (f32, f32), thick: f32, col: [u8; 3], a: f32) {
        let (dx, dy) = (bx - ax, by - ay);
        let len2 = (dx * dx + dy * dy).max(1e-5);
        let r = thick * 0.5;
        let x0 = (ax.min(bx) - r - 1.0).floor() as i32;
        let x1 = (ax.max(bx) + r + 1.0).ceil() as i32;
        let y0 = (ay.min(by) - r - 1.0).floor() as i32;
        let y1 = (ay.max(by) + r + 1.0).ceil() as i32;
        for py in y0.max(0)..=y1.min(bh as i32 - 1) {
            for px in x0.max(0)..=x1.min(bw as i32 - 1) {
                let fx = px as f32 + 0.5;
                let fy = py as f32 + 0.5;
                let s = (((fx - ax) * dx + (fy - ay) * dy) / len2).clamp(0.0, 1.0);
                let d = ((fx - ax - s * dx).powi(2) + (fy - ay - s * dy).powi(2)).sqrt() - r;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    blend_px(buf, bw, bh, px, py, col, a * cov);
                }
            }
        }
    }

    /// Draws a bold geometric display digit/symbol (Respondent-inspired) at `(x, y)`
    /// with `scale` pixel size and a soft dark drop-shadow for readability over sunset art.
    fn draw_respondent_char(
        buf: &mut [[u8; 4]],
        bw: u32,
        bh: u32,
        x: u32,
        y: u32,
        ch: char,
        scale: u32,
        col: [u8; 3],
    ) -> u32 {
        // 5x7 bold geometric display patterns.
        let rows: [u8; 7] = match ch {
            '0' => [0b01110, 0b11011, 0b11011, 0b11011, 0b11011, 0b11011, 0b01110],
            '1' => [0b00110, 0b01110, 0b11110, 0b00110, 0b00110, 0b00110, 0b11111],
            '2' => [0b01110, 0b11011, 0b00011, 0b00110, 0b01100, 0b11000, 0b11111],
            '3' => [0b11110, 0b00011, 0b00011, 0b01110, 0b00011, 0b00011, 0b11110],
            '4' => [0b00110, 0b01110, 0b11010, 0b11010, 0b11111, 0b00010, 0b00010],
            '5' => [0b11111, 0b11000, 0b11110, 0b00011, 0b00011, 0b11011, 0b01110],
            '6' => [0b01110, 0b11000, 0b11000, 0b11110, 0b11011, 0b11011, 0b01110],
            '7' => [0b11111, 0b00011, 0b00110, 0b01100, 0b01100, 0b01100, 0b01100],
            '8' => [0b01110, 0b11011, 0b11011, 0b01110, 0b11011, 0b11011, 0b01110],
            '9' => [0b01110, 0b11011, 0b11011, 0b01111, 0b00011, 0b00011, 0b01110],
            '.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100],
            '+' => [0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000],
            _ => return 4 * scale,
        };
        let put = |buf: &mut [[u8; 4]], px: u32, py: u32, c: [u8; 3], a: u8| {
            if px < bw && py < bh {
                let dst = &mut buf[(py * bw + px) as usize];
                let sa = f32::from(a) / 255.0;
                dst[0] = (f32::from(dst[0]) * (1.0 - sa) + f32::from(c[0]) * sa) as u8;
                dst[1] = (f32::from(dst[1]) * (1.0 - sa) + f32::from(c[1]) * sa) as u8;
                dst[2] = (f32::from(dst[2]) * (1.0 - sa) + f32::from(c[2]) * sa) as u8;
                dst[3] = dst[3].max(a);
            }
        };
        for (ry, &bits) in rows.iter().enumerate() {
            for rx in 0..5u32 {
                if (bits >> (4 - rx)) & 1 == 1 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            let px = x + rx * scale + sx;
                            let py = y + ry as u32 * scale + sy;
                            put(buf, px + 1, py + 1, [14, 6, 20], 190);
                            put(buf, px, py, col, 255);
                        }
                    }
                }
            }
        }
        if ch == '.' { 3 * scale } else { 6 * scale }
    }

    /// Stage 1 (Compact) Vice Pascal FPS card: plays the embedded 30-frame Vice City
    /// palm sunset GIF behind crisp TrueType `Bahnschrift` / `Segoe UI` readouts.
    fn paint_compact_pill(fps: &str, gen_fps: Option<&str>, ms: &str, anim_t: f32) -> (u32, u32, Vec<[u8; 4]>) {
        use super::super::gdi_text::{Weight, draw_text, measure_text};
        const GIF_W: u32 = 232;
        const GIF_H: u32 = 58;
        const GIF_FRAMES: usize = 30;
        const FRAME_BYTES: usize = (GIF_W * GIF_H * 3) as usize;
        static VICE_GIF: &[u8] = include_bytes!("vice_gif.bin");
        let frame_idx = ((anim_t * 15.0) as usize) % GIF_FRAMES;
        let frame = &VICE_GIF[frame_idx * FRAME_BYTES..(frame_idx + 1) * FRAME_BYTES];
        let (w, h) = (GIF_W, GIF_H);
        let mut buf = vec![[0u8; 4]; (w * h) as usize];
        let r = 10.0f32;
        let (fw, fh) = (w as f32, h as f32);
        let pulse = (anim_t * 2.2).sin() * 0.5 + 0.5;
        for py in 0..h {
            let fy = py as f32 + 0.5;
            for px in 0..w {
                let fx = px as f32 + 0.5;
                let qx = (fx - fw * 0.5).abs() - (fw * 0.5 - r);
                let qy = (fy - fh * 0.5).abs() - (fh * 0.5 - r);
                let dist = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r;
                if dist <= 0.5 {
                    let cov = (0.5 - dist).clamp(0.0, 1.0);
                    let border = (1.0 - (dist + 1.15).abs()).clamp(0.0, 1.0);
                    let si = ((py * GIF_W + px) * 3) as usize;
                    let bg = [
                        (f32::from(frame[si]) * 0.72) as u8,
                        (f32::from(frame[si + 1]) * 0.68) as u8,
                        (f32::from(frame[si + 2]) * 0.74) as u8,
                    ];
                    let col = if border > 0.1 {
                        let gx = (fx / fw).clamp(0.0, 1.0);
                        let br = 255.0 - gx * 60.0 + pulse * 15.0;
                        let bg_c = 70.0 + gx * 120.0;
                        let bb = 160.0 + gx * 85.0;
                        [
                            (f32::from(bg[0]) + (br.min(255.0) - f32::from(bg[0])) * border * 0.82) as u8,
                            (f32::from(bg[1]) + (bg_c.min(255.0) - f32::from(bg[1])) * border * 0.82) as u8,
                            (f32::from(bg[2]) + (bb.min(255.0) - f32::from(bg[2])) * border * 0.82) as u8,
                        ]
                    } else {
                        bg
                    };
                    buf[(py * w + px) as usize] = [col[0], col[1], col[2], (242.0 * cov * super::super::overlay_alpha()) as u8];
                }
            }
        }
        let fps_w = draw_text(&mut buf, w, h, 14, 13, fps, "Bahnschrift", 30, Weight::Bold, [255, 255, 255], true);
        let _ = draw_text(&mut buf, w, h, 14 + fps_w + 5, 26, "FPS", "Bahnschrift", 14, Weight::SemiBold, [255, 220, 130], true);
        let ms_label = if let Some(g) = gen_fps { format!("{g} {ms}") } else { ms.to_owned() };
        let ms_w = measure_text(&ms_label, "Bahnschrift", 15, Weight::SemiBold);
        let _ = draw_text(&mut buf, w, h, (w as i32 - ms_w - 12).max(90), 10, &ms_label, "Bahnschrift", 15, Weight::SemiBold, [115, 240, 255], true);
        let sig = "Vice Pascal";
        let sig_w = measure_text(sig, "Segoe UI", 13, Weight::SemiBold);
        let _ = draw_text(&mut buf, w, h, (w as i32 - sig_w - 12).max(90), 31, sig, "Segoe UI", 13, Weight::SemiBold, [255, 185, 220], true);
        (w, h, buf)
    }

    fn tone_rgb(tone: Tone) -> [u8; 3] {
        match tone {
            Tone::Heading => [255, 110, 190],
            Tone::Text => [235, 232, 245],
            Tone::Dim => [165, 155, 185],
            Tone::Value => [115, 238, 255],
            Tone::Fixed => [255, 196, 95],
            Tone::Now => [120, 240, 175],
            Tone::Later => [255, 150, 120],
            Tone::Rgb(c) => c,
        }
    }

    /// Stage 2 (Detailed) Vice Pascal telemetry card: animated sunset palm header banner,
    /// rounded translucent plum-glass body, smooth frametime graph, and crisp TrueType rows.
    fn paint_detailed_card(panel: &Panel, fps: &str, gen_fps: Option<&str>, ms: &str, anim_t: f32) -> (u32, u32, Vec<[u8; 4]>) {
        use super::super::gdi_text::{Weight, draw_text, measure_text};
        const GIF_W: u32 = 232;
        const GIF_H: u32 = 58;
        const GIF_FRAMES: usize = 30;
        const FRAME_BYTES: usize = (GIF_W * GIF_H * 3) as usize;
        static VICE_GIF: &[u8] = include_bytes!("vice_gif.bin");

        let w: u32 = 344;
        let header_h: u32 = 62;
        let graph_h: u32 = 34;
        let row_h: u32 = 21;
        let bar_h: u32 = 12;

        // Calculate dynamic height from panel rows (skipping Head & Bars which we draw custom).
        let mut body_h: u32 = 10;
        let mut bars_data: Option<&[(u8, Tone)]> = None;
        for row in &panel.rows {
            match &row.band {
                Band::Head => {}
                Band::Bars(b) => bars_data = Some(b.as_slice()),
                Band::Meter { .. } => body_h += bar_h,
                Band::Rule => body_h += 6,
                Band::Plain | Band::Title | Band::Selected => body_h += row_h,
            }
        }
        let h: u32 = header_h + graph_h + body_h + 10;
        let mut buf = vec![[0u8; 4]; (w * h) as usize];

        let frame_idx = ((anim_t * 15.0) as usize) % GIF_FRAMES;
        let frame = &VICE_GIF[frame_idx * FRAME_BYTES..(frame_idx + 1) * FRAME_BYTES];
        let pulse = (anim_t * 2.2).sin() * 0.5 + 0.5;
        let r = 12.0f32;
        let (fw, fh) = (w as f32, h as f32);
        let alpha_scale = super::super::overlay_alpha();

        // Rounded card background: animated Vice sunset header + translucent dark-plum glass body.
        for py in 0..h {
            let fy = py as f32 + 0.5;
            for px in 0..w {
                let fx = px as f32 + 0.5;
                let qx = (fx - fw * 0.5).abs() - (fw * 0.5 - r);
                let qy = (fy - fh * 0.5).abs() - (fh * 0.5 - r);
                let dist = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r;
                if dist <= 0.5 {
                    let cov = (0.5 - dist).clamp(0.0, 1.0);
                    let border = (1.0 - (dist + 1.2).abs()).clamp(0.0, 1.0);
                    let bg = if py < header_h {
                        let gx = ((px * GIF_W) / w).min(GIF_W - 1);
                        let gy = ((py * GIF_H) / header_h).min(GIF_H - 1);
                        let si = ((gy * GIF_W + gx) * 3) as usize;
                        // Smooth fade into glass body on the bottom 10px of header.
                        let fade = if py + 10 > header_h {
                            (header_h - py) as f32 / 10.0
                        } else {
                            1.0
                        };
                        [
                            (f32::from(frame[si]) * 0.70 * fade + 16.0 * (1.0 - fade)) as u8,
                            (f32::from(frame[si + 1]) * 0.65 * fade + 11.0 * (1.0 - fade)) as u8,
                            (f32::from(frame[si + 2]) * 0.74 * fade + 26.0 * (1.0 - fade)) as u8,
                        ]
                    } else {
                        [16, 11, 26]
                    };
                    let col = if border > 0.08 {
                        let t = ((fx / fw) + (fy / fh) * 0.35 + pulse * 0.25).fract();
                        let br = 255.0 - t * 90.0;
                        let bg_c = 75.0 + t * 145.0;
                        let bb = 175.0 + t * 80.0;
                        [
                            (f32::from(bg[0]) + (br.min(255.0) - f32::from(bg[0])) * border * 0.80) as u8,
                            (f32::from(bg[1]) + (bg_c.min(255.0) - f32::from(bg[1])) * border * 0.80) as u8,
                            (f32::from(bg[2]) + (bb.min(255.0) - f32::from(bg[2])) * border * 0.80) as u8,
                        ]
                    } else {
                        bg
                    };
                    let base_a = if py < header_h { 244.0 } else { 226.0 };
                    buf[(py * w + px) as usize] = [col[0], col[1], col[2], (base_a * cov * alpha_scale) as u8];
                }
            }
        }

        // Header typography (Vice Pascal sunset banner).
        let fps_w = draw_text(&mut buf, w, h, 16, 13, fps, "Bahnschrift", 34, Weight::Bold, [255, 255, 255], true);
        let _ = draw_text(&mut buf, w, h, 16 + fps_w + 6, 28, "FPS", "Bahnschrift", 15, Weight::SemiBold, [255, 222, 135], true);
        let ms_label = if let Some(g) = gen_fps { format!("{g}  {ms}") } else { ms.to_owned() };
        let ms_w = measure_text(&ms_label, "Bahnschrift", 17, Weight::SemiBold);
        let _ = draw_text(&mut buf, w, h, (w as i32 - ms_w - 16).max(120), 11, &ms_label, "Bahnschrift", 17, Weight::SemiBold, [115, 242, 255], true);
        let sig = "Vice Pascal";
        let sig_w = measure_text(sig, "Segoe UI", 13, Weight::SemiBold);
        let _ = draw_text(&mut buf, w, h, (w as i32 - sig_w - 16).max(120), 34, sig, "Segoe UI", 13, Weight::SemiBold, [255, 185, 222], true);

        // Frametime bar graph.
        let gx0: u32 = 14;
        let gw: u32 = w - 28;
        let gy0: u32 = header_h + 4;
        let gh: u32 = graph_h - 8;
        // Subtle graph track background.
        for py in gy0..(gy0 + gh) {
            for px in gx0..(gx0 + gw) {
                blend_px(&mut buf, w, h, px as i32, py as i32, [34, 22, 52], 0.55);
            }
        }
        if let Some(bars) = bars_data
            && !bars.is_empty()
        {
            let n = bars.len();
            let bar_step = gw as f32 / n as f32;
            for (i, &(height_u8, tone)) in bars.iter().enumerate() {
                let bh_px = ((f32::from(height_u8) / 255.0) * (gh as f32 - 2.0)).max(1.0) as u32;
                let x_start = gx0 + (i as f32 * bar_step) as u32;
                let x_end = (gx0 + ((i + 1) as f32 * bar_step) as u32).max(x_start + 1).min(gx0 + gw);
                let col = tone_rgb(tone);
                for py in (gy0 + gh - bh_px)..(gy0 + gh) {
                    for px in x_start..x_end {
                        blend_px(&mut buf, w, h, px as i32, py as i32, col, 0.92);
                    }
                }
            }
        }

        // Telemetry rows.
        let mut cy = (header_h + graph_h + 4) as i32;
        for row in &panel.rows {
            match &row.band {
                Band::Head | Band::Bars(_) => {}
                Band::Rule => {
                    for px in gx0..(gx0 + gw) {
                        blend_px(&mut buf, w, h, px as i32, cy + 2, [255, 150, 210], 0.22);
                    }
                    cy += 6;
                }
                Band::Meter { parts, mark, .. } => {
                    // Segmented VRAM bar.
                    let bar_y = (cy + 3) as u32;
                    let mut x_acc = 0.0f32;
                    for py in bar_y..(bar_y + 5) {
                        for px in gx0..(gx0 + gw) {
                            blend_px(&mut buf, w, h, px as i32, py as i32, [40, 28, 58], 0.7);
                        }
                    }
                    for &(share_u16, col) in parts {
                        let seg_w = (f32::from(share_u16) / 65535.0) * gw as f32;
                        let sx0 = gx0 + x_acc as u32;
                        let sx1 = (gx0 + (x_acc + seg_w) as u32).min(gx0 + gw);
                        for py in bar_y..(bar_y + 5) {
                            for px in sx0..sx1 {
                                blend_px(&mut buf, w, h, px as i32, py as i32, col, 0.95);
                            }
                        }
                        x_acc += seg_w;
                    }
                    if let Some(m) = mark {
                        let mx = (gx0 + ((f32::from(*m) / 65535.0) * gw as f32) as u32).min(gx0 + gw - 1);
                        for py in bar_y.saturating_sub(1)..(bar_y + 6) {
                            blend_px(&mut buf, w, h, mx as i32, py as i32, [255, 255, 255], 0.85);
                        }
                    }
                    cy += bar_h as i32;
                }
                Band::Plain | Band::Title | Band::Selected => {
                    // Subtle row divider.
                    for px in gx0..(gx0 + gw) {
                        blend_px(&mut buf, w, h, px as i32, cy + row_h as i32 - 1, [255, 255, 255], 0.06);
                    }
                    if let Some(left) = row.spans.first() {
                        let col = tone_rgb(left.tone);
                        let _ = draw_text(&mut buf, w, h, 14, cy + 2, &left.text, "Segoe UI", 14, Weight::Normal, col, false);
                    }
                    if row.spans.len() >= 2 {
                        let right = &row.spans[row.spans.len() - 1];
                        let col = tone_rgb(right.tone);
                        let rw = measure_text(&right.text, "Bahnschrift", 14, Weight::SemiBold);
                        let _ = draw_text(&mut buf, w, h, (w as i32 - rw - 14).max(120), cy + 2, &right.text, "Bahnschrift", 14, Weight::SemiBold, col, false);
                    }
                    cy += row_h as i32;
                }
            }
        }
        (w, h, buf)
    }

    impl Sampler {
        /// Compact Stage 1 metrics: `(fps, optional_gen_fps, frame_time_ms)`.
        fn compact_metrics(&self) -> (String, Option<String>, String) {
            let each = crate::dlssfg::generated_each();
            let shown = match (self.presents.front(), self.presents.back()) {
                (Some(&(t0, c0)), Some(&(t1, c1))) if each > 0 && t1 > t0 => {
                    Some(format!("({:.0})", (c1 - c0) as f64 / t1.duration_since(t0).as_secs_f64()))
                }
                _ => None,
            };
            let (mut n, mut sum) = (0u32, 0.0f32);
            for &ms in self.times.iter().rev() {
                if sum >= RATE_OVER_MS {
                    break;
                }
                (n, sum) = (n + 1, sum + ms);
            }
            if n > 0 {
                let fps = format!("{:.0}", n as f32 * 1000.0 / sum);
                let ms = format!("{:.1} ms", sum / n as f32);
                (fps, shown, ms)
            } else {
                ("-".into(), None, "- ms".into())
            }
        }

        fn panel(&self) -> Panel {
            // The title's frames: the last second's rate, large, and its
            // frame time; after the rate, in brackets, what the swap chain
            // was given while frame generation runs.
            let each = crate::dlssfg::generated_each();
            let shown = match (self.presents.front(), self.presents.back()) {
                (Some(&(t0, c0)), Some(&(t1, c1))) if each > 0 && t1 > t0 => {
                    Some((c1 - c0) as f64 / t1.duration_since(t0).as_secs_f64())
                }
                _ => None,
            };
            let (mut n, mut sum) = (0u32, 0.0f32);
            for &ms in self.times.iter().rev() {
                if sum >= RATE_OVER_MS {
                    break;
                }
                (n, sum) = (n + 1, sum + ms);
            }
            let longest = self.times.iter().copied().fold(0.0f32, f32::max);
            let mut head = Vec::new();
            if n > 0 {
                let rate = format!("{:.0}", n as f32 * 1000.0 / sum);
                let mut after = rate.chars().count() as u16 * 2 + 1;
                head.push(span(0, rate, Tone::Heading));
                if let Some(shown) = shown {
                    let shown = format!("({shown:.0})");
                    let width = shown.chars().count() as u16;
                    head.push(span(after, shown, Tone::Rgb(GENERATED)));
                    after += width + 1;
                }
                head.push(span(after, "fps", Tone::Dim));
                head.push(right(format!("{:.1} ms", sum / n as f32), Tone::Value));
            } else {
                head.push(span(0, "-", Tone::Dim));
                head.push(span(3, "fps", Tone::Dim));
            }
            let mut rows = vec![Row { band: Band::Head, spans: head }];
            // The frames' times, a bar each, the top of the graph the
            // longest (at least 33.3 ms, a frame at 30 fps); one more than
            // half again as long as the median is a hitch.
            let mut sorted: Vec<f32> = self.times.iter().copied().collect();
            sorted.sort_by(f32::total_cmp);
            let median = sorted.get(sorted.len() / 2).copied().unwrap_or(0.0);
            let top = longest.max(1000.0 / 30.0);
            let bars = self
                .times
                .iter()
                .map(|&ms| {
                    let tone = if ms > 1.5 * median { Tone::Fixed } else { Tone::Value };
                    ((ms / top * 255.0).clamp(0.0, 255.0) as u8, tone)
                })
                .collect();
            rows.push(Row {
                band: Band::Bars(bars),
                spans: Vec::new(),
            });
            // The last minute's frames: the slowest hundredth and the
            // slowest thousandth of them, each as the mean of those
            // frames' times (at least one frame), and the longest.
            let mut slowest: Vec<f32> = self.minute.iter().copied().collect();
            slowest.sort_by(|a, b| b.total_cmp(a));
            let low = |share: f32| {
                let k = ((slowest.len() as f32 * share).ceil() as usize).max(1);
                slowest[..k].iter().sum::<f32>() / k as f32
            };
            if slowest.len() >= LOWS_LEAST {
                rows.push(line(larp_core::i18n::text("perf.1pct_low"), rate_and_time(low(0.01)), Tone::Value));
                rows.push(line(larp_core::i18n::text("perf.01pct_low"), rate_and_time(low(0.001)), Tone::Value));
                rows.push(line(larp_core::i18n::text("perf.longest"), rate_and_time(slowest[0]), Tone::Dim));
            } else {
                for key in ["perf.1pct_low", "perf.01pct_low", "perf.longest"] {
                    rows.push(line(larp_core::i18n::text(key), "-", Tone::Dim));
                }
            }
            // The card's last second, from the frame line.
            let [busy, copied] = [&BUSY, &COPIED].map(|v| f32::from_bits(v.load(Ordering::Relaxed)));
            if !busy.is_nan() {
                rows.push(line("GPU", format!("{busy:.0}%  {copied:.0} MB/frame"), Tone::Value));
            }
            // Memory: the process's private memory in the PC's physical
            // memory (`crate::host::private_resident`); the card's own memory in
            // use, the target the layer aims to stay under
            // (`crate::cardmem`) and the budget, then that memory by the
            // layer's pools ([`memory`]); and the PC's memory shared with
            // the card once it is used.
            rows.push(line("RAM", format!("{:.1} GB", gb(crate::host::private_bytes())), Tone::Value));
            if let Some(g) = crate::host::host().and_then(|h| h.video_memory_groups()) {
                let over = |group: [u64; 4]| if group[1] > group[0] { Tone::Fixed } else { Tone::Value };
                let target = crate::cardmem::figures().map_or(g[0][0], |f| f.target());
                rows.push(line("VRAM", format!("{:.1} / {:.1} / {:.1} GB", gb(g[0][1]), gb(target), gb(g[0][0])), over(g[0])));
                memory(&mut rows, g[0][0], g[0][1]);
                if g[1][1] >= 1 << 29 {
                    rows.push(line(
                        larp_core::i18n::text("perf.shared"),
                        format!("{:.1} / {:.1} GB", gb(g[1][1]), gb(g[1][0])),
                        over(g[1]),
                    ));
                }
            }
            // Host pipelines made and loaded so far; and, while any is being
            // made, those being made now and those queued behind them (the
            // queue's count holds both).
            let [made, loaded, making, waiting] = crate::pipeline::host_counts();
            rows.push(line(larp_core::i18n::text("perf.pipelines"), format!("{}", made + loaded), Tone::Value));
            if waiting > 0 {
                let queued = waiting.saturating_sub(making);
                rows.push(line(
                    larp_core::i18n::text("perf.compiling"),
                    larp_core::i18n::format("perf.compiling_detail", &[&making, &queued]),
                    Tone::Fixed,
                ));
            }
            Panel { columns: COLUMNS, rows }
        }
    }
}
