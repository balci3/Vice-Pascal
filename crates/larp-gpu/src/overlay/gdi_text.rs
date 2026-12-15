//! Crisp anti-aliased TrueType text rendering onto an RGBA overlay buffer using Win32 GDI.
//! Supports full Unicode / Turkish glyphs (`ı, İ, ş, Ş, ğ, Ğ, ü, Ü, ö, Ö, ç, Ç`) with zero
//! external crate dependencies.

use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CLIP_DEFAULT_PRECIS, CreateCompatibleDC,
    CreateDIBSection, CreateFontW, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, DeleteDC, DeleteObject,
    ExtTextOutW, FF_DONTCARE, FW_BOLD, FW_NORMAL, FW_SEMIBOLD, GetTextExtentPoint32W, HBITMAP, HDC, HFONT,
    OUT_TT_PRECIS, SelectObject, SetBkColor, SetBkMode, SetTextColor, TRANSPARENT,
};

/// Font weight selector for overlay typography.
#[derive(Clone, Copy)]
pub(crate) enum Weight {
    Normal,
    SemiBold,
    Bold,
}

impl Weight {
    fn gdi(self) -> i32 {
        match self {
            Self::Normal => FW_NORMAL.0 as i32,
            Self::SemiBold => FW_SEMIBOLD.0 as i32,
            Self::Bold => FW_BOLD.0 as i32,
        }
    }
}

/// Renders `text` with an anti-aliased TrueType font (`face`, `height_px`, `weight`)
/// onto `buf` (`bw x bh` RGBA) at `(x, y)` with `col` and optional 1px dark drop-shadow.
/// Returns the rendered advance width in pixels.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_text(
    buf: &mut [[u8; 4]],
    bw: u32,
    bh: u32,
    x: i32,
    y: i32,
    text: &str,
    face: &str,
    height_px: i32,
    weight: Weight,
    col: [u8; 3],
    shadow: bool,
) -> i32 {
    if text.is_empty() || bw == 0 || bh == 0 {
        return 0;
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    let face_wide: Vec<u16> = face.encode_utf16().chain(std::iter::once(0)).collect();

    unsafe {
        let hdc: HDC = CreateCompatibleDC(None);
        if hdc.is_invalid() {
            return 0;
        }
        let hfont: HFONT = CreateFontW(
            -height_px,
            0,
            0,
            0,
            weight.gdi(),
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_TT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            windows::core::PCWSTR(face_wide.as_ptr()),
        );
        let old_font = SelectObject(hdc, hfont.into());

        let mut sz = SIZE::default();
        let _ = GetTextExtentPoint32W(hdc, &wide, &mut sz);
        let tw = (sz.cx + 4).max(1);
        let th = (sz.cy + 4).max(1);

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: tw,
                biHeight: -th, // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let hbmp: HBITMAP = match CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(b) => b,
            Err(_) => {
                SelectObject(hdc, old_font);
                let _ = DeleteObject(hfont.into());
                let _ = DeleteDC(hdc);
                return sz.cx;
            }
        };
        let old_bmp = SelectObject(hdc, hbmp.into());

        // Zero the DIB to pure black so white antialiased text produces exact coverage in green channel.
        let count = (tw * th) as usize;
        let slice = std::slice::from_raw_parts_mut(bits as *mut u32, count);
        slice.fill(0);

        SetBkMode(hdc, TRANSPARENT);
        SetBkColor(hdc, windows::Win32::Foundation::COLORREF(0));
        SetTextColor(hdc, windows::Win32::Foundation::COLORREF(0x00FF_FFFF));
        let _ = ExtTextOutW(
            hdc,
            1,
            1,
            windows::Win32::Graphics::Gdi::ETO_OPTIONS(0),
            None,
            windows::core::PCWSTR(wide.as_ptr()),
            wide.len() as u32,
            None,
        );

        // Pass 1: subtle drop shadow for readability over sunset GIF & translucent glass.
        if shadow {
            for sy in 0..th {
                let py = y + sy;
                if py < 0 || py >= bh as i32 {
                    continue;
                }
                for sx in 0..tw {
                    let px = x + sx;
                    if px < 0 || px >= bw as i32 {
                        continue;
                    }
                    let cov = ((slice[(sy * tw + sx) as usize] >> 8) & 0xFF) as f32 / 255.0;
                    if cov > 0.02 {
                        blend(buf, bw, px as u32, py as u32, [10, 4, 16], cov * 0.72);
                    }
                }
            }
        }

        // Pass 2: crisp foreground glyph.
        for sy in 0..th {
            let py = y + sy - 1;
            if py < 0 || py >= bh as i32 {
                continue;
            }
            for sx in 0..tw {
                let px = x + sx - 1;
                if px < 0 || px >= bw as i32 {
                    continue;
                }
                let cov = ((slice[(sy * tw + sx) as usize] >> 8) & 0xFF) as f32 / 255.0;
                if cov > 0.02 {
                    blend(buf, bw, px as u32, py as u32, col, cov);
                }
            }
        }

        SelectObject(hdc, old_bmp);
        SelectObject(hdc, old_font);
        let _ = DeleteObject(hbmp.into());
        let _ = DeleteObject(hfont.into());
        let _ = DeleteDC(hdc);
        sz.cx
    }
}

/// Measures `text` width in pixels with the given TrueType font.
pub(crate) fn measure_text(text: &str, face: &str, height_px: i32, weight: Weight) -> i32 {
    if text.is_empty() {
        return 0;
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    let face_wide: Vec<u16> = face.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let hdc: HDC = CreateCompatibleDC(None);
        if hdc.is_invalid() {
            return 0;
        }
        let hfont: HFONT = CreateFontW(
            -height_px,
            0,
            0,
            0,
            weight.gdi(),
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_TT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            windows::core::PCWSTR(face_wide.as_ptr()),
        );
        let old_font = SelectObject(hdc, hfont.into());
        let mut sz = SIZE::default();
        let _ = GetTextExtentPoint32W(hdc, &wide, &mut sz);
        SelectObject(hdc, old_font);
        let _ = DeleteObject(hfont.into());
        let _ = DeleteDC(hdc);
        sz.cx
    }
}

#[inline]
fn blend(buf: &mut [[u8; 4]], bw: u32, px: u32, py: u32, col: [u8; 3], a: f32) {
    let dst = &mut buf[(py * bw + px) as usize];
    let inv = 1.0 - a;
    dst[0] = (f32::from(dst[0]) * inv + f32::from(col[0]) * a).round().clamp(0.0, 255.0) as u8;
    dst[1] = (f32::from(dst[1]) * inv + f32::from(col[1]) * a).round().clamp(0.0, 255.0) as u8;
    dst[2] = (f32::from(dst[2]) * inv + f32::from(col[2]) * a).round().clamp(0.0, 255.0) as u8;
    dst[3] = (f32::from(dst[3]) + (255.0 - f32::from(dst[3])) * a).round().clamp(0.0, 255.0) as u8;
}
