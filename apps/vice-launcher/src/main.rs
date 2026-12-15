#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod core;
mod ui;

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};

use eframe::egui;
use egui::{CornerRadius, Frame, Margin, RichText, Stroke, Vec2};
use egui_phosphor::regular as icons;

use crate::core::config::{LauncherPaths, LauncherSettings, ProfilePreset};
use crate::core::hardware::{GpuInfo, detect_primary_gpu};
use crate::core::runner::{
    RunnerEvent, build_discord_summary, launch_game, read_play_log_tail, run_nv_profile_uac,
    run_precompile,
};
use crate::core::updater::{ReleaseInfo, UpdateEvent, fetch_latest_release, run_update};
use crate::ui::chrome::{apply_dwm_rounded_corners, render_titlebar};
use crate::ui::components::{
    ConfirmAction, ConfirmDialogState, ToastKind, ToastManager, render_confirm_modal,
};
use crate::ui::tokens::{SIDEBAR_WIDTH, ThemeTokens};
use crate::ui::views::home::{HomeAction, render_home};
use crate::ui::views::logs::{LogFilter, LogsAction, render_logs};
use crate::ui::views::settings::{SettingsAction, SettingsTab, render_settings};
use crate::ui::views::setup::{SetupAction, render_setup};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavPage {
    Home,
    Settings,
    Setup,
    Logs,
}

struct ViceLauncherApp {
    paths: LauncherPaths,
    gpu: GpuInfo,
    settings: LauncherSettings,
    local_version: Option<String>,
    active_page: NavPage,
    settings_tab: SettingsTab,
    log_filter: LogFilter,
    log_lines: Vec<String>,

    // Update state
    latest_release: Option<ReleaseInfo>,
    checking_update: bool,
    updating: bool,
    update_stage: String,
    update_progress: f32,
    update_tx: Sender<UpdateEvent>,
    update_rx: Receiver<UpdateEvent>,

    // Runner state
    game_running: bool,
    last_exit_code: Option<i32>,
    precompiling: bool,
    precompile_lines: Vec<String>,
    nv_busy: bool,
    runner_tx: Sender<RunnerEvent>,
    runner_rx: Receiver<RunnerEvent>,

    // UI overlays
    toasts: ToastManager,
    confirm_modal: Option<ConfirmDialogState>,
    dwm_applied: bool,
    system_dark: bool,
}

