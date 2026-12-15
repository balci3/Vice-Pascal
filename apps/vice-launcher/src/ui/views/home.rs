use egui::{CornerRadius, Frame, Margin, RichText, Stroke, Vec2};
use egui_phosphor::regular as icons;

use crate::core::config::{LauncherPaths, LauncherSettings};
use crate::core::hardware::GpuInfo;
use crate::core::updater::ReleaseInfo;
use crate::ui::chrome::lerp_color;
use crate::ui::components::{card_frame, primary_cta_button, secondary_button, status_pill};
use crate::ui::tokens::{CARD_RADIUS, ThemeTokens};

pub enum HomeAction {
    None,
    LaunchGame,
    CheckUpdates,
    StartUpdate,
    OpenPlayLog,
    CopyDiscordSummary,
    GoToSetup,
    GoToSettings,
}

#[allow(clippy::too_many_arguments)]
pub fn render_home(
    ui: &mut egui::Ui,
    tokens: &ThemeTokens,
    gpu: &GpuInfo,
    paths: &LauncherPaths,
    settings: &mut LauncherSettings,
    local_version: Option<&str>,
    latest_release: Option<&ReleaseInfo>,
    checking_update: bool,
    updating: bool,
    update_stage: &str,
    update_progress: f32,
    game_running: bool,
    last_exit_code: Option<i32>,
) -> HomeAction {
    let mut action = HomeAction::None;

    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 16.0;

        // 1. Rockstar-Style Hero Banner
        let hero_frame = Frame::new()
            .fill(tokens.bg_card)
            .stroke(Stroke::new(1.0_f32, tokens.border))
            .corner_radius(CornerRadius::same(CARD_RADIUS as u8))
            .inner_margin(Margin::same(24));

        hero_frame.show(ui, |ui| {
            let rect = ui.max_rect();
            // Subtle top-left Vice gradient glow strip
            let painter = ui.painter();
            let strip_rect = egui::Rect::from_min_size(
                rect.min - Vec2::new(24.0, 24.0),
                Vec2::new(rect.width() + 48.0, 4.0),
            );
            let steps = 20;
            for i in 0..steps {
                let t0 = i as f32 / steps as f32;
                let t1 = (i + 1) as f32 / steps as f32;
                let x0 = egui::lerp(strip_rect.left()..=strip_rect.right(), t0);
                let x1 = egui::lerp(strip_rect.left()..=strip_rect.right(), t1);
                painter.rect_filled(
                    egui::Rect::from_min_max(
                        egui::pos2(x0, strip_rect.top()),
                        egui::pos2(x1, strip_rect.bottom()),
                    ),
                    CornerRadius::ZERO,
                    lerp_color(tokens.accent_cyan, tokens.accent_pink, t0),
                );
            }

            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        status_pill(
                            ui,
                            tokens.accent_cyan,
                            &format!(
                                "{} Kurulu: {}",
                                icons::PACKAGE,
                                local_version.unwrap_or("Bilinmiyor")
                            ),
                        );

                        if let Some(rel) = latest_release {
                            let is_newer = local_version
                                .map(|v| v.trim() != rel.tag_name.trim())
                                .unwrap_or(true);
                            if is_newer {
                                status_pill(
                                    ui,
                                    tokens.accent_pink,
                                    &format!("{} Yeni Sürüm: {}", icons::SPARKLE, rel.tag_name),
                                );
                            } else {
                                status_pill(
                                    ui,
                                    tokens.success,
                                    &format!("{} Güncel", icons::CHECK_CIRCLE),
                                );
                            }
                        }
                    });

                    ui.add_space(10.0);
                    ui.label(
                        RichText::new("Vice-Pascal Edition")
                            .size(26.0)
                            .strong()
                            .color(tokens.text_primary),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(
                            "NVIDIA Pascal (GTX 1070 / 1080 / 1080 Ti) için doğrulanmış Series S optimizasyonlu LARP başlatıcısı.",
                        )
                        .size(13.0)
                        .color(tokens.text_secondary),
                    );
                });
            });

            ui.add_space(18.0);

            // Update progress bar if active
            if updating {
                ui.label(
                    RichText::new(update_stage)
                        .size(12.5)
                        .strong()
                        .color(tokens.accent_cyan),
                );
                ui.add_space(6.0);
                ui.add(
                    egui::ProgressBar::new(update_progress)
                        .animate(true)
                        .desired_height(10.0)
                        .fill(tokens.accent_cyan),
                );
                ui.add_space(12.0);
            }

            // Main CTA Row
            ui.horizontal(|ui| {
                let engine_exists = paths.engine_exe_path(settings.engine_binary).exists();
                let game_ok = settings.is_game_dir_valid();
                let can_play = !game_running && !updating && engine_exists && game_ok;

                let play_label = if game_running {
                    format!("{}  OYUN ÇALIŞIYOR...", icons::SPINNER)
                } else {
                    format!("{}  OYNA (Series S Optimize)", icons::PLAY)
                };

                if primary_cta_button(ui, tokens, &play_label, can_play, 240.0).clicked() {
                    action = HomeAction::LaunchGame;
                }

                ui.add_space(8.0);

                if let Some(rel) = latest_release {
                    let is_newer = local_version
                        .map(|v| v.trim() != rel.tag_name.trim())
                        .unwrap_or(true);
                    if is_newer && !updating {
                        let upd_btn = ui.add(
                            egui::Button::new(
                                RichText::new(format!(
                                    "{}  Güncelle ({})",
                                    icons::DOWNLOAD_SIMPLE,
                                    rel.tag_name
                                ))
                                .size(13.5)
                                .strong()
                                .color(tokens.on_accent),
                            )
                            .fill(tokens.accent_pink)
                            .stroke(Stroke::NONE)
                            .corner_radius(CornerRadius::same(8))
                            .min_size(Vec2::new(170.0, 46.0)),
                        );
                        if upd_btn.clicked() {
                            action = HomeAction::StartUpdate;
                        }
                    }
                }

                if !updating {
                    let check_label = if checking_update {
                        format!("{} Kontrol ediliyor...", icons::ARROWS_CLOCKWISE)
                    } else {
                        format!("{} Güncelleme Kontrolü", icons::ARROWS_CLOCKWISE)
                    };
                    if ui
                        .add_enabled(
                            !checking_update,
                            egui::Button::new(
                                RichText::new(check_label)
                                    .size(13.0)
                                    .color(tokens.text_primary),
                            )
                            .fill(tokens.bg_elevated)
                            .stroke(Stroke::new(1.0_f32, tokens.border))
                            .corner_radius(CornerRadius::same(8))
                            .min_size(Vec2::new(165.0, 46.0)),
                        )
                        .clicked()
                    {
                        action = HomeAction::CheckUpdates;
                    }
                }
            });

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.checkbox(
                    &mut settings.safe_mode,
                    RichText::new("Yedek / Güvenli Mod (1280x720, 30 FPS, Async PSO Kapalı)")
                        .size(12.0)
                        .color(tokens.text_secondary),
                );
            });

            if !settings.is_game_dir_valid() {
                ui.add_space(10.0);
                Frame::new()
                    .fill(tokens.warning.linear_multiply(0.14))
                    .stroke(Stroke::new(1.0_f32, tokens.warning.linear_multiply(0.6)))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!(
                                    "{} Oyun klasörü henüz seçilmedi veya game_scarlett_master.exe bulunamadı.",
                                    icons::WARNING
                                ))
                                .size(12.5)
                                .color(tokens.warning),
                            );
                            if ui
                                .link(RichText::new("Kurulum Sihirbazını Aç →").strong().color(tokens.accent_cyan))
                                .clicked()
                            {
                                action = HomeAction::GoToSetup;
                            }
                        });
                    });
            }
        });

        // 2. Two-column Status Cards (Hardware + Session/Diagnostics)
        ui.columns(2, |cols| {
            card_frame(tokens).show(&mut cols[0], |ui| {
                ui.set_min_height(155.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{}  Donanım & Profil", icons::GRAPHICS_CARD))
                            .size(15.0)
                            .strong()
                            .color(tokens.text_primary),
                    );
                });
                ui.add_space(10.0);

                ui.label(
                    RichText::new(&gpu.name)
                        .size(14.0)
                        .strong()
                        .color(tokens.accent_cyan),
                );
                ui.label(
                    RichText::new(format!(
                        "Algılanan VRAM: {} MB ({:.1} GB)",
                        gpu.vram_mb,
                        gpu.vram_mb as f64 / 1024.0
                    ))
                    .size(12.5)
                    .color(tokens.text_secondary),
                );
                ui.add_space(8.0);
                ui.label(
                    RichText::new(format!(
                        "Önerilen Profil: {}",
                        gpu.recommended_tier.label()
                    ))
                    .size(12.5)
                    .color(tokens.text_primary),
                );
                ui.label(
                    RichText::new(format!(
                        "Aktif Ayar: {} | {} | {} FPS",
                        settings.resolution, settings.upscaler_scale, settings.frame_rate
                    ))
                    .size(12.0)
                    .color(tokens.text_muted),
                );

                ui.add_space(10.0);
                if secondary_button(ui, tokens, &format!("{} Ayarları Düzenle", icons::SLIDERS), 150.0)
                    .clicked()
                {
                    action = HomeAction::GoToSettings;
                }
            });

            card_frame(tokens).show(&mut cols[1], |ui| {
                ui.set_min_height(155.0);
                ui.label(
                    RichText::new(format!("{}  Oturum & Tanı", icons::TERMINAL_WINDOW))
                        .size(15.0)
                        .strong()
                        .color(tokens.text_primary),
                );
                ui.add_space(10.0);

                let status_text = if game_running {
                    "Durum: Oyun şu anda çalışıyor"
                } else if let Some(code) = last_exit_code {
                    if code == 0 {
                        "Son Oturum: Normal çıkış (Kod 0)"
                    } else {
                        "Son Oturum: Hata ile kapandı (Logu kontrol edin)"
                    }
                } else {
                    "Son Oturum: Henüz başlatılmadı"
                };

                ui.label(
                    RichText::new(status_text)
                        .size(13.0)
                        .color(tokens.text_primary),
                );
                ui.label(
                    RichText::new(format!("Motor: {}", settings.engine_binary.label()))
                        .size(12.0)
                        .color(tokens.text_secondary),
                );
                ui.label(
                    RichText::new(format!("Log: {}", paths.play_log_path().display()))
                        .size(11.5)
                        .color(tokens.text_muted),
                );

                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if secondary_button(ui, tokens, &format!("{} Logu Aç", icons::FILE_TEXT), 110.0)
                        .clicked()
                    {
                        action = HomeAction::OpenPlayLog;
                    }
                    if secondary_button(
                        ui,
                        tokens,
                        &format!("{} Discord Özeti Kopyala", icons::COPY),
                        175.0,
                    )
                    .clicked()
                    {
                        action = HomeAction::CopyDiscordSummary;
                    }
                });
            });
        });
    });

    action
}
