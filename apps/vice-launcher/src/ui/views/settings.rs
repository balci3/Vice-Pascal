use egui::{CornerRadius, Frame, Margin, RichText, Stroke};
use egui_phosphor::regular as icons;

use crate::core::config::{EngineBinary, LauncherPaths, LauncherSettings, ProfilePreset};
use crate::core::hardware::GpuInfo;
use crate::ui::components::{card_frame, primary_cta_button, secondary_button};
use crate::ui::tokens::ThemeTokens;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    Simple,
    Advanced,
}

pub enum SettingsAction {
    None,
    Save,
    FixForbidden,
    ResetToAuto,
}

pub fn render_settings(
    ui: &mut egui::Ui,
    tokens: &ThemeTokens,
    tab: &mut SettingsTab,
    gpu: &GpuInfo,
    paths: &LauncherPaths,
    settings: &mut LauncherSettings,
) -> SettingsAction {
    let mut action = SettingsAction::None;

    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 14.0;

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("{}  Ayarlar", icons::SLIDERS))
                    .size(22.0)
                    .strong()
                    .color(tokens.text_primary),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if primary_cta_button(ui, tokens, &format!("{} Kaydet", icons::FLOPPY_DISK), true, 120.0)
                    .clicked()
                {
                    action = SettingsAction::Save;
                }
                if secondary_button(
                    ui,
                    tokens,
                    &format!("{} Otomatiğe Sıfırla", icons::ARROW_COUNTER_CLOCKWISE),
                    155.0,
                )
                .clicked()
                {
                    action = SettingsAction::ResetToAuto;
                }
            });
        });

        // Forbidden settings warning banner
        if !settings.forbidden_issues.is_empty() {
            Frame::new()
                .fill(tokens.error.linear_multiply(0.14))
                .stroke(Stroke::new(1.2_f32, tokens.error.linear_multiply(0.7)))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(14))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "{} options.ini içinde {} adet yasaklı/kararsız ayar tespit edildi!",
                                icons::WARNING_OCTAGON,
                                settings.forbidden_issues.len()
                            ))
                            .size(13.5)
                            .strong()
                            .color(tokens.error),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Güvenli Değerlere Düzelt")
                                            .size(12.5)
                                            .strong()
                                            .color(tokens.on_accent),
                                    )
                                    .fill(tokens.error)
                                    .corner_radius(CornerRadius::same(6)),
                                )
                                .clicked()
                            {
                                action = SettingsAction::FixForbidden;
                            }
                        });
                    });
                    ui.add_space(6.0);
                    for issue in &settings.forbidden_issues {
                        ui.label(
                            RichText::new(format!(
                                "• {}={} → Önerilen: {} ({})",
                                issue.key, issue.bad_value, issue.safe_value, issue.reason
                            ))
                            .size(12.0)
                            .color(tokens.text_primary),
                        );
                    }
                });
        }

        // Sub-tabs: Simple | Advanced
        ui.horizontal(|ui| {
            let simple_selected = *tab == SettingsTab::Simple;
            let adv_selected = *tab == SettingsTab::Advanced;

            if ui
                .selectable_label(
                    simple_selected,
                    RichText::new(format!("{} Basit Ayarlar", icons::SPARKLE))
                        .size(13.5)
                        .strong()
                        .color(if simple_selected {
                            tokens.accent_cyan
                        } else {
                            tokens.text_secondary
                        }),
                )
                .clicked()
            {
                *tab = SettingsTab::Simple;
            }
            ui.add_space(12.0);
            if ui
                .selectable_label(
                    adv_selected,
                    RichText::new(format!("{} Gelişmiş & Telemetri", icons::WRENCH))
                        .size(13.5)
                        .strong()
                        .color(if adv_selected {
                            tokens.accent_cyan
                        } else {
                            tokens.text_secondary
                        }),
                )
                .clicked()
            {
                *tab = SettingsTab::Advanced;
            }
        });

        match *tab {
            SettingsTab::Simple => {
                card_frame(tokens).show(ui, |ui| {
                    egui::Grid::new("settings_simple_grid")
                        .num_columns(2)
                        .spacing([24.0, 14.0])
                        .show(ui, |ui| {
                            // Profile
                            ui.label(RichText::new("Donanım Profili").strong().color(tokens.text_primary));
                            egui::ComboBox::from_id_salt("profile_combo")
                                .width(280.0)
                                .selected_text(settings.profile.label())
                                .show_ui(ui, |ui| {
                                    for preset in [
                                        ProfilePreset::Auto,
                                        ProfilePreset::Vram10Plus,
                                        ProfilePreset::Vram8,
                                        ProfilePreset::Custom,
                                    ] {
                                        if ui
                                            .selectable_value(
                                                &mut settings.profile,
                                                preset,
                                                preset.label(),
                                            )
                                            .clicked()
                                            && preset != ProfilePreset::Custom
                                        {
                                            let tier = settings.effective_tier(gpu.recommended_tier);
                                            settings.apply_tier_defaults(tier);
                                        }
                                    }
                                });
                            ui.end_row();

                            // Engine Binary (larp.exe default, larp-opt.exe if present)
                            ui.label(RichText::new("LARP Motoru").strong().color(tokens.text_primary));
                            if paths.has_opt_engine() {
                                egui::ComboBox::from_id_salt("engine_combo")
                                    .width(280.0)
                                    .selected_text(settings.engine_binary.label())
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(
                                            &mut settings.engine_binary,
                                            EngineBinary::Standard,
                                            EngineBinary::Standard.label(),
                                        );
                                        ui.selectable_value(
                                            &mut settings.engine_binary,
                                            EngineBinary::Optimized,
                                            EngineBinary::Optimized.label(),
                                        );
                                    });
                            } else {
                                ui.label(
                                    RichText::new("Standart (bin\\larp.exe)")
                                        .color(tokens.text_secondary),
                                );
                            }
                            ui.end_row();

                            // Resolution
                            ui.label(RichText::new("Çözünürlük").strong().color(tokens.text_primary));
                            egui::ComboBox::from_id_salt("res_combo")
                                .width(280.0)
                                .selected_text(&settings.resolution)
                                .show_ui(ui, |ui| {
                                    for (val, label) in [
                                        ("1664x936", "1664x936 (Önerilen)"),
                                        ("1280x720", "1280x720 (8 GB VRAM / Hızlı)"),
                                        ("1920x1080", "1920x1080 (Full HD)"),
                                    ] {
                                        if ui
                                            .selectable_value(
                                                &mut settings.resolution,
                                                val.to_string(),
                                                label,
                                            )
                                            .clicked()
                                        {
                                            settings.profile = ProfilePreset::Custom;
                                        }
                                    }
                                });
                            ui.end_row();

                            // FSR Scale
                            ui.label(RichText::new("FSR Ölçeği").strong().color(tokens.text_primary));
                            let fsr_label = match settings.upscaler_scale.as_str() {
                                "0.667" => "Kalite (0.667)",
                                "0.588" => "Dengeli (0.588)",
                                "0.500" => "Performans (0.500)",
                                "1.0" => "Native (1.0)",
                                other => other,
                            };
                            egui::ComboBox::from_id_salt("fsr_combo")
                                .width(280.0)
                                .selected_text(fsr_label)
                                .show_ui(ui, |ui| {
                                    for (val, label) in [
                                        ("0.667", "Kalite (0.667 — Önerilen)"),
                                        ("0.588", "Dengeli (0.588)"),
                                        ("0.500", "Performans (0.500)"),
                                        ("1.0", "Native (1.0)"),
                                    ] {
                                        if ui
                                            .selectable_value(
                                                &mut settings.upscaler_scale,
                                                val.to_string(),
                                                label,
                                            )
                                            .clicked()
                                        {
                                            settings.profile = ProfilePreset::Custom;
                                        }
                                    }
                                });
                            ui.end_row();

                            // FPS Limit
                            ui.label(RichText::new("FPS Limiti").strong().color(tokens.text_primary));
                            ui.horizontal(|ui| {
                                for fps in [30_u32, 40, 60] {
                                    let label = if fps == 30 {
                                        "30 FPS (Önerilen)".to_string()
                                    } else {
                                        format!("{fps} FPS")
                                    };
                                    if ui
                                        .selectable_value(&mut settings.frame_rate, fps, label)
                                        .clicked()
                                    {
                                        settings.profile = ProfilePreset::Custom;
                                    }
                                }
                            });
                            ui.end_row();

                            // Display Mode
                            ui.label(RichText::new("Pencere Modu").strong().color(tokens.text_primary));
                            ui.horizontal(|ui| {
                                ui.selectable_value(
                                    &mut settings.display_mode,
                                    "borderless".to_string(),
                                    "Çerçevesiz Tam Ekran (Borderless)",
                                );
                                ui.selectable_value(
                                    &mut settings.display_mode,
                                    "windowed".to_string(),
                                    "Pencereli (Windowed)",
                                );
                            });
                            ui.end_row();
                        });
                });
            }
            SettingsTab::Advanced => {
                card_frame(tokens).show(ui, |ui| {
                    egui::Grid::new("settings_adv_grid")
                        .num_columns(2)
                        .spacing([24.0, 14.0])
                        .show(ui, |ui| {
                            ui.label(RichText::new("Stream Budget (MB)").strong().color(tokens.text_primary));
                            ui.add(
                                egui::Slider::new(&mut settings.stream_budget, 1024..=4096)
                                    .suffix(" MB"),
                            );
                            ui.end_row();

                            ui.label(RichText::new("Mesh Emul Ring (MB)").strong().color(tokens.text_primary));
                            ui.horizontal(|ui| {
                                ui.selectable_value(&mut settings.mesh_ring_mb, 512, "512 MB (8 GB)");
                                ui.selectable_value(&mut settings.mesh_ring_mb, 1024, "1024 MB (10-11 GB+)");
                            });
                            ui.end_row();

                            ui.label(RichText::new("Texture Upload (MB)").strong().color(tokens.text_primary));
                            ui.horizontal(|ui| {
                                ui.selectable_value(&mut settings.texture_upload_mb, 128, "128 MB");
                                ui.selectable_value(&mut settings.texture_upload_mb, 192, "192 MB");
                            });
                            ui.end_row();

                            ui.label(RichText::new("LARP_EXPOSURE").strong().color(tokens.text_primary));
                            ui.add(
                                egui::Slider::new(&mut settings.exposure, 0.0..=1.0)
                                    .step_by(0.05),
                            );
                            ui.end_row();

                            ui.label(RichText::new("LARP_SHADOW_LIFT").strong().color(tokens.text_primary));
                            ui.add(
                                egui::Slider::new(&mut settings.shadow_lift, 0.0..=1.0)
                                    .step_by(0.05),
                            );
                            ui.end_row();

                            ui.label(RichText::new("Uzak Doku Ölçeği (LARP_TEX_DIST_SCALE)").strong().color(tokens.text_primary));
                            ui.horizontal(|ui| {
                                for scale in ["1.0", "2.0", "3.5"] {
                                    ui.selectable_value(
                                        &mut settings.tex_dist_scale,
                                        scale.to_string(),
                                        format!("{scale}x"),
                                    );
                                }
                            });
                            ui.end_row();

                            ui.label(RichText::new("Anizotropik Filtre (LARP_ANISO_MIN)").strong().color(tokens.text_primary));
                            ui.horizontal(|ui| {
                                for a in [0_u32, 4, 8, 16] {
                                    ui.selectable_value(&mut settings.aniso_min, a, format!("{a}x"));
                                }
                            });
                            ui.end_row();

                            ui.label(RichText::new("Tanı Telemetrisi (>150 ms Donma Kaydı)").strong().color(tokens.text_primary));
                            ui.horizontal(|ui| {
                                let enabled = settings.hitch_ms > 0;
                                if ui
                                    .selectable_label(enabled, "Açık (150 ms)")
                                    .clicked()
                                {
                                    settings.hitch_ms = 150;
                                    settings.stall_ms = 150;
                                }
                                if ui
                                    .selectable_label(!enabled, "Kapalı (0)")
                                    .clicked()
                                {
                                    settings.hitch_ms = 0;
                                    settings.stall_ms = 0;
                                }
                            });
                            ui.end_row();
                        });
                });
            }
        }
    });

    action
}
