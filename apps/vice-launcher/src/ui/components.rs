use egui::{Align2, Color32, CornerRadius, Frame, Margin, RichText, Stroke, Vec2};
use egui_phosphor::regular as icons;
use std::time::{Duration, Instant};

use super::tokens::{BTN_RADIUS, CARD_RADIUS, CONTROL_HEIGHT, CTA_HEIGHT, ThemeTokens};

pub fn card_frame(tokens: &ThemeTokens) -> Frame {
    Frame::new()
        .fill(tokens.bg_card)
        .stroke(Stroke::new(1.0_f32, tokens.border))
        .corner_radius(CornerRadius::same(CARD_RADIUS as u8))
        .inner_margin(Margin::same(18))
}

pub fn primary_cta_button(
    ui: &mut egui::Ui,
    tokens: &ThemeTokens,
    text: &str,
    enabled: bool,
    min_width: f32,
) -> egui::Response {
    let fill = if enabled {
        tokens.accent_cyan
    } else {
        tokens.bg_elevated
    };
    let fg = if enabled {
        tokens.on_accent
    } else {
        tokens.text_muted
    };

    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(text).size(14.5).strong().color(fg))
            .fill(fill)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(BTN_RADIUS as u8))
            .min_size(Vec2::new(min_width, CTA_HEIGHT)),
    )
}

pub fn secondary_button(
    ui: &mut egui::Ui,
    tokens: &ThemeTokens,
    text: &str,
    min_width: f32,
) -> egui::Response {
    ui.add(
        egui::Button::new(
            RichText::new(text)
                .size(13.0)
                .strong()
                .color(tokens.text_primary),
        )
        .fill(tokens.bg_elevated)
        .stroke(Stroke::new(1.0_f32, tokens.border))
        .corner_radius(CornerRadius::same(BTN_RADIUS as u8))
        .min_size(Vec2::new(min_width, CONTROL_HEIGHT)),
    )
}

pub fn status_pill(ui: &mut egui::Ui, color: Color32, text: &str) {
    Frame::new()
        .fill(color.linear_multiply(0.15))
        .stroke(Stroke::new(1.0_f32, color.linear_multiply(0.55)))
        .corner_radius(CornerRadius::same(99))
        .inner_margin(Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.5).strong().color(color));
        });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Success,
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone)]
struct ToastItem {
    id: u64,
    kind: ToastKind,
    message: String,
    created_at: Instant,
}

pub struct ToastManager {
    next_id: u64,
    items: Vec<ToastItem>,
}

impl Default for ToastManager {
    fn default() -> Self {
        Self {
            next_id: 1,
            items: Vec::new(),
        }
    }
}

impl ToastManager {
    pub fn push(&mut self, kind: ToastKind, message: impl Into<String>) {
        let id = self.next_id;
        self.next_id += 1;
        self.items.push(ToastItem {
            id,
            kind,
            message: message.into(),
            created_at: Instant::now(),
        });
        if self.items.len() > 4 {
            self.items.remove(0);
        }
    }

    pub fn render(&mut self, ctx: &egui::Context, tokens: &ThemeTokens) {
        let now = Instant::now();
        self.items
            .retain(|item| now.duration_since(item.created_at) < Duration::from_secs(5));

        if self.items.is_empty() {
            return;
        }

        ctx.request_repaint_after(Duration::from_millis(200));

        let mut dismiss_id: Option<u64> = None;

        egui::Area::new(egui::Id::new("toast_area"))
            .anchor(Align2::RIGHT_BOTTOM, Vec2::new(-18.0, -18.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    for item in &self.items {
                        let (accent, icon) = match item.kind {
                            ToastKind::Success => (tokens.success, icons::CHECK_CIRCLE),
                            ToastKind::Info => (tokens.accent_cyan, icons::INFO),
                            ToastKind::Warning => (tokens.warning, icons::WARNING),
                            ToastKind::Error => (tokens.error, icons::X_CIRCLE),
                        };

                        Frame::new()
                            .fill(tokens.bg_card)
                            .stroke(Stroke::new(1.2_f32, accent.linear_multiply(0.75)))
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(Margin::symmetric(14, 10))
                            .show(ui, |ui| {
                                ui.set_max_width(340.0);
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(icon).size(18.0).color(accent));
                                    ui.add_space(4.0);
                                    ui.label(
                                        RichText::new(&item.message)
                                            .size(12.5)
                                            .color(tokens.text_primary),
                                    );
                                    ui.add_space(6.0);
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(icons::X)
                                                    .size(12.0)
                                                    .color(tokens.text_muted),
                                            )
                                            .fill(Color32::TRANSPARENT)
                                            .stroke(Stroke::NONE),
                                        )
                                        .clicked()
                                    {
                                        dismiss_id = Some(item.id);
                                    }
                                });
                            });
                    }
                });
            });

        if let Some(id) = dismiss_id {
            self.items.retain(|i| i.id != id);
        }
    }
}

#[derive(Debug, Clone)]
pub enum ConfirmAction {
    StartUpdate,
    FixForbiddenSettings,
}

#[derive(Debug, Clone)]
pub struct ConfirmDialogState {
    pub title: String,
    pub body: String,
    pub confirm_label: String,
    pub action: ConfirmAction,
}

pub fn render_confirm_modal(
    ctx: &egui::Context,
    tokens: &ThemeTokens,
    modal: &mut Option<ConfirmDialogState>,
) -> Option<ConfirmAction> {
    let state = modal.as_ref()?.clone();
    let mut triggered: Option<ConfirmAction> = None;
    let mut close = false;

    let screen_rect = ctx.screen_rect();
    egui::Area::new(egui::Id::new("modal_backdrop"))
        .fixed_pos(screen_rect.min)
        .order(egui::Order::Middle)
        .show(ctx, |ui| {
            ui.allocate_response(screen_rect.size(), egui::Sense::click());
            ui.painter()
                .rect_filled(screen_rect, 0.0, Color32::from_black_alpha(150));
        });

    egui::Window::new("confirm_modal")
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .fixed_size(Vec2::new(430.0, 0.0))
        .frame(
            Frame::new()
                .fill(tokens.bg_card)
                .stroke(Stroke::new(1.5_f32, tokens.accent_cyan.linear_multiply(0.6)))
                .corner_radius(CornerRadius::same(14))
                .inner_margin(Margin::same(22)),
        )
        .show(ctx, |ui| {
            ui.label(
                RichText::new(&state.title)
                    .size(17.0)
                    .strong()
                    .color(tokens.text_primary),
            );
            ui.add_space(8.0);
            ui.label(
                RichText::new(&state.body)
                    .size(13.0)
                    .color(tokens.text_secondary),
            );
            ui.add_space(18.0);
            ui.horizontal(|ui| {
                if secondary_button(ui, tokens, "İptal", 96.0).clicked() {
                    close = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if primary_cta_button(ui, tokens, &state.confirm_label, true, 130.0).clicked() {
                        triggered = Some(state.action.clone());
                        close = true;
                    }
                });
            });
        });

    if close {
        *modal = None;
    }

    triggered
}
