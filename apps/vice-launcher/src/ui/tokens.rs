use egui::{Color32, CornerRadius, Stroke, Visuals};

use crate::core::config::ThemePreference;

pub const CARD_RADIUS: f32 = 12.0;
pub const BTN_RADIUS: f32 = 8.0;
pub const CONTROL_HEIGHT: f32 = 38.0;
pub const CTA_HEIGHT: f32 = 46.0;
pub const SIDEBAR_WIDTH: f32 = 232.0;
pub const TITLEBAR_HEIGHT: f32 = 44.0;

#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
pub struct ThemeTokens {
    pub is_dark: bool,
    pub bg_root: Color32,
    pub bg_sidebar: Color32,
    pub bg_card: Color32,
    pub bg_elevated: Color32,
    pub border: Color32,
    pub border_subtle: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,
    pub accent_cyan: Color32,
    pub accent_cyan_hover: Color32,
    pub accent_pink: Color32,
    pub accent_pink_hover: Color32,
    pub on_accent: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub error: Color32,
}

impl ThemeTokens {
    pub fn dark() -> Self {
        Self {
            is_dark: true,
            bg_root: Color32::from_rgb(11, 13, 18),        // #0B0D12
            bg_sidebar: Color32::from_rgb(15, 19, 28),     // #0F131C
            bg_card: Color32::from_rgb(21, 25, 38),        // #151926
            bg_elevated: Color32::from_rgb(29, 35, 53),    // #1D2335
            border: Color32::from_rgb(38, 45, 66),         // #262D42
            border_subtle: Color32::from_rgba_unmultiplied(255, 255, 255, 16),
            text_primary: Color32::from_rgb(248, 250, 252),// #F8FAFC
            text_secondary: Color32::from_rgb(148, 163, 184), // #94A3B8
            text_muted: Color32::from_rgb(100, 116, 139),  // #64748B
            accent_cyan: Color32::from_rgb(6, 182, 212),   // #06B6D4
            accent_cyan_hover: Color32::from_rgb(34, 211, 238),
            accent_pink: Color32::from_rgb(236, 72, 153),  // #EC4899
            accent_pink_hover: Color32::from_rgb(244, 114, 182),
            on_accent: Color32::from_rgb(8, 12, 18),
            success: Color32::from_rgb(16, 185, 129),      // #10B981
            warning: Color32::from_rgb(245, 158, 11),      // #F59E0B
            error: Color32::from_rgb(239, 68, 68),         // #EF4444
        }
    }

    pub fn light() -> Self {
        Self {
            is_dark: false,
            bg_root: Color32::from_rgb(241, 245, 249),     // #F1F5F9
            bg_sidebar: Color32::from_rgb(255, 255, 255),  // #FFFFFF
            bg_card: Color32::from_rgb(255, 255, 255),     // #FFFFFF
            bg_elevated: Color32::from_rgb(226, 232, 240), // #E2E8F0
            border: Color32::from_rgb(203, 213, 225),      // #CBD5E1
            border_subtle: Color32::from_rgba_unmultiplied(15, 23, 42, 18),
            text_primary: Color32::from_rgb(15, 23, 42),   // #0F172A
            text_secondary: Color32::from_rgb(71, 85, 105),// #475569
            text_muted: Color32::from_rgb(100, 116, 139),  // #64748B
            accent_cyan: Color32::from_rgb(6, 182, 212),   // #06B6D4
            accent_cyan_hover: Color32::from_rgb(8, 145, 178),
            accent_pink: Color32::from_rgb(236, 72, 153),  // #EC4899
            accent_pink_hover: Color32::from_rgb(219, 39, 119),
            on_accent: Color32::from_rgb(255, 255, 255),
            success: Color32::from_rgb(5, 150, 105),
            warning: Color32::from_rgb(217, 119, 6),
            error: Color32::from_rgb(220, 38, 38),
        }
    }

    pub fn resolve(pref: ThemePreference, system_dark: bool) -> Self {
        match pref {
            ThemePreference::System => {
                if system_dark {
                    Self::dark()
                } else {
                    Self::light()
                }
            }
            ThemePreference::Dark => Self::dark(),
            ThemePreference::Light => Self::light(),
        }
    }

    pub fn apply_to_ctx(&self, ctx: &egui::Context) {
        let mut visuals = if self.is_dark {
            Visuals::dark()
        } else {
            Visuals::light()
        };

        visuals.panel_fill = self.bg_root;
        visuals.window_fill = self.bg_card;
        visuals.extreme_bg_color = self.bg_elevated;
        visuals.faint_bg_color = self.bg_sidebar;

        visuals.widgets.noninteractive.bg_fill = self.bg_card;
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, self.text_primary);
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, self.border);
        visuals.widgets.noninteractive.corner_radius = CornerRadius::same(BTN_RADIUS as u8);

        visuals.widgets.inactive.bg_fill = self.bg_elevated;
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, self.text_primary);
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, self.border);
        visuals.widgets.inactive.corner_radius = CornerRadius::same(BTN_RADIUS as u8);

        visuals.widgets.hovered.bg_fill = self.bg_elevated;
        visuals.widgets.hovered.fg_stroke = Stroke::new(1.2_f32, self.accent_cyan);
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, self.accent_cyan);
        visuals.widgets.hovered.corner_radius = CornerRadius::same(BTN_RADIUS as u8);

        visuals.widgets.active.bg_fill = self.accent_cyan;
        visuals.widgets.active.fg_stroke = Stroke::new(1.2_f32, self.on_accent);
        visuals.widgets.active.corner_radius = CornerRadius::same(BTN_RADIUS as u8);

        visuals.selection.bg_fill = self.accent_cyan.linear_multiply(0.28);
        visuals.selection.stroke = Stroke::new(1.0_f32, self.accent_cyan);

        ctx.set_visuals(visuals);
    }
}
