use egui::{CornerRadius, Frame, Margin, RichText, Stroke};
use egui_phosphor::regular as icons;

use crate::core::config::LauncherSettings;
use crate::ui::components::{card_frame, primary_cta_button, secondary_button, status_pill};
use crate::ui::tokens::ThemeTokens;

pub enum SetupAction {
    None,
    PickGameDir,
    RunPrecompile,
    RunNvProfile,
}

pub fn render_setup(
    ui: &mut egui::Ui,
    tokens: &ThemeTokens,
    settings: &LauncherSettings,
    precompiling: bool,
    precompile_lines: &[String],
    nv_busy: bool,
) -> SetupAction {
    let mut action = SetupAction::None;

    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 14.0;

        ui.label(
            RichText::new(format!("{}  İlk Kurulum & Araçlar", icons::WRENCH))
                .size(22.0)
                .strong()
                .color(tokens.text_primary),
        );

        // 1. Game Folder Picker
        card_frame(tokens).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("{}  1. Oyun Klasörü", icons::FOLDER_OPEN))
                        .size(15.5)
                        .strong()
                        .color(tokens.text_primary),
                );
                if settings.is_game_dir_valid() {
                    status_pill(ui, tokens.success, "Doğrulandı");
                } else {
                    status_pill(ui, tokens.warning, "Seçilmedi / Eksik");
                }
            });
            ui.add_space(6.0);
            ui.label(
                RichText::new("İçerisinde game_scarlett_master.exe bulunan oyun klasörünü seçin. Seçim otomatik olarak options.ini içine kaydedilir.")
                    .size(12.5)
                    .color(tokens.text_secondary),
            );
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let path_display = if settings.game_dir.trim().is_empty() {
                    "Henüz klasör seçilmedi...".to_string()
                } else {
                    settings.game_dir.clone()
                };
                Frame::new()
                    .fill(tokens.bg_elevated)
                    .stroke(Stroke::new(1.0_f32, tokens.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(12, 9))
                    .show(ui, |ui| {
                        ui.set_min_width(420.0);
                        ui.label(RichText::new(path_display).size(12.5).color(tokens.text_primary));
                    });
                if secondary_button(ui, tokens, &format!("{} Klasör Seç...", icons::FOLDER), 140.0)
                    .clicked()
                {
                    action = SetupAction::PickGameDir;
                }
            });
        });

        // 2. NVIDIA Shader Heap (2048 MiB)
        card_frame(tokens).show(ui, |ui| {
            ui.label(
                RichText::new(format!("{}  2. NVIDIA Shader Heap (2048 MiB)", icons::GAUGE))
                    .size(15.5)
                    .strong()
                    .color(tokens.text_primary),
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new("Sürücü içi shader önbellek boyutunu 2048 MiB olarak ayarlar. Yönetici izni (UAC) gerektirir.")
                    .size(12.5)
                    .color(tokens.text_secondary),
            );
            ui.add_space(10.0);
            let label = if nv_busy {
                format!("{} Uygulanıyor (UAC)...", icons::SPINNER)
            } else {
                format!("{} NVIDIA Shader Heap Ayarla (2048 MiB)", icons::SHIELD_CHECK)
            };
            if primary_cta_button(ui, tokens, &label, !nv_busy, 280.0).clicked() {
                action = SetupAction::RunNvProfile;
            }
        });

        // 3. Shader Precompile
        card_frame(tokens).show(ui, |ui| {
            ui.label(
                RichText::new(format!("{}  3. Çevrimdışı Shader Önbelleği (Precompile)", icons::CPU))
                    .size(15.5)
                    .strong()
                    .color(tokens.text_primary),
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new("Oyun içi takılmaları azaltmak için shader'ları oyunla birebir aynı ortam değişkenleriyle önceden derler.")
                    .size(12.5)
                    .color(tokens.text_secondary),
            );
            ui.add_space(10.0);
            let pre_label = if precompiling {
                format!("{} Derleniyor...", icons::SPINNER)
            } else {
                format!("{} Shader Precompile Başlat", icons::LIGHTNING)
            };
            if primary_cta_button(
                ui,
                tokens,
                &pre_label,
                !precompiling && settings.is_game_dir_valid(),
                250.0,
            )
            .clicked()
            {
                action = SetupAction::RunPrecompile;
            }

            if !precompile_lines.is_empty() {
                ui.add_space(12.0);
                Frame::new()
                    .fill(tokens.bg_root)
                    .stroke(Stroke::new(1.0_f32, tokens.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("precompile_log_scroll")
                            .max_height(180.0)
                            .stick_to_bottom(true)
                            .show(ui, |ui| {
                                for line in precompile_lines {
                                    ui.label(
                                        RichText::new(line)
                                            .monospace()
                                            .size(11.5)
                                            .color(tokens.text_secondary),
                                    );
                                }
                            });
                    });
            }
        });
    });

    action
}
