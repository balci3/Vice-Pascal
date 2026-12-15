use egui::{Align, CornerRadius, Frame, Layout, Margin, RichText, Sense, Stroke, Vec2, ViewportCommand};
use egui_phosphor::regular as icons;

use crate::core::config::ThemePreference;
use super::tokens::{TITLEBAR_HEIGHT, ThemeTokens};

/// Enables Windows 11 rounded corners on a borderless HWND if supported.
pub fn apply_dwm_rounded_corners(hwnd_val: isize) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute};

    if hwnd_val == 0 {
        return;
    }
    let hwnd = HWND(hwnd_val as *mut core::ffi::c_void);
    let pref = DWMWCP_ROUND;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &pref as *const _ as *const core::ffi::c_void,
            std::mem::size_of_val(&pref) as u32,
        );
    }
}

pub fn render_titlebar(
    ctx: &egui::Context,
    tokens: &ThemeTokens,
    theme_pref: &mut ThemePreference,
) -> bool {
    let mut theme_changed = false;

    egui::TopBottomPanel::top("custom_titlebar")
        .exact_height(TITLEBAR_HEIGHT)
        .frame(
            Frame::new()
                .fill(tokens.bg_sidebar)
                .inner_margin(Margin::symmetric(14, 0)),
        )
        .show(ctx, |ui| {
            let panel_rect = ui.max_rect();

            // Subtle Rockstar-style bottom accent gradient line (Cyan -> Pink)
            let painter = ui.painter();
            let line_y = panel_rect.bottom() - 1.0;
            let segments = 24;
            for i in 0..segments {
                let t0 = i as f32 / segments as f32;
                let t1 = (i + 1) as f32 / segments as f32;
                let x0 = egui::lerp(panel_rect.left()..=panel_rect.right(), t0);
                let x1 = egui::lerp(panel_rect.left()..=panel_rect.right(), t1);
                let c = lerp_color(tokens.accent_cyan, tokens.accent_pink, t0);
                painter.line_segment(
                    [egui::pos2(x0, line_y), egui::pos2(x1, line_y)],
                    Stroke::new(1.5_f32, c.linear_multiply(0.55)),
                );
            }

            // Drag area in background
            let drag_resp = ui.interact(panel_rect, ui.id().with("titlebar_drag"), Sense::drag());
            if drag_resp.drag_started() {
                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
            }

            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;

                // Mini brand badge
                let (badge_rect, _) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
                ui.painter().rect_filled(
                    badge_rect,
                    CornerRadius::same(6),
                    tokens.accent_cyan,
                );
                ui.painter().text(
                    badge_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "VP",
                    egui::FontId::proportional(11.5),
                    tokens.on_accent,
                );

                ui.label(
                    RichText::new("VICE-PASCAL")
                        .strong()
                        .size(13.5)
                        .color(tokens.text_primary),
                );
                Frame::new()
                    .fill(tokens.accent_pink.linear_multiply(0.16))
                    .stroke(Stroke::new(1.0_f32, tokens.accent_pink.linear_multiply(0.5)))
                    .corner_radius(CornerRadius::same(5))
                    .inner_margin(Margin::symmetric(6, 2))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("LAUNCHER")
                                .size(10.0)
                                .strong()
                                .color(tokens.accent_pink),
                        );
                    });

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;

                    // Close button
                    let close_btn = ui.add(
                        egui::Button::new(
                            RichText::new(icons::X).size(15.0).color(tokens.text_secondary),
                        )
                        .fill(egui::Color32::TRANSPARENT)
                        .stroke(Stroke::NONE)
                        .min_size(Vec2::new(32.0, 28.0)),
                    );
                    if close_btn.on_hover_text("Kapat").clicked() {
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }

                    // Minimize button
                    let min_btn = ui.add(
                        egui::Button::new(
                            RichText::new(icons::MINUS).size(15.0).color(tokens.text_secondary),
                        )
                        .fill(egui::Color32::TRANSPARENT)
                        .stroke(Stroke::NONE)
                        .min_size(Vec2::new(32.0, 28.0)),
                    );
                    if min_btn.on_hover_text("Küçült").clicked() {
                        ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
                    }

                    // Theme switcher (System -> Dark -> Light)
                    let (theme_icon, theme_label) = match *theme_pref {
                        ThemePreference::System => (icons::DESKTOP, "Sistem"),
                        ThemePreference::Dark => (icons::MOON, "Koyu"),
                        ThemePreference::Light => (icons::SUN, "Açık"),
                    };
                    let theme_btn = ui.add(
                        egui::Button::new(
                            RichText::new(format!("{theme_icon} {theme_label}"))
                                .size(11.5)
                                .color(tokens.text_secondary),
                        )
                        .fill(tokens.bg_elevated.linear_multiply(0.6))
                        .stroke(Stroke::new(1.0_f32, tokens.border_subtle))
                        .corner_radius(CornerRadius::same(6))
                        .min_size(Vec2::new(72.0, 26.0)),
                    );
                    if theme_btn
                        .on_hover_text("Tema modunu değiştir (Sistem / Koyu / Açık)")
                        .clicked()
                    {
                        *theme_pref = match *theme_pref {
                            ThemePreference::System => ThemePreference::Dark,
                            ThemePreference::Dark => ThemePreference::Light,
                            ThemePreference::Light => ThemePreference::System,
                        };
                        theme_changed = true;
                    }
                });
            });
        });

    theme_changed
}

pub fn lerp_color(a: egui::Color32, b: egui::Color32, t: f32) -> egui::Color32 {
    let t = t.clamp(0.0, 1.0);
    egui::Color32::from_rgba_unmultiplied(
        (a.r() as f32 + (b.r() as f32 - a.r() as f32) * t) as u8,
        (a.g() as f32 + (b.g() as f32 - a.g() as f32) * t) as u8,
        (a.b() as f32 + (b.b() as f32 - a.b() as f32) * t) as u8,
        (a.a() as f32 + (b.a() as f32 - a.a() as f32) * t) as u8,
    )
}
