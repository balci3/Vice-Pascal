use egui::{CornerRadius, Frame, Margin, RichText, Stroke};
use egui_phosphor::regular as icons;

use crate::ui::components::{card_frame, secondary_button};
use crate::ui::tokens::ThemeTokens;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LogFilter {
    #[default]
    All,
    Errors,
    Hitches,
}

pub enum LogsAction {
    None,
    Refresh,
    CopyDiscord,
    OpenExternal,
}

pub fn render_logs(
    ui: &mut egui::Ui,
    tokens: &ThemeTokens,
    filter: &mut LogFilter,
    lines: &[String],
) -> LogsAction {
    let mut action = LogsAction::None;

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 12.0;

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("{}  Loglar & Tanı (play.log)", icons::FILE_TEXT))
                    .size(22.0)
                    .strong()
                    .color(tokens.text_primary),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if secondary_button(ui, tokens, &format!("{} Discord Özeti Kopyala", icons::COPY), 180.0)
                    .clicked()
                {
                    action = LogsAction::CopyDiscord;
                }
                if secondary_button(ui, tokens, &format!("{} Dosyada Aç", icons::ARROW_SQUARE_OUT), 120.0)
                    .clicked()
                {
                    action = LogsAction::OpenExternal;
                }
                if secondary_button(ui, tokens, &format!("{} Yenile", icons::ARROWS_CLOCKWISE), 95.0)
                    .clicked()
                {
                    action = LogsAction::Refresh;
                }
            });
        });

        ui.horizontal(|ui| {
            ui.selectable_value(filter, LogFilter::All, "Tümü");
            ui.selectable_value(filter, LogFilter::Errors, "Hatalar / Assert");
            ui.selectable_value(filter, LogFilter::Hitches, "Donma (>150 ms Hitch/Stall)");
        });

        card_frame(tokens).show(ui, |ui| {
            let filtered: Vec<&String> = lines
                .iter()
                .filter(|line| match filter {
                    LogFilter::All => true,
                    LogFilter::Errors => {
                        let l = line.to_ascii_lowercase();
                        l.contains("error") || l.contains("panic") || l.contains("assert")
                    }
                    LogFilter::Hitches => line.contains("HITCH") || line.contains("STALL"),
                })
                .collect();

            if filtered.is_empty() {
                ui.label(
                    RichText::new("Gösterilecek log kaydı bulunamadı.")
                        .size(13.0)
                        .color(tokens.text_muted),
                );
            } else {
                Frame::new()
                    .fill(tokens.bg_root)
                    .stroke(Stroke::new(1.0_f32, tokens.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        egui::ScrollArea::both()
                            .id_salt("play_log_scroll")
                            .auto_shrink([false, false])
                            .stick_to_bottom(true)
                            .show(ui, |ui| {
                                for line in filtered {
                                    let lower = line.to_ascii_lowercase();
                                    let color = if lower.contains("error") || lower.contains("panic") {
                                        tokens.error
                                    } else if line.contains("HITCH") || line.contains("STALL") {
                                        tokens.warning
                                    } else {
                                        tokens.text_secondary
                                    };
                                    ui.label(RichText::new(line).monospace().size(11.5).color(color));
                                }
                            });
                    });
            }
        });
    });

    action
}
