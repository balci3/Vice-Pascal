//! All egui pages. `VpApp` lives in main.rs; the pages are inherent methods
//! so they can reach app state directly. Buttons never call job starters
//! inside an immutable borrow — they record a `UiAction` that runs after the
//! borrowed sections end.

use std::path::Path;

use eframe::egui::{self, Color32, RichText, Ui};

use crate::i18n::phase_text;
use crate::jobs::LogSource;
use crate::manifest::{IssueKind, PlanMode};
use crate::settings::{Channel, Lang};
use crate::util::{fmt_bytes, is_newer, short_date};
use crate::{Page, VpApp, launcher};

/// Vice-palette accents.
const PINK: Color32 = Color32::from_rgb(255, 92, 176);
const CYAN: Color32 = Color32::from_rgb(0, 210, 255);
const GREEN: Color32 = Color32::from_rgb(90, 220, 120);
const AMBER: Color32 = Color32::from_rgb(240, 190, 80);
const RED: Color32 = Color32::from_rgb(240, 98, 98);
const PANEL_BG: Color32 = Color32::from_gray(26);

/// Deferred side effects of a page render.
#[derive(PartialEq)]
enum UiAction {
    None,
    Check,
    ApplyUpdate,
    CancelJob,
    Verify,
    Repair,
    Launch,
    Stop,
    OpenRoot,
    Browse,
    SaveSettings,
    GotoUpdate,
    GotoSettings,
}

/// Top bar + left navigation + the selected page.
pub fn chrome(app: &mut VpApp, ctx: &egui::Context) {
    let t = app.t;

    egui::TopBottomPanel::top("vp_top").exact_height(56.0).show(ctx, |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    RichText::new(format!("🌴 {}", t.app_title))
                        .strong()
                        .size(18.0)
                        .color(PINK),
                );
                ui.label(RichText::new(t.app_sub).size(11.0).weak());
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if app.job.busy() {
                    ui.spinner();
                    ui.label(RichText::new(phase_text(t, app.job.phase())).color(CYAN));
                } else if let Some(v) = &app.local_version {
                    ui.label(RichText::new(format!("{}: {v}", t.status_local)).weak());
                }
            });
        });
    });

    egui::SidePanel::left("vp_nav")
        .resizable(false)
        .exact_width(186.0)
        .show(ctx, |ui| {
            ui.add_space(10.0);
            nav_btn(ui, app, Page::Status, "📊", t.nav_status);
            nav_btn(ui, app, Page::Update, "⬇️", t.nav_update);
            nav_btn(ui, app, Page::Launch, "▶️", t.nav_launch);
            nav_btn(ui, app, Page::Log, "📜", t.nav_log);
            nav_btn(ui, app, Page::Settings, "⚙️", t.nav_settings);
            ui.add_space(14.0);
            ui.separator();
            // Protected regions: permanent reminder with lock icons.
            ui.label(RichText::new(t.status_protected).strong().color(CYAN));
            ui.label(RichText::new(t.status_prot_note).size(10.5).weak());
            ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!("vp-launcher v{}", env!("CARGO_PKG_VERSION")))
                        .size(10.0)
                        .weak(),
                );
            });
        });

    egui::CentralPanel::default().show(ctx, |ui| {
        banners(app, ui);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(4.0);
                match app.page {
                    Page::Status => app.page_status(ui, ctx),
                    Page::Update => app.page_update(ui, ctx),
                    Page::Launch => app.page_launch(ui, ctx),
                    Page::Log => app.page_log(ui),
                    Page::Settings => app.page_settings(ui, ctx),
                }
            });
    });
}

fn nav_btn(ui: &mut Ui, app: &mut VpApp, page: Page, icon: &str, label: &str) {
    let selected = app.page == page;
    let fill = if selected {
        PINK.linear_multiply(0.28)
    } else {
        Color32::TRANSPARENT
    };
    let clicked = ui
        .add_sized(
            [162.0, 32.0],
            egui::Button::new(RichText::new(format!("{icon}  {label}")).size(14.0))
                .fill(fill),
        )
        .clicked();
    if clicked {
        app.page = page;
    }
}