impl ViceLauncherApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let mut fonts = egui::FontDefinitions::default();
        egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
        cc.egui_ctx.set_fonts(fonts);

        let system_dark = cc.egui_ctx.style().visuals.dark_mode;
        let paths = LauncherPaths::detect();
        let gpu = detect_primary_gpu();
        let settings = LauncherSettings::load_or_default(&paths, gpu.recommended_tier);
        let local_version = paths.read_local_version();
        let log_lines = read_play_log_tail(&paths, 300);

        let (update_tx, update_rx) = mpsc::channel();
        let (runner_tx, runner_rx) = mpsc::channel();

        let mut app = Self {
            paths,
            gpu,
            settings,
            local_version,
            active_page: NavPage::Home,
            settings_tab: SettingsTab::Simple,
            log_filter: LogFilter::All,
            log_lines,
            latest_release: None,
            checking_update: false,
            updating: false,
            update_stage: String::new(),
            update_progress: 0.0,
            update_tx,
            update_rx,
            game_running: false,
            last_exit_code: None,
            precompiling: false,
            precompile_lines: Vec::new(),
            nv_busy: false,
            runner_tx,
            runner_rx,
            toasts: ToastManager::default(),
            confirm_modal: None,
            dwm_applied: false,
            system_dark,
        };

        if !app.settings.forbidden_issues.is_empty() {
            app.toasts.push(
                ToastKind::Warning,
                "options.ini içinde yasaklı ayarlar tespit edildi. Ayarlar sekmesinden düzeltebilirsiniz.",
            );
        }

        app.trigger_update_check();
        app
    }

    fn trigger_update_check(&mut self) {
        if self.checking_update || self.updating {
            return;
        }
        self.checking_update = true;
        let tx = self.update_tx.clone();
        std::thread::spawn(move || {
            let res = fetch_latest_release().map_err(|e| format!("{e:#}"));
            let _ = tx.send(UpdateEvent::CheckDone(res));
        });
    }

    fn trigger_update_install(&mut self) {
        let Some(release) = self.latest_release.clone() else {
            return;
        };
        if self.updating {
            return;
        }
        self.updating = true;
        self.update_stage = "Güncelleme başlatılıyor...".into();
        self.update_progress = 0.02;
        let paths = self.paths.clone();
        let tx = self.update_tx.clone();
        std::thread::spawn(move || {
            run_update(release, paths, tx);
        });
    }

    fn poll_background_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.update_rx.try_recv() {
            match ev {
                UpdateEvent::CheckDone(Ok(rel)) => {
                    self.checking_update = false;
                    let is_newer = self
                        .local_version
                        .as_deref()
                        .map(|v| v.trim() != rel.tag_name.trim())
                        .unwrap_or(true);
                    if is_newer {
                        self.toasts.push(
                            ToastKind::Info,
                            format!("Yeni sürüm mevcut: {}", rel.tag_name),
                        );
                    }
                    self.latest_release = Some(rel);
                }
                UpdateEvent::CheckDone(Err(err)) => {
                    self.checking_update = false;
                    self.toasts
                        .push(ToastKind::Warning, format!("Güncelleme kontrolü: {err}"));
                }
                UpdateEvent::Progress { stage, fraction } => {
                    self.update_stage = stage;
                    self.update_progress = fraction;
                    ctx.request_repaint();
                }
                UpdateEvent::Finished(Ok(new_tag)) => {
                    self.updating = false;
                    self.local_version = Some(new_tag.clone());
                    self.toasts.push(
                        ToastKind::Success,
                        format!("Vice-Pascal {new_tag} sürümüne güncellendi!"),
                    );
                }
                UpdateEvent::Finished(Err(err)) => {
                    self.updating = false;
                    self.toasts
                        .push(ToastKind::Error, format!("Güncelleme hatası: {err}"));
                }
            }
        }

        while let Ok(ev) = self.runner_rx.try_recv() {
            match ev {
                RunnerEvent::GameExited(code) => {
                    self.game_running = false;
                    self.last_exit_code = code;
                    self.log_lines = read_play_log_tail(&self.paths, 300);
                    if code == Some(0) {
                        self.toasts.push(ToastKind::Info, "Oyun oturumu sonlandı.");
                    } else {
                        self.toasts.push(
                            ToastKind::Warning,
                            format!("Oyun beklenmedik şekilde kapandı (Kod: {code:?})."),
                        );
                    }
                }
                RunnerEvent::PrecompileLine(line) => {
                    self.precompile_lines.push(line);
                    if self.precompile_lines.len() > 250 {
                        self.precompile_lines.remove(0);
                    }
                    ctx.request_repaint();
                }
                RunnerEvent::PrecompileDone(res) => {
                    self.precompiling = false;
                    match res {
                        Ok(msg) => self.toasts.push(ToastKind::Success, msg),
                        Err(err) => self.toasts.push(ToastKind::Error, err),
                    }
                }
                RunnerEvent::NvProfileDone(res) => {
                    self.nv_busy = false;
                    match res {
                        Ok(msg) => self.toasts.push(ToastKind::Success, msg),
                        Err(err) => self.toasts.push(ToastKind::Error, err),
                    }
                }
            }
        }
    }

    fn copy_discord_summary(&mut self, ctx: &egui::Context) {
        self.log_lines = read_play_log_tail(&self.paths, 300);
        let summary = build_discord_summary(
            &self.gpu,
            self.local_version.as_deref(),
            &self.settings,
            &self.log_lines,
        );
        ctx.copy_text(summary);
        self.toasts.push(
            ToastKind::Success,
            "Discord tanı özeti panoya kopyalandı.",
        );
    }

    fn open_play_log_external(&mut self) {
        let log_path = self.paths.play_log_path();
        if !log_path.exists() {
            self.toasts
                .push(ToastKind::Warning, "Henüz play.log dosyası oluşturulmamış.");
            return;
        }
        let _ = std::process::Command::new("notepad.exe")
            .arg(&log_path)
            .spawn();
    }

    fn pick_game_directory(&mut self) {
        let picked: Option<PathBuf> = rfd::FileDialog::new()
            .set_title("game_scarlett_master.exe içeren oyun klasörünü seçin")
            .pick_folder();
        if let Some(dir) = picked {
            if dir.join("game_scarlett_master.exe").exists() {
                self.settings.game_dir = dir.to_string_lossy().into_owned();
                if let Err(e) = self.settings.save_to_disk(&self.paths) {
                    self.toasts.push(ToastKind::Error, format!("{e:#}"));
                } else {
                    self.toasts.push(
                        ToastKind::Success,
                        "Oyun klasörü doğrulandı ve kaydedildi.",
                    );
                }
            } else {
                self.toasts.push(
                    ToastKind::Error,
                    "Seçilen klasörde game_scarlett_master.exe bulunamadı!",
                );
            }
        }
    }

    fn render_sidebar(&mut self, ctx: &egui::Context, tokens: &ThemeTokens) {
        egui::SidePanel::left("nav_sidebar")
            .exact_width(SIDEBAR_WIDTH)
            .resizable(false)
            .frame(
                Frame::new()
                    .fill(tokens.bg_sidebar)
                    .stroke(Stroke::new(1.0_f32, tokens.border))
                    .inner_margin(Margin::same(14)),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;

                ui.label(
                    RichText::new("MENÜ")
                        .size(11.0)
                        .strong()
                        .color(tokens.text_muted),
                );
                ui.add_space(4.0);

                let nav_items = [
                    (NavPage::Home, icons::HOUSE, "Ana Sayfa"),
                    (NavPage::Settings, icons::SLIDERS, "Ayarlar"),
                    (NavPage::Setup, icons::WRENCH, "Kurulum & Araçlar"),
                    (NavPage::Logs, icons::FILE_TEXT, "Loglar & Tanı"),
                ];

                for (page, icon, label) in nav_items {
                    let selected = self.active_page == page;
                    let fill = if selected {
                        tokens.accent_cyan.linear_multiply(0.16)
                    } else {
                        egui::Color32::TRANSPARENT
                    };
                    let stroke = if selected {
                        Stroke::new(1.0_f32, tokens.accent_cyan.linear_multiply(0.5))
                    } else {
                        Stroke::NONE
                    };
                    let fg = if selected {
                        tokens.accent_cyan
                    } else {
                        tokens.text_secondary
                    };

                    let btn = ui.add(
                        egui::Button::new(
                            RichText::new(format!("  {icon}   {label}"))
                                .size(13.5)
                                .strong()
                                .color(fg),
                        )
                        .fill(fill)
                        .stroke(stroke)
                        .corner_radius(CornerRadius::same(8))
                        .min_size(Vec2::new(SIDEBAR_WIDTH - 28.0, 40.0)),
                    );
                    if btn.clicked() {
                        self.active_page = page;
                        if page == NavPage::Logs {
                            self.log_lines = read_play_log_tail(&self.paths, 300);
                        }
                    }
                }

                // Bottom hardware badge
                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    Frame::new()
                        .fill(tokens.bg_card)
                        .stroke(Stroke::new(1.0_f32, tokens.border))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::same(12))
                        .show(ui, |ui| {
                            ui.set_width(SIDEBAR_WIDTH - 52.0);
                            ui.label(
                                RichText::new(format!("{} GPU", icons::GRAPHICS_CARD))
                                    .size(11.0)
                                    .strong()
                                    .color(tokens.accent_cyan),
                            );
                            ui.label(
                                RichText::new(&self.gpu.name)
                                    .size(12.0)
                                    .strong()
                                    .color(tokens.text_primary),
                            );
                            ui.label(
                                RichText::new(format!("{} MB VRAM", self.gpu.vram_mb))
                                    .size(11.5)
                                    .color(tokens.text_secondary),
                            );
                        });
                });
            });
    }
}

