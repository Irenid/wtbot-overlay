//! Settings -> Backup & Share tab: clear contents summary, single-file full export, granular
//! partial exports, auto-detecting import (File / Drag & Drop / Clipboard `wtov1:...` / JSON /
//! legacy v1), interactive security preview with hotkey quarantine, protected manual backups
//! (`backups/manual/`), and size-limited auto-backups (`backups/auto/`) with 1-click delete & restore.

use std::time::{SystemTime, UNIX_EPOCH};

use egui::{Color32, CornerRadius, Stroke, Vec2};
use overlay_core::bundle::{
    DecodedPackage, ExportSelection, ImportMergeMode, ImportOptions, ImportPreview,
    OverlayFragment, OverlayPackage, PackageMeta, ProfileImportMode, analyze_import, apply_import,
};
use overlay_core::config::{ClientConfig, MAX_AUTO_BACKUP_MAX_MB, MIN_AUTO_BACKUP_MAX_MB};
use overlay_core::hud_schema::HudWorkspace;
use overlay_core::i18n::{BackupText, UiLanguage};
use overlay_core::state::AppSnapshot;
use overlay_core::storage::{
    BackupContentsSummary, BackupEntry, BackupKind, BackupReason, PortableSettings,
    format_bytes_compact, format_unix_ms_utc,
};

use super::edit_mode::UiAction;
use super::theme::{
    BG_SETTINGS_CARD, BG_WELL, BORDER_SPECULAR_TOP, BORDER_WELL_SUBTLE, COLOR_DANGER, COLOR_DIM,
    COLOR_GOLD, COLOR_MUTED, COLOR_OK, COLOR_TEXT, COLOR_TEXT_BRIGHT, COLOR_UI_ACCENT, COLOR_WARN,
    font_mono, rt_accent, rt_micro, rt_mono, rt_ui, with_alpha,
};
use super::wt_widgets::{
    WtButtonTone, paint_hud_micro_pill, wt_clip_ui_x, wt_flat_row, wt_group_header,
    wt_measure_small_button_width, wt_segmented_control, wt_slider_f32, wt_small_button,
    wt_small_button_enabled, wt_text_input, wt_toggle_chip, wt_toggle_switch,
};

/// Transient UI state for the Backup & Share Settings tab.
#[derive(Debug)]
pub(crate) struct BackupTabState {
    pub(crate) full_include_server_url: bool,
    pub(crate) full_include_display_mode: bool,
    pub(crate) partial: ExportSelection,
    /// Tracks whether the per-profile picker is in "all profiles selected" mode vs explicit subset
    /// (so unchecking the last profile leaves 0 profiles selected instead of snapping back to all).
    pub(crate) partial_all_profiles: bool,
    pub(crate) manual_backup_label: String,
    pub(crate) import_input: String,
    pub(crate) last_consumed_import_seq: u64,
    pub(crate) decoded: Option<DecodedPackage>,
    pub(crate) preview: Option<ImportPreview>,
    pub(crate) import_opts: ImportOptions,
    pub(crate) status_msg: Option<(String, bool)>,
}

impl Default for BackupTabState {
    fn default() -> Self {
        let mut partial = ExportSelection::none();
        partial.hotkeys = true;
        partial.hud_profiles = true;
        Self {
            full_include_server_url: false,
            full_include_display_mode: false,
            partial,
            partial_all_profiles: true,
            manual_backup_label: String::new(),
            import_input: String::new(),
            last_consumed_import_seq: 0,
            decoded: None,
            preview: None,
            import_opts: ImportOptions::default(),
            status_msg: None,
        }
    }
}

impl BackupTabState {
    fn load_and_inspect(&mut self, raw: &str, config: &ClientConfig, workspace: &HudWorkspace) {
        match OverlayPackage::decode(raw) {
            Ok(decoded) => {
                let preview = analyze_import(&decoded, config, workspace);
                let opts = ImportOptions {
                    general: preview.has_general,
                    audio: preview.has_audio,
                    capture: preview.has_capture,
                    updater_policy: preview.has_updater_policy,
                    hotkeys: preview.has_hotkeys,
                    hud_profiles: preview.has_hud_profiles,
                    hud_auto_switch: preview.has_hud_auto_switch,
                    hud_templates: preview.has_hud_templates,
                    hud_saved_styles: preview.has_hud_saved_styles,
                    windowed: preview.has_windowed,
                    // Security invariant: Tier-2 & quarantined hotkeys always start unchecked!
                    allow_quarantined_hotkeys: false,
                    preserve_edit_mode_hotkey: true,
                    apply_personal_server_url: false,
                    apply_personal_display_mode: false,
                    ..ImportOptions::default()
                };
                self.decoded = Some(decoded);
                self.preview = Some(preview);
                self.import_opts = opts;
                self.status_msg = None;
            }
            Err(err) => {
                self.decoded = None;
                self.preview = None;
                self.status_msg = Some((err, true));
            }
        }
    }
}