fn banners(app: &mut VpApp, ui: &mut Ui) {
    // Reboot-pending banner (survives across pages until the OS applied the
    // deferred swaps).
    if !app.pending_reboot.is_empty() {
        let list = app.pending_reboot.join(", ");
        let txt = format!("{} {list}", app.t.status_pending_reboot);
        banner(ui, AMBER, &txt);
    }
    let mut clear_err = false;
    let mut clear_info = false;
    if let Some(e) = app.err.clone() {
        if banner(ui, RED, &e) {
            clear_err = true;
        }
    }
    if let Some(i) = app.info.clone() {
        if banner(ui, GREEN, &i) {
            clear_info = true;
        }
    }
    if clear_err {
        app.err = None;
    }
    if clear_info {
        app.info = None;
    }
}

/// Colored message bar; returns true when its close button was clicked.
fn banner(ui: &mut Ui, color: Color32, msg: &str) -> bool {
    let mut closed = false;
    egui::Frame::default()
        .fill(color.linear_multiply(0.14))
        .stroke(egui::Stroke::new(1.0_f32, color.linear_multiply(0.6)))
        .corner_radius(6)
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(msg).color(color).size(12.5));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("✖").clicked() {
                        closed = true;
                    }
                });
            });
        });
    ui.add_space(4.0);
    closed
}

// ---------------------------------------------------------------------------
// Status page
// ---------------------------------------------------------------------------

impl VpApp {
    pub fn page_status(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let t = self.t;
        let mut act = UiAction::None;
        ui.heading(t.status_title);
        ui.add_space(8.0);

        let busy = self.job.busy();
        let root_txt = self
            .root()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| t.status_root_unset.to_string());
        let channel_txt = if self.settings.channel == Channel::Nightly {
            t.set_nightly
        } else {
            t.set_stable
        };