impl eframe::App for ViceLauncherApp {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if !self.dwm_applied {
            self.dwm_applied = true;
            if let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(frame)
                && let raw_window_handle::RawWindowHandle::Win32(win32) = handle.as_raw() {
                    apply_dwm_rounded_corners(win32.hwnd.get());
                }
        }

        self.poll_background_events(ctx);

        let tokens = ThemeTokens::resolve(self.settings.theme, self.system_dark);
        tokens.apply_to_ctx(ctx);

        if render_titlebar(ctx, &tokens, &mut self.settings.theme) {
            let _ = self.settings.save_to_disk(&self.paths);
        }

        self.render_sidebar(ctx, &tokens);

        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(tokens.bg_root)
                    .inner_margin(Margin::same(20)),
            )
            .show(ctx, |ui| match self.active_page {
                NavPage::Home => {
                    match render_home(
                        ui,
                        &tokens,
                        &self.gpu,
                        &self.paths,
                        &mut self.settings,
                        self.local_version.as_deref(),
                        self.latest_release.as_ref(),
                        self.checking_update,
                        self.updating,
                        &self.update_stage,
                        self.update_progress,
                        self.game_running,
                        self.last_exit_code,
                    ) {
                        HomeAction::LaunchGame => {
                            if let Err(e) = self.settings.save_to_disk(&self.paths) {
                                self.toasts.push(ToastKind::Error, format!("{e:#}"));
                            } else if let Err(e) =
                                launch_game(&self.settings, &self.paths, self.runner_tx.clone())
                            {
                                self.toasts.push(ToastKind::Error, format!("{e:#}"));
                            } else {
                                self.game_running = true;
                                self.toasts
                                    .push(ToastKind::Success, "Oyun başlatılıyor...");
                            }
                        }
                        HomeAction::CheckUpdates => self.trigger_update_check(),
                        HomeAction::StartUpdate => {
                            if let Some(rel) = &self.latest_release {
                                self.confirm_modal = Some(ConfirmDialogState {
                                    title: format!("{} Güncellemesi", rel.tag_name),
                                    body: "Yalnızca bin/ ve başlatıcı dosyaları güncellenecektir. Kayıtlarınız (data/), shader önbelleğiniz (cache/) ve options.ini ayarlarınız korunur.".into(),
                                    confirm_label: "Güncellemeyi Başlat".into(),
                                    action: ConfirmAction::StartUpdate,
                                });
                            }
                        }
                        HomeAction::OpenPlayLog => self.open_play_log_external(),
                        HomeAction::CopyDiscordSummary => self.copy_discord_summary(ctx),
                        HomeAction::GoToSetup => self.active_page = NavPage::Setup,
                        HomeAction::GoToSettings => self.active_page = NavPage::Settings,
                        HomeAction::None => {}
                    }
                }
                NavPage::Settings => {
                    match render_settings(
                        ui,
                        &tokens,
                        &mut self.settings_tab,
                        &self.gpu,
                        &self.paths,
                        &mut self.settings,
                    ) {
                        SettingsAction::Save => match self.settings.save_to_disk(&self.paths) {
                            Ok(()) => self.toasts.push(ToastKind::Success, "Ayarlar kaydedildi."),
                            Err(e) => self.toasts.push(ToastKind::Error, format!("{e:#}")),
                        },
                        SettingsAction::FixForbidden => {
                            self.confirm_modal = Some(ConfirmDialogState {
                                title: "Yasaklı Ayarları Düzelt".into(),
                                body: "Tespit edilen kararsız LARP_* değişkenleri doğrulanmış güvenli değerlere döndürülecek ve options.ini kaydedilecektir.".into(),
                                confirm_label: "Düzelt ve Kaydet".into(),
                                action: ConfirmAction::FixForbiddenSettings,
                            });
                        }
                        SettingsAction::ResetToAuto => {
                            self.settings.profile = ProfilePreset::Auto;
                            self.settings.apply_tier_defaults(self.gpu.recommended_tier);
                            self.toasts.push(
                                ToastKind::Info,
                                "Profil donanımınıza göre otomatik ayarlara sıfırlandı.",
                            );
                        }
                        SettingsAction::None => {}
                    }
                }
                NavPage::Setup => {
                    match render_setup(
                        ui,
                        &tokens,
                        &self.settings,
                        self.precompiling,
                        &self.precompile_lines,
                        self.nv_busy,
                    ) {
                        SetupAction::PickGameDir => self.pick_game_directory(),
                        SetupAction::RunPrecompile => {
                            self.precompile_lines.clear();
                            match run_precompile(
                                &self.settings,
                                &self.paths,
                                self.runner_tx.clone(),
                            ) {
                                Ok(()) => {
                                    self.precompiling = true;
                                    self.toasts.push(
                                        ToastKind::Info,
                                        "Shader precompile başlatıldı.",
                                    );
                                }
                                Err(e) => self.toasts.push(ToastKind::Error, format!("{e:#}")),
                            }
                        }
                        SetupAction::RunNvProfile => {
                            let exe = self.paths.engine_exe_path(self.settings.engine_binary);
                            match run_nv_profile_uac(&exe, self.runner_tx.clone()) {
                                Ok(()) => self.nv_busy = true,
                                Err(e) => self.toasts.push(ToastKind::Error, format!("{e:#}")),
                            }
                        }
                        SetupAction::None => {}
                    }
                }
                NavPage::Logs => match render_logs(ui, &tokens, &mut self.log_filter, &self.log_lines) {
                    LogsAction::Refresh => {
                        self.log_lines = read_play_log_tail(&self.paths, 300);
                    }
                    LogsAction::CopyDiscord => self.copy_discord_summary(ctx),
                    LogsAction::OpenExternal => self.open_play_log_external(),
                    LogsAction::None => {}
                },
            });

        if let Some(act) = render_confirm_modal(ctx, &tokens, &mut self.confirm_modal) {
            match act {
                ConfirmAction::StartUpdate => self.trigger_update_install(),
                ConfirmAction::FixForbiddenSettings => {
                    self.settings.fix_forbidden_issues();
                    if let Err(e) = self.settings.save_to_disk(&self.paths) {
                        self.toasts.push(ToastKind::Error, format!("{e:#}"));
                    } else {
                        self.toasts.push(
                            ToastKind::Success,
                            "Yasaklı ayarlar güvenli değerlere düzeltildi.",
                        );
                    }
                }
            }
        }

        self.toasts.render(ctx, &tokens);

        if self.updating || self.precompiling || self.game_running || self.nv_busy || self.checking_update {
            ctx.request_repaint_after(std::time::Duration::from_millis(120));
        }
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Vice-Pascal Launcher")
            .with_decorations(false)
            .with_inner_size([1060.0, 690.0])
            .with_min_inner_size([920.0, 600.0]),
        ..Default::default()
    };

    eframe::run_native(
        "Vice-Pascal Launcher",
        options,
        Box::new(|cc| Ok(Box::new(ViceLauncherApp::new(cc)))),
    )
}
