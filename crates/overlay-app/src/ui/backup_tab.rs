//! Settings -> Backup & Share tab: single-file full backup, granular partial exports,
//! auto-detecting import (File / Drag & Drop / Clipboard `wtov1:...` / JSON / legacy v1),
//! interactive security preview with hotkey quarantine, and 1-click rollback snapshots.

use egui::{Color32, CornerRadius, Stroke, Vec2};
use overlay_core::bundle::{
    DecodedPackage, ExportSelection, ImportMergeMode, ImportOptions, ImportPreview,
    OverlayFragment, OverlayPackage, PackageMeta, ProfileImportMode, analyze_import, apply_import,
};
use overlay_core::config::ClientConfig;
use overlay_core::hud_schema::HudWorkspace;
use overlay_core::i18n::UiLanguage;
use overlay_core::state::AppSnapshot;
use overlay_core::storage::PortableSettings;

use super::edit_mode::UiAction;
use super::theme::{
    BG_WELL, BORDER_WELL_SUBTLE, COLOR_DANGER, COLOR_DIM, COLOR_GOLD, COLOR_MUTED, COLOR_OK,
    COLOR_TEXT, COLOR_TEXT_BRIGHT, COLOR_WARN, font_mono, rt_accent, rt_micro, rt_mono, rt_ui,
};
use super::wt_widgets::{
    WtButtonTone, wt_flat_row, wt_group_header, wt_segmented_control, wt_small_button,
    wt_small_button_enabled, wt_toggle_chip,
};

/// Transient UI state for the Backup & Share Settings tab.
#[derive(Debug)]
pub(crate) struct BackupTabState {
    pub(crate) full_include_server_url: bool,
    pub(crate) full_include_display_mode: bool,
    pub(crate) partial: ExportSelection,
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

    // ── 1. Full Setup Export (Single Portable File) ──
    wt_group_header(ui, bt.grp_full_backup, 0.0);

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
    ui.add_space(3.0);
    ui.add(egui::Label::new(rt_micro(bt.zero_secrets_hint, 10.0, COLOR_MUTED)).wrap());

    // ── 2. Save Individual Parts (Modular Export) ──
    wt_group_header(ui, bt.grp_partial_export, 14.0);

    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
        wt_toggle_chip(ui, &mut state.partial.general, bt.part_general);
        wt_toggle_chip(ui, &mut state.partial.audio, bt.part_audio);
        wt_toggle_chip(ui, &mut state.partial.capture, bt.part_capture);
        wt_toggle_chip(ui, &mut state.partial.updater_policy, bt.part_updater);
        wt_toggle_chip(ui, &mut state.partial.hotkeys, bt.part_hotkeys);
        wt_toggle_chip(ui, &mut state.partial.hud_profiles, bt.part_hud_profiles);
        wt_toggle_chip(ui, &mut state.partial.hud_auto_switch, bt.part_auto_switch);
        wt_toggle_chip(ui, &mut state.partial.hud_templates, bt.part_templates);
        wt_toggle_chip(ui, &mut state.partial.hud_saved_styles, bt.part_styles);
    });

    // Optional per-profile picker when exporting HUD Profiles and multiple profiles exist.
    if state.partial.hud_profiles && workspace.profiles.len() > 1 {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
            for prof in &workspace.profiles {
                let mut selected = state.partial.selected_profile_ids.is_empty()
                    || state.partial.selected_profile_ids.contains(&prof.id);
                let disp = lang
                    .template_meta(&prof.id)
                    .map_or(prof.name.as_str(), |(n, _)| n);
                if wt_toggle_chip(ui, &mut selected, disp) {
                    if state.partial.selected_profile_ids.is_empty() {
                        // Switching from "all" -> explicit subset excluding this profile.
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

    let can_export_parts = state.partial.any_selected();
    ui.add_space(6.0);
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
                &state.partial,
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
                &state.partial,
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

    // ── 3. Import / Paste (File, Drag & Drop, Clipboard) ──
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
    if let (Some(decoded), Some(preview)) = (state.decoded.clone(), state.preview.clone()) {
        ui.add_space(6.0);
        let mut do_apply = false;
        let mut do_cancel = false;
        egui::Frame::new()
            .fill(BG_WELL)
            .stroke(Stroke::new(1.0_f32, BORDER_WELL_SUBTLE))
            .corner_radius(CornerRadius::same(2))
            .inner_margin(egui::Margin::symmetric(8, 7))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 5.0;

                ui.horizontal(|ui| {
                    let title = if preview.package_name.is_empty() {
                        format!("{} · {}", bt.preview_title_prefix, preview.kind_id)
                    } else {
                        format!(
                            "{} · {} ({})",
                            bt.preview_title_prefix, preview.package_name, preview.kind_id
                        )
                    };
                    ui.label(rt_accent(title, 11.5, COLOR_TEXT_BRIGHT));
                });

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
                            "{} ({}, {} items)",
                            bt.part_hud_profiles, preview.profile_count, preview.node_count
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
                            format!("{} widgets/nodes", preview.node_count),
                            10.5,
                            COLOR_GOLD,
                        ));
                    }
                });

                // Conflict strategy (Merge vs Replace) or Profile Import Mode.
                if matches!(decoded.package.fragment, OverlayFragment::HudProfile { .. }) {
                    wt_flat_row(ui, bt.profile_mode_label, None, 260.0, |ui| {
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
                        ui.label(rt_mono(
                            format!("  · {} -> {} ({:?})", q.chord, q.action_kind, q.reason),
                            9.5,
                            COLOR_MUTED,
                        ));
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
                        ui.label(rt_mono(format!("  \"{snippet}\""), 9.5, COLOR_TEXT));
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
        } else if do_apply {
            // Capture an exact pre-import rollback snapshot BEFORE mutating live config/workspace.
            let pre_snapshot = PortableSettings::from_runtime(config, workspace);
            actions.push(UiAction::SavePreImportBackup(Box::new(pre_snapshot)));
            match apply_import(&decoded, &state.import_opts, config, workspace, &[]) {
                Ok(report) => {
                    if report.server_url_changed || report.local_changed {
                        actions.push(UiAction::SaveConfig);
                    } else if report.config_changed {
                        actions.push(UiAction::SaveConfigQuiet);
                    }
                    if report.workspace_changed {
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

    // ── 4. Automatic Rollback Snapshots (`backups/`) ──
    wt_group_header(ui, bt.grp_rollback, 14.0);

    ui.add_space(4.0);
    ui.horizontal(|ui| {
        if wt_small_button(ui, bt.snapshot_now_btn, WtButtonTone::Standard)
            .on_hover_text(bt.snapshot_now_tip)
            .clicked()
        {
            actions.push(UiAction::CreateSettingsBackup);
        }
    });

    ui.add_space(4.0);
    if snap.available_backups.is_empty() {
        ui.label(rt_micro(bt.no_backups_yet, 10.0, COLOR_MUTED));
    } else {
        for entry in &snap.available_backups {
            let kb = (entry.size_bytes + 512) / 1024;
            let row_label = format!("{} ({kb} KB)", entry.file_name);
            wt_flat_row(ui, &row_label, None, 96.0, |ui| {
                if wt_small_button(ui, bt.restore_btn, WtButtonTone::Standard).clicked() {
                    actions.push(UiAction::RestoreSettingsBackup {
                        file_name: entry.file_name.clone(),
                    });
                }
            });
        }
    }
    let _ = Color32::TRANSPARENT;
}