        egui::Grid::new("status_grid")
            .num_columns(2)
            .spacing([14.0, 6.0])
            .striped(true)
            .show(ui, |ui| {
                ui.label(RichText::new(t.status_root).strong());
                ui.label(root_txt.as_str());
                ui.end_row();
                ui.label(RichText::new(t.status_local).strong());
                ui.label(
                    self.local_version
                        .clone()
                        .unwrap_or_else(|| t.unknown.to_string()),
                );
                ui.end_row();
                ui.label(RichText::new(t.status_repo).strong());
                ui.label(self.settings.repo.clone());
                ui.end_row();
                ui.label(RichText::new(t.status_channel).strong());
                ui.label(channel_txt);
                ui.end_row();
                ui.label(RichText::new(t.status_remote).strong());
                ui.horizontal(|ui| match &self.release {
                    Some(r) => {
                        ui.label(RichText::new(r.tag_name.clone()).strong().color(PINK));
                        if r.prerelease {
                            ui.label(RichText::new(format!("[{}]", t.update_prerelease)).color(AMBER));
                        }
                        if !r.html_url.is_empty() {
                            ui.hyperlink_to("GitHub", r.html_url.clone());
                        }
                    }
                    None => {
                        ui.weak(t.status_not_checked);
                    }
                });
                ui.end_row();
            });

        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!busy, egui::Button::new(t.status_check))
                .clicked()
            {
                act = UiAction::Check;
            }
            if ui.button(t.status_go_update).clicked() {
                act = UiAction::GotoUpdate;
            }
        });

        // Version verdict once a check completed.
        if let (Some(rel), Some(plan)) = (&self.release, &self.plan) {
            ui.add_space(8.0);
            let local = self.local_version.clone().unwrap_or_else(|| t.unknown.to_string());
            if plan.entries.is_empty() && plan.mode == PlanMode::PerFileUrls {
                ui.colored_label(GREEN, format!("{} ({})", t.status_up_to_date, rel.tag_name));
            } else if is_newer(&rel.tag_name, self.local_version.as_deref()) {
                let detail = match plan.mode {
                    PlanMode::PerFileUrls => format!(
                        "{} {} ({})",
                        plan.entries.len(),
                        t.files_word,
                        fmt_bytes(plan.total_bytes)
                    ),
                    PlanMode::ZipAsset => t.update_mode_zip.to_string(),
                };
                ui.colored_label(AMBER, format!("{}: {} → {} — {detail}", t.status_newer, local, rel.tag_name));
            } else {
                ui.colored_label(CYAN, format!("{}: {} / {}", t.status_older, local, rel.tag_name));
            }
        }

        // Protected regions box.
        ui.add_space(16.0);
        egui::Frame::default()
            .fill(PANEL_BG)
            .corner_radius(8)
            .inner_margin(egui::Margin::same(12))
            .show(ui, |ui| {
                ui.label(RichText::new(t.status_protected).strong().color(CYAN));
                ui.add_space(4.0);
                for line in [
                    t.status_prot_data,
                    t.status_prot_cache,
                    t.status_prot_logs,
                    t.status_prot_ini,
                    t.status_prot_saves,
                ] {
                    ui.label(format!("🔒 {line}"));
                }
                ui.add_space(4.0);
                ui.label(RichText::new(t.status_prot_note).weak().size(11.0));
            });

        match act {
            UiAction::Check => self.start_check(ctx, false),
            UiAction::GotoUpdate => self.page = Page::Update,
            _ => {}
        }
    }

    // -----------------------------------------------------------------------
    // Update page
    // -----------------------------------------------------------------------

    pub fn page_update(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let t = self.t;
        ui.heading(t.update_title);
        ui.add_space(6.0);

        if self.root().is_none() {
            ui.colored_label(AMBER, t.update_no_root);
            let mut act = UiAction::None;
            if ui.button(t.nav_settings).clicked() {
                act = UiAction::GotoSettings;
            }
            if act == UiAction::GotoSettings {
                self.page = Page::Settings;
            }
            return;
        }

        let mut act = UiAction::None;
        let busy = self.job.busy();

        ui.horizontal(|ui| {
            if ui
                .add_enabled(!busy, egui::Button::new(t.status_check))
                .clicked()
            {
                act = UiAction::Check;
            }
            if busy {
                ui.spinner();
                ui.label(RichText::new(phase_text(t, self.job.phase())).color(CYAN));
                if ui.button(t.update_cancel).clicked() {
                    act = UiAction::CancelJob;
                }
            }
        });

        self.progress_ui(ui);

        // Release card.
        if let Some(rel) = &self.release {
            ui.add_space(10.0);
            egui::Frame::default()
                .fill(PANEL_BG)
                .corner_radius(8)
                .inner_margin(egui::Margin::same(12))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(rel.tag_name.clone()).strong().size(17.0).color(PINK));
                        if rel.prerelease {
                            ui.label(RichText::new(format!("[{}]", t.update_prerelease)).color(AMBER));
                        }
                    });
                    if !rel.name.is_empty() && rel.name != rel.tag_name {
                        ui.label(RichText::new(rel.name.clone()).weak());
                    }
                    ui.horizontal(|ui| {
                        ui.label(format!("{}: {}", t.update_published, short_date(&rel.published_at)));
                        if !rel.html_url.is_empty() {
                            ui.hyperlink_to("GitHub", rel.html_url.clone());
                        }
                    });
                    if !rel.body.trim().is_empty() {
                        ui.add_space(4.0);
                        // MVP markdown: plain wrapped text in a scroll area.
                        egui::CollapsingHeader::new(t.update_notes)
                            .default_open(false)
                            .show(ui, |ui| {
                                egui::ScrollArea::vertical()
                                    .max_height(240.0)
                                    .auto_shrink([false, false])
                                    .show(ui, |ui| {
                                        ui.label(RichText::new(rel.body.clone()).size(12.5));
                                    });
                            });
                    }
                });
        } else if !busy {
            ui.add_space(8.0);
            ui.weak(t.update_need_check);
        }

        // Plan card.
        if let Some(plan) = &self.plan {
            ui.add_space(10.0);
            ui.separator();
            ui.label(RichText::new(match plan.mode {
                PlanMode::PerFileUrls => t.update_mode_files,
                PlanMode::ZipAsset => t.update_mode_zip,
            })
            .color(CYAN)
            .size(12.0));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(format!(
                    "{}: {}",
                    t.update_files_changed,
                    if plan.mode == PlanMode::ZipAsset {
                        "?".to_string()
                    } else {
                        format!("{} ({})", plan.entries.len(), fmt_bytes(plan.total_bytes))
                    }
                ));
                ui.separator();
                ui.label(format!("{}: {}", t.update_unchanged, plan.unchanged));
                if !plan.protected_skipped.is_empty() {
                    ui.separator();
                    ui.label(format!(
                        "{}: {}",
                        t.update_protected_skipped,
                        plan.protected_skipped.len()
                    ));
                }
            });

            if !plan.entries.is_empty() || !plan.protected_skipped.is_empty() {
                egui::CollapsingHeader::new(format!(
                    "{} ({})",
                    t.update_file_list,
                    plan.entries.len()
                ))
                .default_open(false)
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(220.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for e in &plan.entries {
                                ui.horizontal(|ui| {
                                    ui.monospace(RichText::new(e.rel.clone()).size(12.0));
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.weak(fmt_bytes(e.size));
                                        },
                                    );
                                });
                            }
                            if !plan.protected_skipped.is_empty() {
                                ui.separator();
                                ui.weak(t.update_protected_skipped);
                                for p in &plan.protected_skipped {
                                    ui.label(
                                        RichText::new(format!("🔒 {p}")).weak().size(12.0),
                                    );
                                }
                            }
                        });
                });
            }

            ui.add_space(8.0);
            let can_apply = plan.mode == PlanMode::ZipAsset || !plan.entries.is_empty();
            if can_apply {
                if ui
                    .add_enabled(!busy, egui::Button::new(t.update_apply))
                    .clicked()
                {
                    act = UiAction::ApplyUpdate;
                }
            } else {
                ui.colored_label(GREEN, t.update_up_to_date);
            }
        }

        // Last apply report.
        if let Some(rep) = &self.report {
            ui.add_space(10.0);
            ui.colored_label(
                GREEN,
                format!("{} — {} {}", t.update_done, rep.updated, t.files_word),
            );
            if !rep.deferred.is_empty() {
                ui.colored_label(
                    AMBER,
                    format!("{}: {}", t.update_reboot_needed, rep.deferred.join(", ")),
                );
            }
        }

        // Verify install.
        ui.add_space(14.0);
        ui.separator();
        ui.label(RichText::new(t.update_verify).strong().size(15.0));
        let have_manifest = self.manifest.is_some() || self.installed_manifest.is_some();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!busy && have_manifest, egui::Button::new(t.update_verify_run))
                .clicked()
            {
                act = UiAction::Verify;
            }
            if !have_manifest {
                ui.weak(t.update_verify_need);
            }
        });
        if let Some(issues) = &self.verify {
            if issues.is_empty() {
                ui.colored_label(GREEN, t.update_verify_ok);
            } else {
                ui.colored_label(
                    AMBER,
                    format!("{} ({})", t.update_verify_issues, issues.len()),
                );
                egui::ScrollArea::vertical()
                    .max_height(200.0)
                    .auto_shrink([false, false])
                    .id_salt("verify_list")
                    .show(ui, |ui| {
                        for iss in issues {
                            ui.horizontal(|ui| {
                                let (icon, kind, color) = match &iss.kind {
                                    IssueKind::Missing => ("❌", t.update_issue_missing, RED),
                                    IssueKind::Corrupt { .. } => {
                                        ("⚠", t.update_issue_corrupt, AMBER)
                                    }
                                };
                                ui.label(icon);
                                ui.monospace(RichText::new(iss.rel.clone()).size(12.0));
                                ui.colored_label(color, kind);
                                ui.weak(fmt_bytes(iss.size));
                            });
                        }
                    });
                ui.add_space(6.0);
                if ui
                    .add_enabled(!busy, egui::Button::new(t.update_repair))
                    .clicked()
                {
                    act = UiAction::Repair;
                }
            }
        }

        match act {
            UiAction::Check => self.start_check(ctx, false),
            UiAction::ApplyUpdate => self.start_update(ctx),
            UiAction::CancelJob => self.job.request_cancel(),
            UiAction::Verify => self.start_verify(ctx),
            UiAction::Repair => self.start_repair(ctx),
            _ => {}
        }
    }

    /// File + total progress bars for the running job.
    fn progress_ui(&self, ui: &mut Ui) {
        let t = self.t;
        let st = self.job.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.busy {
            return;
        }
        ui.add_space(8.0);
        egui::Frame::default()
            .fill(PANEL_BG)
            .corner_radius(8)
            .inner_margin(egui::Margin::same(12))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(phase_text(t, st.phase)).strong().color(CYAN));
                    if !st.message.is_empty() {
                        ui.label(RichText::new(st.message.clone()).weak());
                    }
                });
                if !st.file_current.is_empty() {
                    ui.label(RichText::new(st.file_current.clone()).size(11.5).weak());
                }
                let bytes_mode = st.bytes_total > 0;
                let file_frac = frac(st.file_done, st.file_total);
                let file_text = if bytes_mode {
                    format!(
                        "{}: {} / {}",
                        t.update_progress_file,
                        fmt_bytes(st.file_done),
                        fmt_bytes(st.file_total)
                    )
                } else {
                    format!("{} / {}", st.file_done, st.file_total)
                };
                ui.add(egui::ProgressBar::new(file_frac).text(file_text).desired_height(16.0));
                let total_frac = if bytes_mode {
                    frac(st.bytes_done + st.file_done, st.bytes_total)
                } else {
                    file_frac
                };
                let total_text = if bytes_mode {
                    format!(
                        "{}: {} / {} — {}/{} {}",
                        t.update_progress_total,
                        fmt_bytes(st.bytes_done.saturating_add(st.file_done)),
                        fmt_bytes(st.bytes_total),
                        st.files_done,
                        st.files_total,
                        t.files_word
                    )
                } else {
                    format!("{}/{} {}", st.files_done.max(st.file_done as usize), st.files_total, t.files_word)
                };
                ui.add(egui::ProgressBar::new(total_frac).text(total_text).desired_height(16.0));
            });
    }

    // -----------------------------------------------------------------------
    // Launch page
    // -----------------------------------------------------------------------

    pub fn page_launch(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let t = self.t;
        let mut act = UiAction::None;
        ui.heading(t.launch_title);
        ui.add_space(8.0);

        let Some(root) = self.root() else {
            ui.colored_label(AMBER, t.update_no_root);
            if ui.button(t.nav_settings).clicked() {
                self.page = Page::Settings;
            }
            return;
        };

        if self.profiles.is_empty() {
            ui.colored_label(AMBER, t.launch_no_profiles);
            ui.add_space(8.0);
            if ui.button(t.launch_open_root).clicked() {
                act = UiAction::OpenRoot;
            }
            if act == UiAction::OpenRoot {
                launcher::open_in_explorer(&root);
            }
            return;
        }

        // Combo over a clone so `selected_profile` can be mutated.
        let profiles = self.profiles.clone();
        if self.selected_profile >= profiles.len() {
            self.selected_profile = 0;
        }
        ui.label(RichText::new(t.launch_profile).strong());
        egui::ComboBox::from_id_salt("launch_profile")
            .width(340.0)
            .selected_text(profiles[self.selected_profile].label.clone())
            .show_ui(ui, |ui| {
                for (i, p) in profiles.iter().enumerate() {
                    ui.selectable_value(&mut self.selected_profile, i, p.label.clone());
                }
            });
        ui.weak(launcher::describe(&profiles[self.selected_profile].kind));

        ui.add_space(12.0);
        let running = self.game.is_some();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!running, egui::Button::new(t.launch_start))
                .clicked()
            {
                act = UiAction::Launch;
            }
            if ui
                .add_enabled(running, egui::Button::new(t.launch_stop))
                .clicked()
            {
                act = UiAction::Stop;
            }
        });
        ui.add_space(6.0);
        match &self.game {
            Some(g) => {
                ui.colored_label(
                    GREEN,
                    format!("● {} — {} (pid {})", t.launch_running, g.label, g.pid),
                );
            }
            None => {
                ui.weak(format!("○ {}", t.launch_idle));
            }
        }

        ui.add_space(12.0);
        ui.label(RichText::new(t.launch_hint).weak().size(11.5));
        ui.add_space(6.0);
        if ui.button(t.launch_open_root).clicked() {
            launcher::open_in_explorer(&root);
        }
        ui.add_space(10.0);
        ui.label(RichText::new(t.launch_protected).color(CYAN).size(12.0));

        match act {
            UiAction::Launch => self.do_launch(ctx),
            UiAction::Stop => self.do_stop(),
            UiAction::OpenRoot => launcher::open_in_explorer(&root),
            _ => {}
        }
    }

    // -----------------------------------------------------------------------
    // Log page
    // -----------------------------------------------------------------------

    pub fn page_log(&mut self, ui: &mut Ui) {
        let t = self.t;
        ui.horizontal(|ui| {
            ui.heading(t.log_title);
            ui.separator();
            ui.checkbox(&mut self.log_autoscroll, t.log_autoscroll);
            if ui.button(t.log_clear).clicked() {
                if let Ok(mut v) = self.log.lock() {
                    v.clear();
                }
            }
        });
        ui.add_space(6.0);

        let autoscroll = self.log_autoscroll;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .stick_to_bottom(autoscroll)
            .id_salt("log_scroll")
            .show(ui, |ui| {
                let guard = self.log.lock().unwrap_or_else(|e| e.into_inner());
                if guard.is_empty() {
                    ui.weak(t.log_empty);
                    return;
                }
                // Render at most the last 2000 lines to keep frames cheap.
                let start = guard.len().saturating_sub(2000);
                for l in guard.iter().skip(start) {
                    let (tag, color) = match l.src {
                        LogSource::Game => ("GAME", Color32::from_rgb(170, 225, 170)),
                        LogSource::Updater => ("UPDT", Color32::from_rgb(130, 185, 255)),
                        LogSource::Launcher => ("LNCH", Color32::from_rgb(255, 190, 120)),
                        LogSource::System => ("SYS", Color32::from_gray(150)),
                    };
                    ui.horizontal(|ui| {
                        ui.monospace(RichText::new(format!("[{}]", l.ts)).weak().size(11.5));
                        ui.monospace(RichText::new(tag).color(color).size(11.5));
                        ui.label(RichText::new(l.text.clone()).size(12.5));
                    });
                }
            });
    }

    // -----------------------------------------------------------------------
    // Settings page
    // -----------------------------------------------------------------------

    pub fn page_settings(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let t = self.t;
        let mut act = UiAction::None;
        ui.heading(t.set_title);
        ui.add_space(8.0);

        egui::Grid::new("settings_grid")
            .num_columns(2)
            .spacing([14.0, 8.0])
            .show(ui, |ui| {
                // Package root
                ui.label(RichText::new(t.set_root).strong());
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.root_edit)
                            .desired_width(430.0)
                            .hint_text("C:\\Games\\Larp"),
                    );
                    if ui.button(t.set_browse).clicked() {
                        act = UiAction::Browse;
                    }
                });
                ui.end_row();
                ui.label("");
                ui.label(RichText::new(t.set_root_hint).weak().size(11.0));
                ui.end_row();

                // GitHub repo
                ui.label(RichText::new(t.set_repo).strong());
                ui.add(
                    egui::TextEdit::singleline(&mut self.repo_edit)
                        .desired_width(280.0)
                        .hint_text("gamingwithhomie/larp"),
                );
                ui.end_row();

                // Channel
                ui.label(RichText::new(t.set_channel).strong());
                let mut ch = self.settings.channel;
                let ch_label = match ch {
                    Channel::Stable => t.set_stable,
                    Channel::Nightly => t.set_nightly,
                };
                egui::ComboBox::from_id_salt("channel_combo")
                    .selected_text(ch_label)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut ch, Channel::Stable, t.set_stable);
                        ui.selectable_value(&mut ch, Channel::Nightly, t.set_nightly);
                    });
                if ch != self.settings.channel {
                    self.settings.channel = ch;
                    act = UiAction::SaveSettings;
                }
                ui.end_row();

                // Language
                ui.label(RichText::new(t.set_lang).strong());
                let mut lang = self.settings.lang;
                let lang_label = match lang {
                    Lang::Tr => "Türkçe",
                    Lang::En => "English",
                };
                egui::ComboBox::from_id_salt("lang_combo")
                    .selected_text(lang_label)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut lang, Lang::Tr, "Türkçe");
                        ui.selectable_value(&mut lang, Lang::En, "English");
                    });
                if lang != self.settings.lang {
                    self.settings.lang = lang;
                    act = UiAction::SaveSettings;
                }
                ui.end_row();
            });

        // Live validation hints.
        ui.add_space(6.0);
        let root_trimmed = self.root_edit.trim();
        if !root_trimmed.is_empty() && !root_looks_like_package(Path::new(root_trimmed)) {
            ui.colored_label(AMBER, t.set_root_warn);
        }
        if !root_trimmed.is_empty() || !self.repo_edit.trim().is_empty() {
            let repo_ok = {
                let r = self.repo_edit.trim();
                let parts: Vec<&str> = r.split('/').collect();
                parts.len() == 2 && !parts[0].is_empty() && !parts[1].is_empty() && !r.contains(char::is_whitespace)
            };
            if !repo_ok {
                ui.colored_label(RED, t.set_repo_invalid);
            }
        }

        ui.add_space(10.0);
        if ui.button(t.set_save).clicked() {
            act = UiAction::SaveSettings;
        }

        match act {
            UiAction::Browse => {
                if let Some(p) = rfd::FileDialog::new()
                    .set_title(t.set_browse_title)
                    .pick_folder()
                {
                    self.root_edit = p.display().to_string();
                    self.commit_settings(ctx);
                }
            }
            UiAction::SaveSettings => self.commit_settings(ctx),
            _ => {}
        }
    }
}

/// Progress bar fraction helper (0.0..=1.0).
fn frac(done: u64, total: u64) -> f32 {
    if total == 0 {
        0.0
    } else {
        ((done as f64 / total as f64).clamp(0.0, 1.0)) as f32
    }
}

/// Soft check used for the settings warning: a plausible Larp package root
/// has a `bin\` folder or at least one `.cmd` script.
fn root_looks_like_package(p: &Path) -> bool {
    if p.join("bin").is_dir() {
        return true;
    }
    std::fs::read_dir(p)
        .map(|rd| {
            rd.flatten().any(|e| {
                e.path()
                    .extension()
                    .map(|x| x.eq_ignore_ascii_case("cmd"))
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false)
}