fn format_contents_summary(summary: BackupContentsSummary, bt: &BackupText) -> String {
    let mut parts = vec![
        format!("{} {}", summary.profile_count, bt.profiles_short),
        format!("{} {}", summary.node_count, bt.widgets_short),
        format!("{} {}", summary.hotkey_count, bt.hotkeys_short),
    ];
    if summary.template_count > 0 {
        parts.push(format!("{} {}", summary.template_count, bt.templates_short));
    }
    if summary.style_count > 0 {
        parts.push(format!("{} {}", summary.style_count, bt.styles_short));
    }
    parts.join(" · ")
}

const fn backup_reason_label(reason: BackupReason, bt: &BackupText) -> &'static str {
    match reason {
        BackupReason::Manual => bt.reason_manual,
        BackupReason::AutoEdit => bt.reason_edit,
        BackupReason::PreImport => bt.reason_import,
        BackupReason::PreRestore => bt.reason_restore,
        BackupReason::PreReset => bt.reason_reset,
        BackupReason::Legacy => bt.reason_legacy,
    }
}

fn render_backup_entry_row(
    ui: &mut egui::Ui,
    entry: &BackupEntry,
    now_ms: u64,
    lang: UiLanguage,
    bt: &BackupText,
    actions: &mut Vec<UiAction>,
) {
    let date_txt = format_unix_ms_utc(entry.created_unix_ms);
    let age_txt = lang.format_elapsed_since(
        now_ms,
        (entry.created_unix_ms > 0).then_some(entry.created_unix_ms),
    );
    let size_txt = format_bytes_compact(entry.size_bytes);
    let contents_txt = format_contents_summary(entry.summary, bt);
    let reason_txt = backup_reason_label(entry.reason, bt);

    let badge_col = match entry.kind {
        BackupKind::Manual => COLOR_OK,
        BackupKind::Auto => match entry.reason {
            BackupReason::PreImport | BackupReason::PreRestore | BackupReason::PreReset => {
                COLOR_GOLD
            }
            _ => COLOR_UI_ACCENT,
        },
    };
    let card_resp = egui::Frame::new()
        .fill(BG_SETTINGS_CARD)
        .stroke(Stroke::new(1.0_f32, BORDER_WELL_SUBTLE))
        .corner_radius(CornerRadius::same(2))
        .inner_margin(egui::Margin {
            left: 11,
            right: 8,
            top: 5,
            bottom: 5,
        })
        .show(ui, |ui| {
            let row_w = ui.available_width().max(160.0);
            ui.set_min_width(row_w);
            wt_clip_ui_x(ui);
            let del_w = wt_measure_small_button_width(ui, &[bt.delete_btn], 42.0);
            let rst_w = wt_measure_small_button_width(ui, &[bt.restore_btn], 48.0);
            let btns_w = del_w + rst_w + 5.0;
            let left_w = (row_w - btns_w - 8.0).max(80.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.allocate_ui_with_layout(
                    Vec2::new(left_w, 32.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_min_width(left_w);
                        ui.set_max_width(left_w);
                        wt_clip_ui_x(ui);
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            if let Some(label) = &entry.label {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = 5.0;
                                        ui.label(rt_mono(&size_txt, 10.0, COLOR_DIM));
                                        paint_hud_micro_pill(ui, reason_txt, badge_col, 1.0);
                                        ui.label(rt_mono(&date_txt, 10.0, COLOR_MUTED));
                                        ui.with_layout(
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.add(
                                                    egui::Label::new(rt_accent(
                                                        label,
                                                        11.5,
                                                        COLOR_TEXT_BRIGHT,
                                                    ))
                                                    .truncate(),
                                                );
                                            },
                                        );
                                    },
                                );
                            } else {
                                ui.label(rt_mono(&date_txt, 10.5, COLOR_TEXT_BRIGHT));
                                paint_hud_micro_pill(ui, reason_txt, badge_col, 1.0);
                                ui.label(rt_mono(&size_txt, 10.0, COLOR_DIM));
                            }
                        });
                        ui.add(
                            egui::Label::new(rt_micro(
                                format!("{contents_txt}  ·  {age_txt}"),
                                9.5,
                                COLOR_MUTED,
                            ))
                            .truncate(),
                        );
                    },
                );

                ui.allocate_ui_with_layout(
                    Vec2::new(btns_w, 28.0),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        if wt_small_button(ui, bt.delete_btn, WtButtonTone::GhostDanger)
                            .on_hover_text(bt.delete_tip)
                            .clicked()
                        {
                            actions.push(UiAction::DeleteSettingsBackup {
                                kind: entry.kind,
                                file_name: entry.file_name.clone(),
                            });
                        }
                        if wt_small_button(ui, bt.restore_btn, WtButtonTone::Standard).clicked() {
                            actions.push(UiAction::RestoreSettingsBackup {
                                kind: entry.kind,
                                file_name: entry.file_name.clone(),
                            });
                        }
                    },
                );
            });
        });
    let cr = card_resp.response.rect;
    ui.painter().rect_filled(
        egui::Rect::from_min_max(cr.min, egui::Pos2::new(cr.min.x + 2.5, cr.max.y)),
        CornerRadius::ZERO,
        badge_col,
    );
    ui.painter().line_segment(
        [
            egui::Pos2::new(cr.min.x + 3.0, cr.min.y + 1.0),
            egui::Pos2::new(cr.max.x - 1.0, cr.min.y + 1.0),
        ],
        Stroke::new(1.0_f32, BORDER_SPECULAR_TOP),
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_backup_share_tab(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    snap: &AppSnapshot,
    config: &mut ClientConfig,
    workspace: &mut HudWorkspace,
    lang: UiLanguage,
    state: &mut BackupTabState,
    actions: &mut Vec<UiAction>,
) {
    let bt = &lang.text().backup;
    let live_summary = BackupContentsSummary::from_runtime(config, workspace);
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));

    // Pick up any file loaded off-thread via native Open dialog or Drag & Drop.
    if let Some((seq, label, content)) = &snap.pending_import_payload
        && *seq != state.last_consumed_import_seq
    {
        state.last_consumed_import_seq = *seq;
        state.import_input = format!("/* Loaded from {label} */\n{content}");
        state.load_and_inspect(content, config, workspace);
        actions.push(UiAction::ClearPendingImportPayload);
    }

    // ── Read-only / Safe-Mode Notices (NixOS symlink or --safe-mode) ──
    if snap.settings_read_only || snap.safe_mode {
        egui::Frame::new()
            .fill(BG_WELL)
            .stroke(Stroke::new(1.0_f32, COLOR_WARN))
            .corner_radius(CornerRadius::same(2))
            .inner_margin(egui::Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 4.0;
                if snap.settings_read_only {
                    ui.add(egui::Label::new(rt_ui(bt.read_only_notice, 11.0, COLOR_WARN)).wrap());
                }
                if snap.safe_mode {
                    ui.add(egui::Label::new(rt_ui(bt.safe_mode_notice, 11.0, COLOR_WARN)).wrap());
                }
                if wt_small_button(ui, bt.copy_settings_json_btn, WtButtonTone::Standard).clicked()
                {
                    let portable = PortableSettings::from_runtime(config, workspace);
                    if let Ok(json) = serde_json::to_string_pretty(&portable) {
                        ctx.copy_text(json.clone());
                        crate::platform::clipboard::write_text(json);
                        state.status_msg = Some((bt.copied_json_status.to_owned(), false));
                    }
                }
            });
        ui.add_space(6.0);
    }

    // ── 0. Live Summary: What Gets Copied vs Excluded ──
    egui::Frame::new()
        .fill(BG_WELL)
        .stroke(Stroke::new(1.0_f32, BORDER_WELL_SUBTLE))
        .corner_radius(CornerRadius::same(2))
        .inner_margin(egui::Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.label(rt_accent(bt.contents_title, 11.0, COLOR_TEXT_BRIGHT));
            let included_line = format!(
                "{} {} · {}",
                bt.contents_included_prefix,
                format_contents_summary(live_summary, bt),
                bt.contents_summary_settings
            );
            ui.add(egui::Label::new(rt_micro(included_line, 10.0, COLOR_OK)).wrap());
            let excluded_line = format!(
                "{} {}",
                bt.contents_excluded_prefix, bt.contents_excluded_body
            );
            ui.add(egui::Label::new(rt_micro(excluded_line, 10.0, COLOR_MUTED)).wrap());
        });
    ui.add_space(8.0);

    // ── 1. Your Personal Backups (`backups/manual/`) — Protected from auto-cleanup ──
    let manual_backups: Vec<&BackupEntry> = snap
        .available_backups
        .iter()
        .filter(|e| e.kind == BackupKind::Manual)
        .collect();
    let manual_total_bytes: u64 = manual_backups.iter().map(|e| e.size_bytes).sum();

    wt_group_header(ui, bt.grp_manual_backups, 0.0);
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let input_w = (ui.available_width() - 140.0).clamp(140.0, 260.0);
        wt_text_input(
            ui,
            &mut state.manual_backup_label,
            bt.manual_label_placeholder,
            input_w,
        );
        if wt_small_button(ui, bt.save_manual_btn, WtButtonTone::PrimaryBlue)
            .on_hover_text(bt.save_manual_tip)
            .clicked()
        {
            let label = std::mem::take(&mut state.manual_backup_label);
            actions.push(UiAction::CreateManualBackup { label });
        }
        ui.label(rt_mono(
            format!(
                "{} · {}",
                manual_backups.len(),
                format_bytes_compact(manual_total_bytes)
            ),
            10.0,
            COLOR_OK,
        ));
    });
    ui.add_space(4.0);
    if manual_backups.is_empty() {
        ui.add(egui::Label::new(rt_micro(bt.no_manual_backups, 10.0, COLOR_MUTED)).wrap());
    } else {
        ui.spacing_mut().item_spacing.y = 4.0;
        for entry in &manual_backups {
            render_backup_entry_row(ui, entry, now_ms, lang, bt, actions);
        }
    }

    // ── 2. Automatic Backups (`backups/auto/`) — Configurable Size Limit ──
    let auto_backups: Vec<&BackupEntry> = snap
        .available_backups
        .iter()
        .filter(|e| e.kind == BackupKind::Auto)
        .collect();
    let auto_total_bytes: u64 = auto_backups.iter().map(|e| e.size_bytes).sum();
    let auto_limit_bytes = config.backup.auto_backup_max_bytes();

    wt_group_header(ui, bt.grp_auto_backups, 14.0);
    wt_flat_row(
        ui,
        bt.auto_backup_toggle,
        Some(bt.auto_backup_toggle_tip),
        60.0,
        |ui| {
            let _ = wt_toggle_switch(ui, &mut config.backup.auto_backup_enabled);
        },
    );

    let prev_limit_mb = config.backup.auto_backup_max_mb;
    wt_flat_row(
        ui,
        bt.auto_backup_limit_label,
        Some(bt.auto_backup_limit_tip),
        220.0,
        |ui| {
            #[allow(clippy::cast_precision_loss)]
            let min_mb_f = MIN_AUTO_BACKUP_MAX_MB as f32;
            #[allow(clippy::cast_precision_loss)]
            let max_mb_f = MAX_AUTO_BACKUP_MAX_MB as f32;
            #[allow(clippy::cast_precision_loss)]
            let mut mb_f = config.backup.auto_backup_max_mb as f32;
            let lbl = format!("{} MB", config.backup.auto_backup_max_mb);
            if wt_slider_f32(ui, &mut mb_f, min_mb_f..=max_mb_f, Some(1.0), &lbl, 220.0).changed() {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                {
                    config.backup.auto_backup_max_mb =
                        mb_f.round().clamp(min_mb_f, max_mb_f) as u32;
                }
            }
        },
    );
    ui.add_space(3.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
        for preset_mb in [2_u32, 5, 10, 25, 50, 100] {
            let tone = if config.backup.auto_backup_max_mb == preset_mb {
                WtButtonTone::PrimaryBlue
            } else {
                WtButtonTone::Standard
            };
            if wt_small_button(ui, &format!("{preset_mb} MB"), tone).clicked() {
                config.backup.auto_backup_max_mb = preset_mb;
            }
        }
    });
    if config.backup.auto_backup_max_mb < prev_limit_mb {
        actions.push(UiAction::PruneAutoBackups);
    }

    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let usage_col = if auto_total_bytes >= auto_limit_bytes {
            COLOR_WARN
        } else {
            COLOR_TEXT
        };
        ui.label(rt_mono(
            format!(
                "{} {} / {} MB ({})",
                bt.auto_usage_prefix,
                format_bytes_compact(auto_total_bytes),
                config.backup.auto_backup_max_mb,
                auto_backups.len()
            ),
            10.0,
            usage_col,
        ));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if wt_small_button_enabled(
                ui,
                !auto_backups.is_empty(),
                bt.clear_auto_btn,
                WtButtonTone::GhostDanger,
            )
            .on_hover_text(bt.clear_auto_tip)
            .clicked()
            {
                actions.push(UiAction::ClearAutoBackups);
            }
        });
    });

    // Subtle visual storage quota bar.
    #[allow(clippy::cast_precision_loss)]
    let fill_frac = if auto_limit_bytes == 0 {
        0.0
    } else {
        (auto_total_bytes as f32 / auto_limit_bytes as f32).clamp(0.0, 1.0)
    };
    let bar_w = ui.available_width().max(120.0);
    let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(bar_w, 4.0), egui::Sense::hover());
    if ui.is_rect_visible(bar_rect) {
        ui.painter()
            .rect_filled(bar_rect, CornerRadius::same(1), BG_WELL);
        let used_rect = egui::Rect::from_min_size(
            bar_rect.min,
            Vec2::new((bar_rect.width() * fill_frac).round(), bar_rect.height()),
        );
        let fill_col = if fill_frac > 0.85 {
            COLOR_WARN
        } else {
            with_alpha(COLOR_UI_ACCENT, 0.85)
        };
        ui.painter()
            .rect_filled(used_rect, CornerRadius::same(1), fill_col);
    }

    ui.add_space(4.0);
    if auto_backups.is_empty() {
        ui.add(egui::Label::new(rt_micro(bt.no_auto_backups, 10.0, COLOR_MUTED)).wrap());
    } else {
        ui.spacing_mut().item_spacing.y = 4.0;
        for entry in &auto_backups {
            render_backup_entry_row(ui, entry, now_ms, lang, bt, actions);
        }
    }

    // ── 3. Full Setup Export (Single Portable File) ──
    wt_group_header(ui, bt.grp_full_backup, 14.0);

    wt_flat_row(
        ui,
        bt.full_backup_row,
        Some(bt.full_backup_tip),
        240.0,
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if wt_small_button(ui, bt.copy_all_code_btn, WtButtonTone::Standard).clicked() {
                let mut sel = ExportSelection::all_portable();
                sel.include_personal_server_url = state.full_include_server_url;
                sel.include_personal_display_mode = state.full_include_display_mode;
                match OverlayPackage::from_selection(
                    config,
                    workspace,
                    &sel,
                    PackageMeta::default(),
                )
                .and_then(|p| p.to_share_code())
                {
                    Ok(code) => {
                        ctx.copy_text(code.clone());
                        crate::platform::clipboard::write_text(code);
                        state.status_msg = Some((bt.copied_code_status.to_owned(), false));
                    }
                    Err(err) => state.status_msg = Some((err, true)),
                }
            }
            if wt_small_button(ui, bt.export_all_file_btn, WtButtonTone::PrimaryBlue).clicked() {
                let mut sel = ExportSelection::all_portable();
                sel.include_personal_server_url = state.full_include_server_url;
                sel.include_personal_display_mode = state.full_include_display_mode;
                match OverlayPackage::from_selection(
                    config,
                    workspace,
                    &sel,
                    PackageMeta::default(),
                )
                .and_then(|p| p.to_pretty_json())
                {
                    Ok(json) => {
                        actions.push(UiAction::OpenExportFileDialog {
                            suggested_name: "wtbot-overlay-setup.wtov.json".to_owned(),
                            content: json,
                        });
                    }
                    Err(err) => state.status_msg = Some((err, true)),
                }
            }
        },
    );

    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
        wt_toggle_chip(
            ui,
            &mut state.full_include_server_url,
            bt.personal_server_opt,
        );
        wt_toggle_chip(
            ui,
            &mut state.full_include_display_mode,
            bt.personal_display_opt,
        );
    });

    // ── 4. Save Individual Parts (Modular Export) ──
    wt_group_header(ui, bt.grp_partial_export, 14.0);

    ui.add_space(4.0);
    let hk_chip = format!("{} ({})", bt.part_hotkeys, live_summary.hotkey_count);
    let prof_chip = format!(
        "{} ({} · {})",
        bt.part_hud_profiles, live_summary.profile_count, live_summary.node_count
    );
    let tpl_chip = format!("{} ({})", bt.part_templates, live_summary.template_count);
    let style_chip = format!("{} ({})", bt.part_styles, live_summary.style_count);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
        wt_toggle_chip(ui, &mut state.partial.general, bt.part_general);
        wt_toggle_chip(ui, &mut state.partial.audio, bt.part_audio);
        wt_toggle_chip(ui, &mut state.partial.capture, bt.part_capture);
        wt_toggle_chip(ui, &mut state.partial.updater_policy, bt.part_updater);
        wt_toggle_chip(ui, &mut state.partial.hotkeys, &hk_chip);
        wt_toggle_chip(ui, &mut state.partial.hud_profiles, &prof_chip);
        wt_toggle_chip(ui, &mut state.partial.hud_auto_switch, bt.part_auto_switch);
        wt_toggle_chip(ui, &mut state.partial.hud_templates, &tpl_chip);
        wt_toggle_chip(ui, &mut state.partial.hud_saved_styles, &style_chip);
    });

    // Optional per-profile picker when exporting HUD Profiles and multiple profiles exist.
    if state.partial.hud_profiles && workspace.profiles.len() > 1 {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
            for prof in &workspace.profiles {
                let mut selected = state.partial_all_profiles
                    || state.partial.selected_profile_ids.contains(&prof.id);
                let disp = lang
                    .template_meta(&prof.id)
                    .map_or(prof.name.as_str(), |(n, _)| n);
                if wt_toggle_chip(ui, &mut selected, disp) {
                    if state.partial_all_profiles {
                        state.partial_all_profiles = false;
                        state.partial.selected_profile_ids = workspace
                            .profiles
                            .iter()
                            .filter(|p| p.id != prof.id)
                            .map(|p| p.id.clone())
                            .collect();
                    } else if selected {
                        if !state.partial.selected_profile_ids.contains(&prof.id) {
                            state.partial.selected_profile_ids.push(prof.id.clone());
                        }
                        if state.partial.selected_profile_ids.len() >= workspace.profiles.len() {
                            state.partial_all_profiles = true;
                            state.partial.selected_profile_ids.clear();
                        }
                    } else {
                        state
                            .partial
                            .selected_profile_ids
                            .retain(|id| id != &prof.id);
                    }
                }
            }
        });
    }

    // Explicit human-readable summary of what will be copied by the current partial selection.
    let mut selected_labels: Vec<String> = Vec::new();
    if state.partial.general {
        selected_labels.push(bt.part_general.to_owned());
    }
    if state.partial.audio {
        selected_labels.push(bt.part_audio.to_owned());
    }
    if state.partial.capture {
        selected_labels.push(bt.part_capture.to_owned());
    }
    if state.partial.updater_policy {
        selected_labels.push(bt.part_updater.to_owned());
    }
    if state.partial.hotkeys {
        selected_labels.push(hk_chip);
    }
    let effective_hud_profiles = state.partial.hud_profiles
        && (state.partial_all_profiles
            || workspace.profiles.len() <= 1
            || !state.partial.selected_profile_ids.is_empty());
    if effective_hud_profiles {
        let count = if state.partial_all_profiles || workspace.profiles.len() <= 1 {
            workspace.profiles.len()
        } else {
            state.partial.selected_profile_ids.len()
        };
        selected_labels.push(format!("{} ({count})", bt.part_hud_profiles));
    }
    if state.partial.hud_auto_switch {
        selected_labels.push(bt.part_auto_switch.to_owned());
    }
    if state.partial.hud_templates {
        selected_labels.push(tpl_chip);
    }
    if state.partial.hud_saved_styles {
        selected_labels.push(style_chip);
    }
    ui.add_space(3.0);
    if selected_labels.is_empty() {
        ui.add(egui::Label::new(rt_micro(bt.nothing_selected_hint, 10.0, COLOR_DIM)).wrap());
    } else {
        ui.add(
            egui::Label::new(rt_micro(
                format!(
                    "{} {}",
                    bt.selected_parts_summary_prefix,
                    selected_labels.join(", ")
                ),
                10.0,
                COLOR_MUTED,
            ))
            .wrap(),
        );
    }

    let mut export_sel = state.partial.clone();
    if !effective_hud_profiles {
        export_sel.hud_profiles = false;
        export_sel.selected_profile_ids.clear();
    }
    let can_export_parts = export_sel.any_selected();
    ui.add_space(5.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if wt_small_button_enabled(
            ui,
            can_export_parts,
            bt.export_parts_file_btn,
            WtButtonTone::Standard,
        )
        .clicked()
        {
            match OverlayPackage::from_selection(
                config,
                workspace,
                &export_sel,
                PackageMeta::default(),
            )
            .and_then(|p| p.to_pretty_json())
            {
                Ok(json) => actions.push(UiAction::OpenExportFileDialog {
                    suggested_name: "wtbot-overlay-part.wtov.json".to_owned(),
                    content: json,
                }),
                Err(err) => state.status_msg = Some((err, true)),
            }
        }
        if wt_small_button_enabled(
            ui,
            can_export_parts,
            bt.copy_parts_code_btn,
            WtButtonTone::PrimaryBlue,
        )
        .clicked()
        {
            match OverlayPackage::from_selection(
                config,
                workspace,
                &export_sel,
                PackageMeta::default(),
            )
            .and_then(|p| p.to_share_code())
            {
                Ok(code) => {
                    ctx.copy_text(code.clone());
                    crate::platform::clipboard::write_text(code);
                    state.status_msg = Some((bt.copied_code_status.to_owned(), false));
                }
                Err(err) => state.status_msg = Some((err, true)),
            }
        }
    });

    // ── 5. Import / Paste (File, Drag & Drop, Clipboard) ──
    wt_group_header(ui, bt.grp_import_paste, 14.0);

    wt_flat_row(
        ui,
        bt.import_source_row,
        Some(bt.import_source_tip),
        290.0,
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if wt_small_button(ui, bt.parse_text_btn, WtButtonTone::Standard).clicked() {
                let raw = state.import_input.clone();
                state.load_and_inspect(&raw, config, workspace);
            }
            if wt_small_button(ui, bt.paste_clipboard_btn, WtButtonTone::Standard).clicked() {
                if let Some(clip) = crate::platform::clipboard::read_text() {
                    state.import_input.clone_from(&clip);
                    state.load_and_inspect(&clip, config, workspace);
                } else {
                    state.status_msg = Some((bt.clipboard_empty_status.to_owned(), true));
                }
            }
            if wt_small_button(ui, bt.import_file_btn, WtButtonTone::PrimaryBlue).clicked() {
                actions.push(UiAction::OpenImportFileDialog);
            }
        },
    );

    ui.add_space(4.0);
    let edit_w = (ui.available_width() - 4.0).max(240.0);
    ui.add(
        egui::TextEdit::multiline(&mut state.import_input)
            .font(font_mono(10.0))
            .hint_text(bt.paste_placeholder)
            .desired_width(edit_w)
            .desired_rows(3),
    );
    ui.add_space(2.0);
    ui.label(rt_micro(bt.drop_hint, 9.5, COLOR_DIM));

    if let Some((msg, is_err)) = &state.status_msg {
        ui.add_space(4.0);
        let col = if *is_err { COLOR_DANGER } else { COLOR_OK };
        ui.add(egui::Label::new(rt_ui(msg, 11.0, col)).wrap());
    }

    // ── Security Import Preview Card ──
    if state.decoded.is_some() && state.preview.is_some() {
        ui.add_space(6.0);
        let mut do_apply = false;
        let mut do_cancel = false;
        let decoded = state.decoded.as_ref().expect("checked is_some");
        let preview = state.preview.as_ref().expect("checked is_some");
        egui::Frame::new()
            .fill(BG_WELL)
            .stroke(Stroke::new(1.0_f32, BORDER_WELL_SUBTLE))
            .corner_radius(CornerRadius::same(2))
            .inner_margin(egui::Margin::symmetric(8, 7))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                wt_clip_ui_x(ui);
                ui.spacing_mut().item_spacing.y = 5.0;

                let title = if preview.package_name.is_empty() {
                    format!("{} · {}", bt.preview_title_prefix, preview.kind_id)
                } else {
                    format!(
                        "{} · {} ({})",
                        bt.preview_title_prefix, preview.package_name, preview.kind_id
                    )
                };
                ui.add(egui::Label::new(rt_accent(title, 11.5, COLOR_TEXT_BRIGHT)).wrap());

                // Per-part checkboxes for sections actually present in this package.
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
                    if preview.has_general {
                        wt_toggle_chip(ui, &mut state.import_opts.general, bt.part_general);
                    }
                    if preview.has_audio {
                        wt_toggle_chip(ui, &mut state.import_opts.audio, bt.part_audio);
                    }
                    if preview.has_capture {
                        wt_toggle_chip(ui, &mut state.import_opts.capture, bt.part_capture);
                    }
                    if preview.has_updater_policy {
                        wt_toggle_chip(ui, &mut state.import_opts.updater_policy, bt.part_updater);
                    }
                    if preview.has_hotkeys {
                        let lbl = format!("{} ({})", bt.part_hotkeys, preview.hotkey_count);
                        wt_toggle_chip(ui, &mut state.import_opts.hotkeys, &lbl);
                    }
                    if preview.has_hud_profiles {
                        let lbl = format!(
                            "{} ({}, {} {})",
                            bt.part_hud_profiles,
                            preview.profile_count,
                            preview.node_count,
                            bt.widgets_short
                        );
                        wt_toggle_chip(ui, &mut state.import_opts.hud_profiles, &lbl);
                    }
                    if preview.has_hud_auto_switch {
                        wt_toggle_chip(
                            ui,
                            &mut state.import_opts.hud_auto_switch,
                            bt.part_auto_switch,
                        );
                    }
                    if preview.has_hud_templates {
                        let lbl = format!("{} ({})", bt.part_templates, preview.template_count);
                        wt_toggle_chip(ui, &mut state.import_opts.hud_templates, &lbl);
                    }
                    if preview.has_hud_saved_styles {
                        let lbl = format!("{} ({})", bt.part_styles, preview.style_count);
                        wt_toggle_chip(ui, &mut state.import_opts.hud_saved_styles, &lbl);
                    }
                    if matches!(decoded.package.fragment, OverlayFragment::HudNodes { .. }) {
                        ui.label(rt_mono(
                            format!("{} {}", preview.node_count, bt.widgets_short),
                            10.5,
                            COLOR_GOLD,
                        ));
                    }
                });

                // Conflict strategy (Merge vs Replace) or Profile Import Mode.
                if matches!(decoded.package.fragment, OverlayFragment::HudProfile { .. }) {
                    let active_is_builtin = workspace.is_active_profile_builtin();
                    if active_is_builtin
                        && state.import_opts.profile_mode == ProfileImportMode::ReplaceActive
                    {
                        state.import_opts.profile_mode = ProfileImportMode::AddAsNew;
                    }
                    wt_flat_row(ui, bt.profile_mode_label, None, 260.0, |ui| {
                        if active_is_builtin {
                            let opts = [
                                (ProfileImportMode::AddAsNew, bt.profile_add_new, false),
                                (
                                    ProfileImportMode::SaveAsTemplate,
                                    bt.profile_as_template,
                                    false,
                                ),
                            ];
                            wt_segmented_control(ui, &mut state.import_opts.profile_mode, &opts);
                        } else {
                            let opts = [
                                (ProfileImportMode::AddAsNew, bt.profile_add_new, false),
                                (
                                    ProfileImportMode::SaveAsTemplate,
                                    bt.profile_as_template,
                                    false,
                                ),
                                (
                                    ProfileImportMode::ReplaceActive,
                                    bt.profile_replace_active,
                                    false,
                                ),
                            ];
                            wt_segmented_control(ui, &mut state.import_opts.profile_mode, &opts);
                        }
                    });
                } else if matches!(
                    decoded.package.fragment,
                    OverlayFragment::Bundle(_) | OverlayFragment::Hotkeys { .. }
                ) {
                    wt_flat_row(ui, bt.merge_mode_label, None, 190.0, |ui| {
                        let opts = [
                            (ImportMergeMode::Merge, bt.mode_merge, false),
                            (ImportMergeMode::Replace, bt.mode_replace, false),
                        ];
                        wt_segmented_control(ui, &mut state.import_opts.merge_mode, &opts);
                    });
                }

                // Security warnings
                if !preview.quarantined_hotkeys.is_empty() && state.import_opts.hotkeys {
                    ui.add(
                        egui::Label::new(rt_ui(
                            format!(
                                "{} ({})",
                                bt.warn_quarantined_hotkeys,
                                preview.quarantined_hotkeys.len()
                            ),
                            10.5,
                            COLOR_WARN,
                        ))
                        .wrap(),
                    );
                    for q in preview.quarantined_hotkeys.iter().take(4) {
                        ui.add(
                            egui::Label::new(rt_mono(
                                format!("  · {} -> {} ({:?})", q.chord, q.action_kind, q.reason),
                                9.5,
                                COLOR_MUTED,
                            ))
                            .wrap(),
                        );
                    }
                    wt_toggle_chip(
                        ui,
                        &mut state.import_opts.allow_quarantined_hotkeys,
                        bt.allow_quarantined_opt,
                    );
                }

                if preview.would_unbind_edit_mode
                    && state.import_opts.hotkeys
                    && state.import_opts.merge_mode == ImportMergeMode::Replace
                {
                    ui.add(
                        egui::Label::new(rt_ui(bt.warn_unbind_edit_mode, 10.5, COLOR_WARN)).wrap(),
                    );
                    wt_toggle_chip(
                        ui,
                        &mut state.import_opts.preserve_edit_mode_hotkey,
                        bt.preserve_edit_mode_opt,
                    );
                }

                if !preview.custom_text_snippets.is_empty() {
                    ui.add(egui::Label::new(rt_ui(bt.warn_custom_text, 10.0, COLOR_GOLD)).wrap());
                    for snippet in preview.custom_text_snippets.iter().take(4) {
                        ui.add(
                            egui::Label::new(rt_mono(format!("  \"{snippet}\""), 9.5, COLOR_TEXT))
                                .wrap(),
                        );
                    }
                }

                if let Some(url) = &preview.personal_server_url {
                    let cur = config.server_url().unwrap_or("<none>");
                    ui.add(
                        egui::Label::new(rt_ui(
                            format!("{} {cur} -> {url}", bt.warn_server_url_change),
                            10.5,
                            COLOR_DANGER,
                        ))
                        .wrap(),
                    );
                    wt_toggle_chip(
                        ui,
                        &mut state.import_opts.apply_personal_server_url,
                        bt.apply_server_url_opt,
                    );
                }

                if preview.personal_display_mode.is_some() {
                    wt_toggle_chip(
                        ui,
                        &mut state.import_opts.apply_personal_display_mode,
                        bt.apply_display_mode_opt,
                    );
                }

                if preview.server_gated_widget_count > 0 {
                    ui.add(
                        egui::Label::new(rt_micro(
                            format!(
                                "{} {}",
                                preview.server_gated_widget_count, bt.info_server_gated_widgets
                            ),
                            9.5,
                            COLOR_MUTED,
                        ))
                        .wrap(),
                    );
                }

                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if wt_small_button(ui, bt.apply_import_btn, WtButtonTone::PrimaryBlue).clicked()
                    {
                        do_apply = true;
                    }
                    if wt_small_button(ui, bt.cancel_import_btn, WtButtonTone::Standard).clicked() {
                        do_cancel = true;
                    }
                });
            });

        if do_cancel {
            state.decoded = None;
            state.preview = None;
        } else if do_apply && let (Some(decoded), Some(preview)) = (&state.decoded, &state.preview)
        {
            // Capture an exact pre-import rollback snapshot BEFORE mutating live config/workspace.
            let pre_snapshot = PortableSettings::from_runtime(config, workspace);
            actions.push(UiAction::SavePreImportBackup(Box::new(pre_snapshot)));
            match apply_import(decoded, &state.import_opts, config, workspace, &[]) {
                Ok(report) => {
                    // `SaveConfig` / `SaveConfigQuiet` already persists `settings.json` (including
                    // `hud_workspace`) + `local.json`, so only emit `SaveHudWorkspace` when config
                    // itself did not trigger a save.
                    if report.server_url_changed || report.local_changed {
                        actions.push(UiAction::SaveConfig);
                    } else if report.config_changed {
                        actions.push(UiAction::SaveConfigQuiet);
                    } else if report.workspace_changed {
                        actions.push(UiAction::SaveHudWorkspace);
                    }
                    let detail = if report.summary_items.is_empty() {
                        preview.kind_id.to_owned()
                    } else {
                        report.summary_items.join(", ")
                    };
                    state.status_msg =
                        Some((format!("{}: {detail}", bt.import_success_prefix), false));
                    state.decoded = None;
                    state.preview = None;
                    state.import_input.clear();
                }
                Err(err) => {
                    state.status_msg = Some((err, true));
                }
            }
        }
    }

    let _ = Color32::TRANSPARENT;
}
