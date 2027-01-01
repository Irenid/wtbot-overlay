//! Compact game-native Settings modal (`640 × 448`, CS2 / NVIDIA Overlay / Battlefield DNA)
//! and collapsible bottom HUD Layout Editor dock:
//! - Neutral carbon/graphite surfaces (`#101113` / `#141618`), sharp `2px` corners, zero nested cards
//! - Dense single-line tabular rows separated by `1px` hairlines; explanations strictly on hover
//! - Sharp machined `2px` toggles, precision vertical-handle fader sliders, flat segmented strips
//! - Header-only dragging (double-click re-centers), quiet auto-save, popup hit-rect forwarding.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use egui::{Color32, CornerRadius, Pos2, Rect, Sense, Stroke, Vec2};
use overlay_core::config::{ClientConfig, DEFAULT_SERVER_URL, DisplayMode, GameLocale};
use overlay_core::crash::{CURRENT_PRIVACY_NOTICE_VERSION, CrashReportMode, UpdatePolicy};
use overlay_core::game_mode::{BattleDifficulty, GameModeCategory};
use overlay_core::hud_presets::builtin_templates;
use overlay_core::hud_schema::{
    GameModeFilter, HudResolutionContext, HudWorkspace, MAX_ROUTING_RULES, ProfileRole,
    ProfileRoutingRule, RulePhase, SquadVisibilityScope,
};
use overlay_core::i18n::{UiLanguage, UiLanguageSetting};
use overlay_core::permissions::Capability;
use overlay_core::protocol::{CommanderActionKind, NormalizedMapPos, ScoutState, SquadSyncAction};
use overlay_core::state::{
    AppSnapshot, ConnectionState, ConnectionTransport, SettingsTab, WorkspaceTab,
};
use overlay_core::storage::PortableSettings;
use overlay_core::wt8111::HudVehiclePreset;
use overlay_net::updater::current_target_key;

use super::backup_tab::{BackupTabState, render_backup_share_tab};
use super::hotkeys_tab::{HotkeysTabState, render_hotkeys_tab};
use super::local_api_panel::LocalApiPanelState;
use super::theme::{
    BG_BADGE_SUBTLE, BG_FOOTER, BG_MODAL_CANVAS, BG_MODAL_HEADER_BOT, BG_MODAL_HEADER_TOP,
    BG_SIDEBAR, BG_STATUS_BAY, BG_WELL, BORDER_CARD, BORDER_MODAL_RIM, BORDER_RULE,
    BORDER_SPECULAR_TOP, BORDER_WELL_SUBTLE, COLOR_DANGER, COLOR_DIM, COLOR_GOLD, COLOR_LABEL,
    COLOR_MUTED, COLOR_OK, COLOR_TEXT, COLOR_TEXT_BRIGHT, COLOR_UI_ACCENT, COLOR_WARN,
    MODAL_BODY_ALPHA, font_mono, font_ui, rt_accent, rt_mono, rt_ui, with_alpha,
};
use super::wt_widgets::{
    WtButtonTone, WtUiIcon, layout_single_line_elided, paint_brand_insignia,
    paint_vertical_gradient, soft_shadow_shape_rounded, wt_close_button, wt_dropdown, wt_flat_row,
    wt_flat_row_enabled, wt_flat_row_wrapped, wt_group_header, wt_keycap_badge,
    wt_measure_small_button_width, wt_measure_text_width, wt_nav_tab_styled, wt_segmented_control,
    wt_slider_f32, wt_small_button, wt_small_button_enabled, wt_small_button_fixed,
    wt_small_button_fixed_icon, wt_small_button_fixed_vec_icon, wt_small_button_icon,
    wt_small_button_vec_icon, wt_text_input, wt_toggle_chip, wt_toggle_switch,
};
use crate::wt_icons::{WtAtlasIcon, WtFontGlyph};

const MAX_SETTINGS_UNDO_HISTORY: usize = 32;

/// Persistent transient UI state for the Settings modal.
#[derive(Debug, Default)]
pub(crate) struct EditModeState {
    pub(crate) modal_pos: Option<Pos2>,
    pub(crate) draft_ui_scale: Option<f32>,
    pub(crate) last_saved_at: Option<Instant>,
    pub(crate) new_template_name: String,
    pub(crate) new_profile_name: String,
    pub(crate) hotkeys: HotkeysTabState,
    pub(crate) backup: BackupTabState,
    pub(crate) local_api: LocalApiPanelState,
    pub(crate) settings_undo: Vec<PortableSettings>,
    pub(crate) settings_redo: Vec<PortableSettings>,
    pub(crate) last_committed_settings: Option<PortableSettings>,
    pub(crate) last_settings_undo_at: Option<Instant>,
    pub(crate) confirm_delete_server_data: bool,
    pub(crate) show_last_sent_crash_json: bool,
    pub(crate) first_run_initialized: bool,
    pub(crate) first_run_update_policy: UpdatePolicy,
    pub(crate) first_run_crash_mode: CrashReportMode,
    pub(crate) squad_code_input: String,
}

impl EditModeState {
    pub(crate) fn sync_settings_baseline(
        &mut self,
        config: &ClientConfig,
        workspace: &HudWorkspace,
    ) {
        if self.last_committed_settings.is_none() {
            self.last_committed_settings = Some(PortableSettings::from_runtime(config, workspace));
        }
    }

    pub(crate) fn clear_settings_baseline(&mut self) {
        self.last_committed_settings = None;
        self.last_settings_undo_at = None;
    }

    pub(crate) fn commit_settings_history(
        &mut self,
        config: &ClientConfig,
        workspace: &HudWorkspace,
    ) {
        let current = PortableSettings::from_runtime(config, workspace);
        let Some(prev) = &self.last_committed_settings else {
            self.last_committed_settings = Some(current);
            return;
        };
        if *prev == current {
            return;
        }
        let now = Instant::now();
        let coalesce = self
            .last_settings_undo_at
            .is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(650))
            && !self.settings_undo.is_empty();
        if !coalesce {
            if self.settings_undo.last().is_none_or(|last| last != prev) {
                if self.settings_undo.len() >= MAX_SETTINGS_UNDO_HISTORY {
                    self.settings_undo.remove(0);
                }
                self.settings_undo.push(prev.clone());
            }
            self.settings_redo.clear();
        }
        self.last_committed_settings = Some(current);
        self.last_settings_undo_at = Some(now);
    }

    pub(crate) fn undo_settings(
        &mut self,
        config: &mut ClientConfig,
        workspace: &mut HudWorkspace,
    ) -> bool {
        let Some(prev) = self.settings_undo.pop() else {
            return false;
        };
        let cur = PortableSettings::from_runtime(config, workspace);
        self.settings_redo.push(cur);
        prev.apply_to_runtime(config, workspace);
        // Keep `privacy.update_policy` synchronized with the undone `updater` flags so
        // `ui/mod.rs` does not overwrite the restored updater policy back on the next frame.
        if config.privacy.update_policy.is_some() {
            config.privacy.update_policy = Some(config.updater.effective_policy(None));
        }
        self.last_committed_settings = Some(PortableSettings::from_runtime(config, workspace));
        self.last_settings_undo_at = None;
        self.draft_ui_scale = None;
        true
    }

    pub(crate) fn redo_settings(
        &mut self,
        config: &mut ClientConfig,
        workspace: &mut HudWorkspace,
    ) -> bool {
        let Some(next) = self.settings_redo.pop() else {
            return false;
        };
        let cur = PortableSettings::from_runtime(config, workspace);
        self.settings_undo.push(cur);
        next.apply_to_runtime(config, workspace);
        if config.privacy.update_policy.is_some() {
            config.privacy.update_policy = Some(config.updater.effective_policy(None));
        }
        self.last_committed_settings = Some(PortableSettings::from_runtime(config, workspace));
        self.last_settings_undo_at = None;
        self.draft_ui_scale = None;
        true
    }
}

/// Interactive rectangles emitted by the Options modal or Layout Editor dock (including open popups).
#[derive(Debug, Default)]
pub(crate) struct EditModeOutput {
    pub(crate) interactive_rects: Vec<Rect>,
}

/// User actions emitted from the interactive `Alt+O` Options modal, `CommanderBar`, or `HangarPanel`.
#[derive(Debug, Clone)]
pub(crate) enum UiAction {
    ReconnectServer,
    StartDiscordOAuth,
    StartDiscordLinkCode,
    StartWtVerify,
    LogoutSession,
    ManualTabCapture {
        force_refresh: bool,
    },
    CommanderAction {
        action: CommanderActionKind,
        sector: Option<String>,
        note: Option<String>,
        map_pos: Option<NormalizedMapPos>,
    },
    SquadSync {
        action: SquadSyncAction,
        code: Option<String>,
    },
    JumpReplay {
        session_id: String,
        timestamp_sec: Option<u32>,
    },
    QueryLocalLoc {
        key: String,
        fmt_js: bool,
    },
    RefreshLocalReplayStatus,
    RefreshLocalDmLog,
    ClearLocalDmLog,
    RefreshLocalWebLog,
    ClearLocalWebLog,
    RefreshLocalFmProperties,
    RefreshLocalFmLog,
    InvokeLocalRpc {
        func: String,
        params_json: String,
    },
    ConfirmOwnLoadout {
        decision_id: String,
        vehicle_id: String,
        ground_rb_br: Option<f32>,
    },
    LogOwnReserveHold {
        decision_id: String,
        subrole: String,
        reason: String,
    },
    #[allow(dead_code)]
    SelectEditLayoutPreset(Option<HudVehiclePreset>),
    #[allow(dead_code)]
    ClearVehicleLayoutPreset(HudVehiclePreset),
    ToggleAudioMute,
    ToggleOverlayVisibility,
    ToggleEditMode,
    SetManualGameMode(Option<overlay_core::game_mode::GameModeCategory>),
    SetAutoLaunchWithGame(bool),
    StopBackgroundWatcher,
    ResetRoom,
    SaveConfig,
    SaveConfigQuiet,
    #[allow(dead_code)]
    SaveHudWorkspace,
    SaveHudWorkspaceQuiet,
    #[allow(dead_code)]
    ResetLayout,
    CheckForUpdates,
    ApplyUpdate {
        force_in_battle: bool,
    },
    SyncUiMode {
        hud_studio: bool,
        settings_tab: SettingsTab,
        workspace_tab: WorkspaceTab,
    },
    OpenReleasesPage,
    CloseEditMode,
    SetHotkeyRecording(bool),
    ClearRecordedHotkey,
    OpenExportFileDialog {
        suggested_name: String,
        content: String,
    },
    OpenImportFileDialog,
    LoadImportFilePath {
        path: std::path::PathBuf,
    },
    SavePreImportBackup(Box<overlay_core::storage::PortableSettings>),
    CreateManualBackup {
        label: String,
    },
    RestoreSettingsBackup {
        kind: overlay_core::storage::BackupKind,
        file_name: String,
    },
    DeleteSettingsBackup {
        kind: overlay_core::storage::BackupKind,
        file_name: String,
    },
    ClearAutoBackups,
    PruneAutoBackups,
    ClearPendingImportPayload,
    AcceptPrivacyNotice {
        update_policy: UpdatePolicy,
        crash_mode: CrashReportMode,
    },
    SendPendingCrash {
        enable_auto: bool,
    },
    CopyPendingCrash,
    DismissPendingCrash,
    ClearLocalDiagnostics,
    DeleteServerData,
    ExitOverlay,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    ExitOverlayAndWatcher,
}

fn clamp_floating_pos(pos: Pos2, size: Vec2, screen: Rect) -> Pos2 {
    let margin = 8.0_f32;
    let max_x = (screen.max.x - size.x - margin).max(screen.min.x + margin);
    let max_y = (screen.max.y - size.y - margin).max(screen.min.y + margin);
    Pos2::new(
        pos.x.clamp(screen.min.x + margin, max_x),
        pos.y.clamp(screen.min.y + margin, max_y),
    )
}

/// Renders one illuminated telemetry status LED line inside the sidebar hardware bay.
fn paint_sidebar_status_row(ui: &mut egui::Ui, dot_color: Color32, text: &str) {
    let avail_w = ui.available_width().max(80.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(avail_w, 16.0), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter();
    let led_c = Pos2::new(rect.min.x + 4.5, rect.center().y);
    painter.circle_filled(led_c, 4.5, with_alpha(dot_color, 0.22));
    painter.circle_filled(led_c, 2.2, dot_color);
    let max_w = (rect.width() - 14.0).max(20.0);
    let galley = layout_single_line_elided(painter, text, font_mono(10.0), COLOR_LABEL, max_w);
    let elided = galley.elided;
    painter.galley(
        Pos2::new(rect.min.x + 12.0, rect.center().y - galley.size().y * 0.5),
        galley,
        COLOR_LABEL,
    );
    if elided {
        resp.on_hover_text(text);
    }
}

/// Renders the compact `640 × 516` Settings modal (`layout_editor == false`).
/// When `layout_editor == true && allow_layout_editor`, the full interactive `hud_studio`
/// takes over the screen instead.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_edit_mode(
    ctx: &egui::Context,
    snap: &AppSnapshot,
    config: &mut ClientConfig,
    workspace: &mut HudWorkspace,
    lang: UiLanguage,
    active_tab: &mut SettingsTab,
    layout_editor: &mut bool,
    allow_layout_editor: bool,
    state: &mut EditModeState,
    actions: &mut Vec<UiAction>,
) -> EditModeOutput {
    let mut output = EditModeOutput::default();
    if !snap.edit_mode {
        return output;
    }

    if *layout_editor && allow_layout_editor {
        return output;
    }

    state.sync_settings_baseline(config, workspace);
    let mut undo_redo_acted = false;

    // Support dragging and dropping a `.wtov.json` / `settings.json` file directly onto Settings.
    let dropped_path = ctx.input(|i| i.raw.dropped_files.iter().find_map(|f| f.path.clone()));
    if let Some(path) = dropped_path {
        *active_tab = SettingsTab::BackupShare;
        actions.push(UiAction::LoadImportFilePath { path });
    }

    let st = &lang.text().settings;
    let cmn = &lang.text().common;

    let screen = ctx.screen_rect();
    let max_w = (screen.width() - 24.0).max(480.0);
    let max_h = (screen.height() - 32.0).max(360.0);
    let modal_w = (screen.width() - 64.0).clamp(620.0_f32.min(max_w), 760.0_f32.min(max_w));
    let modal_h = (screen.height() - 72.0).clamp(460.0_f32.min(max_h), 552.0_f32.min(max_h));
    // Language-adaptive left rail width: fits every nav tab + Quit button cleanly in any locale
    // while staying 100% invariant across all 7 tabs within the active language.
    let sidebar_w = {
        let nav_specs: [(&str, Option<WtAtlasIcon>, Option<WtFontGlyph>, bool); 7] = [
            (st.tab_general, None, Some(WtFontGlyph::Gear), false),
            (
                st.tab_hud_layout,
                Some(WtAtlasIcon::BtnEdit),
                Some(WtFontGlyph::CursorLayout),
                false,
            ),
            (
                st.tab_hotkeys,
                Some(WtAtlasIcon::PresetMouseKeyboard),
                Some(WtFontGlyph::ControlsWheel),
                false,
            ),
            (
                st.tab_battle_audio,
                None,
                Some(WtFontGlyph::CrossedSabers),
                false,
            ),
            (st.tab_display, None, Some(WtFontGlyph::Monitor), false),
            (
                st.tab_backup_share,
                None,
                Some(WtFontGlyph::SyncArrows),
                false,
            ),
            (
                st.tab_updates,
                Some(WtAtlasIcon::Refresh),
                Some(WtFontGlyph::SyncArrows),
                snap.available_update_version.is_some(),
            ),
        ];
        // Every nav tab always renders an icon (synced WT glyph/atlas or crisp geometric fallback).
        let nav_resolved: [(&str, f32, f32); 7] =
            nav_specs.map(|(lbl, _atlas, _glyph, has_badge)| {
                let left_pad = 35.0;
                let right_pad = if has_badge { 24.0 } else { 12.0 };
                (lbl, left_pad, right_pad)
            });
        let quit_icon = 17.5_f32;
        let max_tab_w = ctx.fonts(|fonts| {
            let mut best = 156.0_f32;
            for (lbl, left_pad, right_pad) in nav_resolved {
                let text_w = fonts
                    .layout_no_wrap(lbl.to_owned(), font_ui(12.5), Color32::PLACEHOLDER)
                    .size()
                    .x;
                best = best.max((left_pad + text_w + right_pad).ceil());
            }
            let quit_w = fonts
                .layout_no_wrap(
                    st.quit_overlay.to_owned(),
                    font_ui(11.5),
                    Color32::PLACEHOLDER,
                )
                .size()
                .x;
            best.max((quit_w + quit_icon + 48.0).ceil())
        });
        max_tab_w.clamp(156.0, (modal_w * 0.30).max(180.0))
    };
    let hdr_h = 40.0_f32;
    let foot_h = 40.0_f32;
    let body_h = (modal_h - hdr_h - foot_h).max(200.0);
    let modal_size = Vec2::new(modal_w, modal_h);

    let centered_pos = Pos2::new(
        (screen.min.x + ((screen.width() - modal_w) * 0.5).max(12.0)).round(),
        (screen.min.y + ((screen.height() - modal_h) * 0.45).max(16.0)).round(),
    );
    let current_pos =
        clamp_floating_pos(state.modal_pos.unwrap_or(centered_pos), modal_size, screen);
    let modal_rect = Rect::from_min_size(current_pos, modal_size);

    let area = egui::Area::new(egui::Id::new("edit_mode_panel"))
        .current_pos(current_pos)
        .movable(false)
        .constrain(true)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            let shadow_slot = ui.painter().add(egui::Shape::Noop);
            let hdr_slot = ui.painter().add(egui::Shape::Noop);
            let side_slot = ui.painter().add(egui::Shape::Noop);
            let canvas_slot = ui.painter().add(egui::Shape::Noop);
            let foot_slot = ui.painter().add(egui::Shape::Noop);

            // Paint deterministic 4-region carbon shell from fixed `modal_rect` so NO tab content
            // can ever expand, stretch, or shift the modal window.
            let outer_r = CornerRadius::same(2);
            let hr = Rect::from_min_size(modal_rect.min, Vec2::new(modal_w, hdr_h));
            let fr = Rect::from_min_size(
                Pos2::new(modal_rect.min.x, modal_rect.max.y - foot_h),
                Vec2::new(modal_w, foot_h),
            );
            let sr = Rect::from_min_max(
                Pos2::new(modal_rect.min.x, hr.max.y),
                Pos2::new(modal_rect.min.x + sidebar_w, fr.min.y),
            );
            let cr = Rect::from_min_max(
                Pos2::new(sr.max.x, hr.max.y),
                Pos2::new(modal_rect.max.x, fr.min.y),
            );

            ui.painter().set(
                shadow_slot,
                soft_shadow_shape_rounded(modal_rect, 0.94, outer_r),
            );
            ui.painter().set(
                hdr_slot,
                egui::Shape::rect_filled(
                    hr,
                    CornerRadius {
                        nw: 2,
                        ne: 2,
                        sw: 0,
                        se: 0,
                    },
                    with_alpha(BG_MODAL_HEADER_BOT, 0.98),
                ),
            );
            paint_vertical_gradient(
                ui.painter(),
                hr,
                with_alpha(BG_MODAL_HEADER_TOP, 0.98),
                with_alpha(BG_MODAL_HEADER_BOT, 0.98),
            );
            // Signature 2px Tactical Amber trim bar across the top edge of the command console
            ui.painter().rect_filled(
                Rect::from_min_max(hr.min, Pos2::new(hr.max.x, hr.min.y + 2.0)),
                CornerRadius::ZERO,
                COLOR_UI_ACCENT,
            );
            ui.painter().line_segment(
                [
                    Pos2::new(hr.min.x + 1.0, hr.min.y + 2.5),
                    Pos2::new(hr.max.x - 1.0, hr.min.y + 2.5),
                ],
                Stroke::new(1.0_f32, BORDER_SPECULAR_TOP),
            );
            ui.painter().set(
                side_slot,
                egui::Shape::rect_filled(sr, CornerRadius::ZERO, with_alpha(BG_SIDEBAR, 0.98)),
            );
            ui.painter().set(
                canvas_slot,
                egui::Shape::rect_filled(
                    cr,
                    CornerRadius::ZERO,
                    with_alpha(BG_MODAL_CANVAS, MODAL_BODY_ALPHA),
                ),
            );
            ui.painter().set(
                foot_slot,
                egui::Shape::rect_filled(
                    fr,
                    CornerRadius {
                        nw: 0,
                        ne: 0,
                        sw: 2,
                        se: 2,
                    },
                    with_alpha(BG_FOOTER, 0.98),
                ),
            );

            ui.allocate_ui_with_layout(
                modal_size,
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_min_size(modal_size);
                    ui.set_max_size(modal_size);
                    ui.set_clip_rect(modal_rect);
                    ui.spacing_mut().item_spacing = Vec2::ZERO;

                    // ── Top Header Bar (draggable; double-click re-centers) ──
                    egui::Frame::new()
                        .fill(Color32::TRANSPARENT)
                        .inner_margin(egui::Margin {
                            left: 14,
                            right: 14,
                            top: 9,
                            bottom: 7,
                        })
                        .show(ui, |ui| {
                            ui.set_min_size(Vec2::new(modal_w - 28.0, hdr_h - 16.0));
                            ui.set_max_size(Vec2::new(modal_w - 28.0, hdr_h - 16.0));
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 7.0;
                                paint_brand_insignia(ui, 15.0);
                                ui.label(rt_accent("WTBOT", 13.5, COLOR_TEXT_BRIGHT));
                                ui.label(rt_mono("//", 11.5, COLOR_UI_ACCENT));
                                ui.label(rt_ui(st.title, 12.5, COLOR_LABEL));
                                // Recessed hardware version tag
                                let ver_txt = format!("v{}", env!("CARGO_PKG_VERSION"));
                                let ver_g = ui.painter().layout_no_wrap(
                                    ver_txt.clone(),
                                    font_mono(9.5),
                                    COLOR_MUTED,
                                );
                                let (vr, _) = ui.allocate_exact_size(
                                    Vec2::new((ver_g.size().x + 9.0).ceil(), 16.0),
                                    Sense::hover(),
                                );
                                if ui.is_rect_visible(vr) {
                                    ui.painter().rect_filled(
                                        vr,
                                        CornerRadius::same(2),
                                        BG_BADGE_SUBTLE,
                                    );
                                    ui.painter().rect_stroke(
                                        vr,
                                        CornerRadius::same(2),
                                        Stroke::new(1.0_f32, BORDER_WELL_SUBTLE),
                                        egui::StrokeKind::Inside,
                                    );
                                    ui.painter().galley(
                                        Pos2::new(
                                            (vr.center().x - ver_g.size().x * 0.5).round(),
                                            (vr.center().y - ver_g.size().y * 0.5).round(),
                                        ),
                                        ver_g,
                                        COLOR_MUTED,
                                    );
                                }

                                let studio_btn_w = if allow_layout_editor {
                                    wt_measure_small_button_width(ui, &[st.hud_studio_btn], 88.0)
                                        + 17.5
                                        + 8.0
                                } else {
                                    0.0
                                };
                                let right_reserve = studio_btn_w + 54.0;
                                let drag_w = (ui.available_width() - right_reserve).max(12.0);
                                let (_dr, drag_resp) = ui.allocate_exact_size(
                                    Vec2::new(drag_w, 24.0),
                                    Sense::click_and_drag(),
                                );
                                if drag_resp.double_clicked() {
                                    state.modal_pos = None;
                                } else if drag_resp.dragged() {
                                    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                                    state.modal_pos = Some(clamp_floating_pos(
                                        current_pos + drag_resp.drag_delta(),
                                        modal_size,
                                        screen,
                                    ));
                                } else if drag_resp.hovered() {
                                    ctx.set_cursor_icon(egui::CursorIcon::Grab);
                                }

                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = 8.0;
                                        if wt_close_button(ui)
                                            .on_hover_text(st.save_and_close_tip)
                                            .clicked()
                                        {
                                            actions.push(UiAction::CloseEditMode);
                                        }
                                        if allow_layout_editor
                                            && wt_small_button_vec_icon(
                                                ui,
                                                st.hud_studio_btn,
                                                WtButtonTone::PrimaryBlue,
                                                Some(WtAtlasIcon::BtnEdit),
                                                Some(WtFontGlyph::CursorLayout),
                                                WtUiIcon::NavHudLayout,
                                            )
                                            .on_hover_text(st.hud_studio_tip)
                                            .clicked()
                                        {
                                            *layout_editor = true;
                                        }
                                    },
                                );
                            });
                        });

                    // ── Middle Split: Left Rail + Flat Tabular Settings Pane ──
                    let content_w = (modal_w - sidebar_w).max(320.0);
                    let update_badge = snap.available_update_version.as_ref().map(|_| {
                        if snap.update_required {
                            COLOR_DANGER
                        } else {
                            COLOR_OK
                        }
                    });

                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::ZERO;

                        // Left Navigation Rail
                        ui.allocate_ui_with_layout(
                            Vec2::new(sidebar_w, body_h),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_min_size(Vec2::new(sidebar_w, body_h));
                                ui.set_max_size(Vec2::new(sidebar_w, body_h));
                                ui.spacing_mut().item_spacing.y = 0.0;

                                ui.add_space(8.0);
                                if wt_nav_tab_styled(
                                    ui,
                                    *active_tab == SettingsTab::Overview,
                                    st.tab_general,
                                    snap.webui_hud_degraded.then_some(COLOR_DANGER),
                                    None,
                                    Some(WtFontGlyph::Gear),
                                    Some(WtUiIcon::NavGeneral),
                                ) {
                                    *active_tab = SettingsTab::Overview;
                                }
                                if wt_nav_tab_styled(
                                    ui,
                                    *active_tab == SettingsTab::HudLayout,
                                    st.tab_hud_layout,
                                    None,
                                    Some(WtAtlasIcon::BtnEdit),
                                    Some(WtFontGlyph::CursorLayout),
                                    Some(WtUiIcon::NavHudLayout),
                                ) {
                                    *active_tab = SettingsTab::HudLayout;
                                }
                                if wt_nav_tab_styled(
                                    ui,
                                    *active_tab == SettingsTab::Hotkeys,
                                    st.tab_hotkeys,
                                    None,
                                    Some(WtAtlasIcon::PresetMouseKeyboard),
                                    Some(WtFontGlyph::ControlsWheel),
                                    Some(WtUiIcon::NavHotkeys),
                                ) {
                                    *active_tab = SettingsTab::Hotkeys;
                                }
                                if wt_nav_tab_styled(
                                    ui,
                                    *active_tab == SettingsTab::BattleAudio,
                                    st.tab_battle_audio,
                                    None,
                                    None,
                                    Some(WtFontGlyph::CrossedSabers),
                                    Some(WtUiIcon::NavBattleAudio),
                                ) {
                                    *active_tab = SettingsTab::BattleAudio;
                                }
                                if wt_nav_tab_styled(
                                    ui,
                                    *active_tab == SettingsTab::DisplayStartup,
                                    st.tab_display,
                                    None,
                                    None,
                                    Some(WtFontGlyph::Monitor),
                                    Some(WtUiIcon::NavDisplay),
                                ) {
                                    *active_tab = SettingsTab::DisplayStartup;
                                }
                                if wt_nav_tab_styled(
                                    ui,
                                    *active_tab == SettingsTab::BackupShare,
                                    st.tab_backup_share,
                                    None,
                                    None,
                                    Some(WtFontGlyph::SyncArrows),
                                    Some(WtUiIcon::NavBackup),
                                ) {
                                    *active_tab = SettingsTab::BackupShare;
                                }
                                if wt_nav_tab_styled(
                                    ui,
                                    *active_tab == SettingsTab::Updates,
                                    st.tab_updates,
                                    update_badge,
                                    Some(WtAtlasIcon::Refresh),
                                    Some(WtFontGlyph::SyncArrows),
                                    Some(WtUiIcon::NavUpdates),
                                ) {
                                    *active_tab = SettingsTab::Updates;
                                }

                                // Pinned bottom: armored telemetry status bay + Quit button
                                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                                    let st_frame = egui::Frame::new()
                                        .fill(Color32::TRANSPARENT)
                                        .inner_margin(egui::Margin::symmetric(10, 10))
                                        .show(ui, |ui| {
                                            let bay_w = (sidebar_w - 20.0).max(110.0);
                                            ui.set_min_width(bay_w);
                                            ui.spacing_mut().item_spacing.y = 7.0;

                                            if wt_small_button_fixed_vec_icon(
                                                ui,
                                                bay_w,
                                                true,
                                                st.quit_overlay,
                                                WtButtonTone::GhostDanger,
                                                None,
                                                Some(WtFontGlyph::ExitDoor),
                                                WtUiIcon::ExitPower,
                                            )
                                            .on_hover_text(st.quit_overlay_tip)
                                            .clicked()
                                            {
                                                actions.push(UiAction::ExitOverlay);
                                            }

                                            // Recessed telemetry status bay
                                            let bay_resp = egui::Frame::new()
                                                .fill(BG_STATUS_BAY)
                                                .stroke(Stroke::new(1.0_f32, BORDER_CARD))
                                                .corner_radius(CornerRadius::same(2))
                                                .inner_margin(egui::Margin::symmetric(8, 6))
                                                .show(ui, |ui| {
                                                    ui.set_min_width((bay_w - 18.0).max(90.0));
                                                    ui.set_max_width((bay_w - 18.0).max(90.0));
                                                    ui.spacing_mut().item_spacing.y = 3.0;
                                                    let mon_txt = snap
                                                        .active_monitor_name
                                                        .as_deref()
                                                        .unwrap_or(cmn.auto);
                                                    paint_sidebar_status_row(
                                                        ui, COLOR_DIM, mon_txt,
                                                    );

                                                    let (srv_col, srv_txt) = match &snap.connection
                                                    {
                                                        ConnectionState::Connected => (
                                                            COLOR_OK,
                                                            snap.member.as_ref().map_or_else(
                                                                || st.online.to_owned(),
                                                                |m| format!("[{}]", m.clan_tag),
                                                            ),
                                                        ),
                                                        ConnectionState::Connecting => {
                                                            (COLOR_WARN, st.connecting.to_owned())
                                                        }
                                                        ConnectionState::Revoked { .. } => {
                                                            (COLOR_DANGER, st.revoked.to_owned())
                                                        }
                                                        ConnectionState::Disconnected => {
                                                            (COLOR_DIM, st.local_hud.to_owned())
                                                        }
                                                    };
                                                    paint_sidebar_status_row(ui, srv_col, &srv_txt);

                                                    let (wt_col, wt_txt) = if snap.in_battle {
                                                        (COLOR_OK, st.wt_battle)
                                                    } else if snap.wt_connected {
                                                        (COLOR_OK, st.wt_hangar)
                                                    } else {
                                                        (COLOR_WARN, st.wt_waiting)
                                                    };
                                                    paint_sidebar_status_row(ui, wt_col, wt_txt);
                                                });
                                            let br = bay_resp.response.rect;
                                            ui.painter().rect_filled(
                                                Rect::from_min_max(
                                                    br.min,
                                                    Pos2::new(br.min.x + 2.0, br.max.y),
                                                ),
                                                CornerRadius::ZERO,
                                                with_alpha(COLOR_UI_ACCENT, 0.72),
                                            );
                                        });
                                    let font_txt = if snap.wt_fonts_loaded {
                                        st.fonts_wt_ttf
                                    } else {
                                        st.fonts_system_fallback
                                    };
                                    let wt_mon =
                                        snap.wt_monitor_name.as_deref().unwrap_or(st.not_detected);
                                    st_frame.response.on_hover_text(format!(
                                        "{}: {wt_mon}\n{}: {font_txt}",
                                        st.sidebar_hover_display, st.sidebar_hover_fonts
                                    ));
                                });
                            },
                        );

                        // Right Settings Pane (strictly clipped & fixed width so tabs never jump)
                        ui.allocate_ui_with_layout(
                            Vec2::new(content_w, body_h),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_min_size(Vec2::new(content_w, body_h));
                                ui.set_max_size(Vec2::new(content_w, body_h));
                                ui.set_clip_rect(cr);
                                egui::Frame::new()
                                    .fill(Color32::TRANSPARENT)
                                    .inner_margin(egui::Margin {
                                        left: 20,
                                        right: 12,
                                        top: 14,
                                        bottom: 12,
                                    })
                                    .show(ui, |ui| {
                                        // Reserve steady non-floating scrollbar gutter (~12px)
                                        let scroll_h = (body_h - 26.0).max(160.0);
                                        let inner_w = (content_w - 44.0).max(260.0);
                                        egui::ScrollArea::vertical()
                                            .id_salt(("settings_scroll", *active_tab as u8))
                                            .max_height(scroll_h)
                                            .max_width(content_w - 32.0)
                                            .auto_shrink([false, false])
                                            .show(ui, |ui| {
                                                ui.set_min_width(inner_w);
                                                ui.set_max_width(inner_w);
                                                ui.spacing_mut().item_spacing = Vec2::new(8.0, 0.0);
                                                if !config.privacy_notice_accepted() {
                                                    render_first_run_privacy_card(
                                                        ui, config, lang, state, actions,
                                                    );
                                                    ui.add_space(10.0);
                                                }
                                                if let Some(pending) = snap.pending_crash.as_ref()
                                                    && config.privacy.crash_reporting
                                                        == CrashReportMode::Ask
                                                {
                                                    render_pending_crash_review_card(
                                                        ui, snap, config, pending, lang, actions,
                                                    );
                                                    ui.add_space(10.0);
                                                }
                                                match *active_tab {
                                                    SettingsTab::Overview => {
                                                        render_general_tab(
                                                            ui,
                                                            snap,
                                                            config,
                                                            lang,
                                                            actions,
                                                            &mut output.interactive_rects,
                                                        );
                                                    }
                                                    SettingsTab::HudLayout => {
                                                        render_hud_layout_tab(
                                                            ui,
                                                            snap,
                                                            config,
                                                            workspace,
                                                            lang,
                                                            state,
                                                            actions,
                                                            &mut output.interactive_rects,
                                                        );
                                                    }
                                                    SettingsTab::Hotkeys => {
                                                        render_hotkeys_tab(
                                                            ui,
                                                            snap,
                                                            config,
                                                            workspace,
                                                            lang,
                                                            &mut state.hotkeys,
                                                            actions,
                                                            &mut output.interactive_rects,
                                                        );
                                                    }
                                                    SettingsTab::BattleAudio => {
                                                        render_battle_audio_tab(
                                                            ui, snap, config, lang, actions,
                                                        );
                                                    }
                                                    SettingsTab::DisplayStartup => {
                                                        render_display_startup_tab(
                                                            ui,
                                                            snap,
                                                            config,
                                                            lang,
                                                            actions,
                                                            &mut output.interactive_rects,
                                                        );
                                                    }
                                                    SettingsTab::BackupShare => {
                                                        render_backup_share_tab(
                                                            ui,
                                                            ctx,
                                                            snap,
                                                            config,
                                                            workspace,
                                                            lang,
                                                            &mut state.backup,
                                                            actions,
                                                        );
                                                    }
                                                    SettingsTab::Updates => {
                                                        render_updates_tab(
                                                            ui, snap, config, lang, state, actions,
                                                        );
                                                    }
                                                }
                                                ui.add_space(6.0);
                                            });
                                    });
                            },
                        );
                    });

                    // ── Minimal Bottom Bar ──
                    egui::Frame::new()
                        .fill(Color32::TRANSPARENT)
                        .inner_margin(egui::Margin::symmetric(16, 8))
                        .show(ui, |ui| {
                            let inner_w = (modal_w - 32.0).max(220.0);
                            let st_studio = &lang.text().studio;
                            let done_w = wt_measure_small_button_width(ui, &[cmn.done], 68.0);
                            let redo_w =
                                wt_measure_small_button_width(ui, &[st_studio.redo_btn], 46.0);
                            let undo_w =
                                wt_measure_small_button_width(ui, &[st_studio.undo_btn], 46.0);
                            let show_saved = state
                                .last_saved_at
                                .is_some_and(|t| t.elapsed() < Duration::from_millis(2500));
                            let saved_w = if show_saved {
                                wt_measure_text_width(ui, cmn.saved, font_ui(11.0)).ceil() + 8.0
                            } else {
                                0.0
                            };
                            let right_w = (done_w + redo_w + undo_w + saved_w + 20.0)
                                .clamp(190.0, (inner_w * 0.62).max(210.0));
                            let left_w = (inner_w - right_w - 12.0).max(80.0);
                            ui.set_min_size(Vec2::new(inner_w, foot_h - 16.0));
                            ui.set_max_size(Vec2::new(inner_w, foot_h - 16.0));
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 0.0;

                                ui.allocate_ui_with_layout(
                                    Vec2::new(left_w, 24.0),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.set_min_width(left_w);
                                        ui.set_max_width(left_w);
                                        if let Some(banner) = &snap.status_banner {
                                            let col = if banner.is_error() {
                                                COLOR_DANGER
                                            } else {
                                                COLOR_GOLD
                                            };
                                            let text = banner.render(lang);
                                            let overflows =
                                                wt_measure_text_width(ui, &text, font_ui(11.5))
                                                    > left_w + 0.5;
                                            let lr = ui.add(
                                                egui::Label::new(rt_ui(&text, 11.5, col))
                                                    .truncate(),
                                            );
                                            if overflows {
                                                lr.on_hover_text(text);
                                            }
                                        } else {
                                            ui.spacing_mut().item_spacing.x = 5.0;
                                            let hints: [(Option<String>, &str); 3] = [
                                                (
                                                    config.hotkeys.display_edit_mode(),
                                                    st.footer_settings,
                                                ),
                                                (
                                                    config.hotkeys.display_toggle_visibility(),
                                                    st.footer_hide,
                                                ),
                                                (
                                                    config.hotkeys.display_capture_scoreboard(),
                                                    st.footer_capture,
                                                ),
                                            ];
                                            let mut used_w = 0.0_f32;
                                            for (idx, (hk_opt, lbl)) in
                                                hints.into_iter().enumerate()
                                            {
                                                let Some(hk) = hk_opt else {
                                                    continue;
                                                };
                                                let cap_w = (wt_measure_text_width(
                                                    ui,
                                                    &hk,
                                                    font_mono(10.0),
                                                ) + 11.0)
                                                    .ceil();
                                                let lbl_w =
                                                    wt_measure_text_width(ui, lbl, font_ui(11.0))
                                                        .ceil();
                                                let sep_w = if idx > 0 && used_w > 0.0 {
                                                    10.0
                                                } else {
                                                    0.0
                                                };
                                                let need = sep_w + cap_w + 5.0 + lbl_w;
                                                if used_w + need > left_w {
                                                    break;
                                                }
                                                if sep_w > 0.0 {
                                                    ui.add_space(5.0);
                                                }
                                                wt_keycap_badge(ui, &hk, false, COLOR_UI_ACCENT);
                                                ui.label(rt_ui(lbl, 11.0, COLOR_MUTED));
                                                used_w += need;
                                            }
                                        }
                                    },
                                );

                                ui.add_space(12.0);

                                ui.allocate_ui_with_layout(
                                    Vec2::new(right_w, 24.0),
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.set_min_width(right_w);
                                        ui.set_max_width(right_w);
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        if wt_small_button_fixed(
                                            ui,
                                            done_w,
                                            true,
                                            cmn.done,
                                            WtButtonTone::PrimaryBlue,
                                        )
                                        .on_hover_text(st.save_and_close_tip)
                                        .clicked()
                                        {
                                            actions.push(UiAction::CloseEditMode);
                                        }
                                        if wt_small_button_fixed(
                                            ui,
                                            redo_w,
                                            !state.settings_redo.is_empty(),
                                            st_studio.redo_btn,
                                            WtButtonTone::Standard,
                                        )
                                        .on_hover_text(st.redo_tip)
                                        .clicked()
                                            && state.redo_settings(config, workspace)
                                        {
                                            undo_redo_acted = true;
                                            actions.push(UiAction::SaveConfigQuiet);
                                        }
                                        if wt_small_button_fixed(
                                            ui,
                                            undo_w,
                                            !state.settings_undo.is_empty(),
                                            st_studio.undo_btn,
                                            WtButtonTone::Standard,
                                        )
                                        .on_hover_text(st.undo_tip)
                                        .clicked()
                                            && state.undo_settings(config, workspace)
                                        {
                                            undo_redo_acted = true;
                                            actions.push(UiAction::SaveConfigQuiet);
                                        }
                                        // Schedule a single expiration repaint instead of periodic 500ms polling.
                                        if let Some(saved_at) = state.last_saved_at {
                                            let elapsed = saved_at.elapsed();
                                            let window = Duration::from_millis(2500);
                                            if elapsed < window {
                                                ctx.request_repaint_after(
                                                    window.saturating_sub(elapsed),
                                                );
                                                ui.label(rt_ui(cmn.saved, 11.0, COLOR_OK));
                                            }
                                        }
                                    },
                                );
                            });
                        });
                },
            );

            ui.painter().line_segment(
                [
                    Pos2::new(modal_rect.min.x, hr.max.y),
                    Pos2::new(modal_rect.max.x, hr.max.y),
                ],
                Stroke::new(1.0_f32, BORDER_RULE),
            );
            ui.painter().line_segment(
                [Pos2::new(sr.max.x, sr.min.y), Pos2::new(sr.max.x, sr.max.y)],
                Stroke::new(1.0_f32, BORDER_RULE),
            );
            ui.painter().line_segment(
                [
                    Pos2::new(modal_rect.min.x, fr.min.y),
                    Pos2::new(modal_rect.max.x, fr.min.y),
                ],
                Stroke::new(1.0_f32, BORDER_RULE),
            );
            ui.painter().rect_stroke(
                modal_rect,
                outer_r,
                Stroke::new(1.0_f32, BORDER_MODAL_RIM),
                egui::StrokeKind::Inside,
            );
        });

    // If the user switched away from the Hotkeys tab while recording/editing, stop cleanly.
    if *active_tab != SettingsTab::Hotkeys
        && (state.hotkeys.recording_binding_id.is_some() || state.hotkeys.renaming.is_some())
    {
        let was_rec = state.hotkeys.recording_binding_id.is_some();
        state.hotkeys.cancel_transient_modes();
        if was_rec {
            actions.push(UiAction::SetHotkeyRecording(false));
        }
    }

    // Standard Settings modal keyboard shortcuts when no text input or hotkey recorder is active.
    let shortcuts_enabled = !ctx.wants_keyboard_input()
        && state.hotkeys.recording_binding_id.is_none()
        && state.hotkeys.renaming.is_none()
        && !snap.hotkey_recording;
    if shortcuts_enabled {
        let (esc_k, undo_k, redo_k, save_k, backup_k, studio_k, tab_next, tab_prev, tab_num) = ctx
            .input(|i| {
                let ctrl = i.modifiers.ctrl || i.modifiers.command;
                let shift = i.modifiers.shift;
                let alt = i.modifiers.alt;
                let tab_num = if ctrl && !alt && !shift {
                    [
                        (egui::Key::Num1, SettingsTab::Overview),
                        (egui::Key::Num2, SettingsTab::HudLayout),
                        (egui::Key::Num3, SettingsTab::Hotkeys),
                        (egui::Key::Num4, SettingsTab::BattleAudio),
                        (egui::Key::Num5, SettingsTab::DisplayStartup),
                        (egui::Key::Num6, SettingsTab::BackupShare),
                        (egui::Key::Num7, SettingsTab::Updates),
                    ]
                    .into_iter()
                    .find_map(|(k, tab)| i.key_pressed(k).then_some(tab))
                } else {
                    None
                };
                (
                    i.key_pressed(egui::Key::Escape),
                    ctrl && !shift && !alt && i.key_pressed(egui::Key::Z),
                    (ctrl && !alt && i.key_pressed(egui::Key::Y))
                        || (ctrl && shift && !alt && i.key_pressed(egui::Key::Z)),
                    ctrl && !shift && !alt && i.key_pressed(egui::Key::S),
                    ctrl && shift && !alt && i.key_pressed(egui::Key::S),
                    ctrl && !shift && !alt && i.key_pressed(egui::Key::E),
                    ctrl && !shift && !alt && i.key_pressed(egui::Key::Tab),
                    ctrl && shift && !alt && i.key_pressed(egui::Key::Tab),
                    tab_num,
                )
            });

        if esc_k {
            actions.push(UiAction::CloseEditMode);
        } else if (undo_k && state.undo_settings(config, workspace))
            || (redo_k && state.redo_settings(config, workspace))
        {
            undo_redo_acted = true;
            actions.push(UiAction::SaveConfigQuiet);
        } else if save_k {
            actions.push(UiAction::SaveConfig);
        } else if backup_k {
            actions.push(UiAction::CreateManualBackup {
                label: String::new(),
            });
        } else if studio_k && allow_layout_editor {
            *layout_editor = true;
        } else if let Some(tab) = tab_num {
            *active_tab = tab;
        } else if tab_next || tab_prev {
            const TABS: [SettingsTab; 7] = [
                SettingsTab::Overview,
                SettingsTab::HudLayout,
                SettingsTab::Hotkeys,
                SettingsTab::BattleAudio,
                SettingsTab::DisplayStartup,
                SettingsTab::BackupShare,
                SettingsTab::Updates,
            ];
            let cur = TABS.iter().position(|t| t == active_tab).unwrap_or(0);
            let next = if tab_next {
                (cur + 1) % TABS.len()
            } else {
                (cur + TABS.len() - 1) % TABS.len()
            };
            *active_tab = TABS[next];
        }
    }

    // Skip deep-cloning `PortableSettings` + `sanitize()` on pure idle/hover frames with no input.
    let had_user_input = state.last_committed_settings.is_none()
        || ctx.input(|i| !i.events.is_empty() || i.pointer.any_down() || i.pointer.any_released());
    if !undo_redo_acted && had_user_input {
        state.commit_settings_history(config, workspace);
    }

    output.interactive_rects.push(area.response.rect);
    output
}

fn render_general_tab(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    config: &mut ClientConfig,
    lang: UiLanguage,
    actions: &mut Vec<UiAction>,
    interactive_rects: &mut Vec<Rect>,
) {
    let st = &lang.text().settings;
    let cmn = &lang.text().common;
    let id_t = &lang.text().identity;

    wt_group_header(ui, st.grp_interface, 0.0);
    let detected_auto = UiLanguageSetting::Auto.resolve(snap.system_language);
    let auto_label = format!(
        "{} ({})",
        st.language_auto_prefix,
        detected_auto.native_name()
    );
    let mut lang_options: Vec<(UiLanguageSetting, String)> =
        Vec::with_capacity(UiLanguage::ALL.len() + 1);
    lang_options.push((UiLanguageSetting::Auto, auto_label.clone()));
    for &item in UiLanguage::ALL {
        lang_options.push((
            UiLanguageSetting::Fixed(item),
            item.selector_label().to_owned(),
        ));
    }
    let current_lang_label = match config.overlay.language {
        UiLanguageSetting::Auto => auto_label,
        UiLanguageSetting::Fixed(fixed) => fixed.selector_label().to_owned(),
    };
    wt_flat_row(ui, st.language_label, Some(st.language_tip), 236.0, |ui| {
        let w = ui.available_width();
        let (_changed, popup_rect) = wt_dropdown(
            ui,
            "overlay_ui_language_dropdown",
            &current_lang_label,
            w,
            &mut config.overlay.language,
            &lang_options,
        );
        if let Some(pr) = popup_rect {
            interactive_rects.push(pr);
        }
    });

    wt_group_header(ui, st.grp_connection_identity, 16.0);

    let (status_text, status_col) = match &snap.connection {
        ConnectionState::Connected => {
            let link_tag = match (
                snap.connection_metrics.transport,
                snap.connection_metrics.rtt_ms,
            ) {
                (ConnectionTransport::WebSocket, Some(ms)) => format!(" · WS {ms}ms"),
                (ConnectionTransport::WebSocket, None) => " · WS".to_owned(),
                (ConnectionTransport::Sse, Some(ms)) => format!(" · SSE {ms}ms"),
                (ConnectionTransport::Sse, None) => " · SSE".to_owned(),
                (ConnectionTransport::None, _) => String::new(),
            };
            let col = if snap.connection_metrics.degraded {
                COLOR_WARN
            } else {
                COLOR_OK
            };
            if let Some(member) = &snap.member {
                (
                    format!(
                        "{} · [{}] {}{}",
                        st.status_connected, member.clan_tag, member.display_name, link_tag
                    ),
                    col,
                )
            } else {
                (format!("{}{}", st.status_connected, link_tag), col)
            }
        }
        ConnectionState::Connecting => (st.status_connecting.to_owned(), COLOR_WARN),
        ConnectionState::Revoked { reason } => (
            format!("{} ({reason})", st.status_reconnecting),
            COLOR_DANGER,
        ),
        ConnectionState::Disconnected => (st.status_local_waiting.to_owned(), COLOR_MUTED),
    };
    wt_flat_row(ui, st.room_status, Some(st.room_status_tip), 320.0, |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if wt_small_button_icon(
            ui,
            st.reconnect,
            WtButtonTone::Standard,
            Some(WtAtlasIcon::Refresh),
            Some(WtFontGlyph::SyncArrows),
        )
        .on_hover_text(st.reconnect_tip)
        .clicked()
        {
            actions.push(UiAction::ReconnectServer);
        }
        ui.add(egui::Label::new(rt_ui(status_text, 11.5, status_col)).truncate());
    });

    // Discord OAuth2 / Link Code / WT IRC Verification controls (required for restricted servers
    // and optional for linking a Discord account on open-access servers).
    if config.server_url().is_some() {
        let has_token = config.session_token().is_some();
        let needs_wt_verify = snap.member.as_ref().is_some_and(|m| m.wt_account.is_none())
            || matches!(
                &snap.connection,
                ConnectionState::Revoked { reason } if reason.eq_ignore_ascii_case("wt_link_required")
            );
        wt_flat_row_wrapped(ui, true, st.auth_label, None, 340.0, |ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            if has_token
                && wt_small_button_enabled(
                    ui,
                    !snap.auth_in_progress,
                    st.logout_btn,
                    WtButtonTone::GhostDanger,
                )
                .clicked()
            {
                actions.push(UiAction::LogoutSession);
            }
            if has_token
                && needs_wt_verify
                && wt_small_button_enabled(
                    ui,
                    !snap.auth_in_progress,
                    st.wt_verify_btn,
                    WtButtonTone::Standard,
                )
                .clicked()
            {
                actions.push(UiAction::StartWtVerify);
            }
            if wt_small_button_enabled(
                ui,
                !snap.auth_in_progress,
                "/overlay link",
                WtButtonTone::Standard,
            )
            .clicked()
            {
                actions.push(UiAction::StartDiscordLinkCode);
            }
            if wt_small_button_enabled(
                ui,
                !snap.auth_in_progress,
                st.discord_oauth_btn,
                WtButtonTone::PrimaryBlue,
            )
            .clicked()
            {
                actions.push(UiAction::StartDiscordOAuth);
            }
        });
        if let Some(code) = &snap.active_link_code {
            wt_flat_row(ui, st.link_code_label, None, 320.0, |ui| {
                ui.label(rt_mono(format!("/overlay link {code}"), 11.5, COLOR_GOLD));
            });
        }
        if let Some(code) = &snap.active_wt_verify_code {
            wt_flat_row(ui, st.wt_irc_label, None, 320.0, |ui| {
                ui.label(rt_mono(code, 11.5, COLOR_GOLD));
            });
        }
    }

    if let Some(local_id) = &snap.local_wt_identity {
        let streamer_tag = if local_id.streamer_mode == Some(true) {
            id_t.streamer_tag
        } else {
            ""
        };
        let linked_uid = snap
            .member
            .as_ref()
            .and_then(|m| m.wt_account.as_ref())
            .map(|a| a.wt_user_id.as_str());
        let is_alt = local_id.mismatches_linked(linked_uid);
        let alt_tag = if is_alt { id_t.alt_synced_badge } else { "" };
        let src_lbl = lang.identity_source_label(local_id.source);
        let (val_text, val_col, tip) = if local_id.not_logged_in {
            (
                format!("{}: {})", id_t.login_screen_last, local_id.display_label()),
                COLOR_WARN,
                st.login_screen_tip.to_owned(),
            )
        } else {
            let badge = if local_id.verified_live {
                id_t.live_badge
            } else {
                src_lbl
            };
            let col = if is_alt {
                COLOR_WARN
            } else if local_id.verified_live {
                COLOR_OK
            } else {
                COLOR_TEXT
            };
            (
                format!(
                    "{} ({badge}){alt_tag}{streamer_tag}",
                    local_id.display_label()
                ),
                col,
                format!(
                    "{} ({src_lbl}, {}: {}, {}: {}).",
                    id_t.detected_tip_prefix,
                    id_t.verified_live_field,
                    local_id.verified_live,
                    id_t.candidates_field,
                    local_id.candidate_count
                ),
            )
        };
        wt_flat_row(ui, st.detected_wt, Some(&tip), 320.0, |ui| {
            ui.add(egui::Label::new(rt_ui(val_text, 11.5, val_col)).truncate());
        });
    } else {
        wt_flat_row(
            ui,
            st.detected_wt,
            Some(st.detected_wt_waiting_tip),
            320.0,
            |ui| {
                ui.label(rt_ui(st.waiting_for_wt, 11.5, COLOR_MUTED));
            },
        );
    }

    // Compact Local API (127.0.0.1:8111) health & WebUIHud degraded diagnostic banner
    {
        let h = &snap.local_api_health;
        let url_short = snap
            .wt_active_url
            .as_deref()
            .unwrap_or("http://127.0.0.1:8111")
            .trim_start_matches("http://");
        let active_ep = [
            h.state_ok,
            h.indicators_ok,
            h.map_info_ok,
            h.map_obj_ok,
            h.map_img_ok,
            h.mission_ok,
            h.hudmsg_ok,
            h.gamechat_ok,
            h.replay_status_ok,
            h.replay_oracle_ok,
            h.loc_ok,
            h.weblog_ok,
            h.dm_log_enabled,
            h.fm_commands_ok || h.fm_log_ok,
            h.rpc_ok,
        ]
        .into_iter()
        .filter(|&ok| ok)
        .count();
        let (api_state, api_col) = if !snap.wt_connected {
            (st.local_api_waiting, COLOR_WARN)
        } else if snap.webui_hud_degraded {
            (st.local_api_degraded, COLOR_DANGER)
        } else if snap.is_replay_or_test_drive {
            (st.local_api_replay, COLOR_GOLD)
        } else if snap.in_battle {
            (st.local_api_battle, COLOR_OK)
        } else {
            (st.local_api_hangar, COLOR_OK)
        };
        let status_summary = if snap.wt_connected && active_ep > 0 {
            format!("{api_state} · {url_short} ({active_ep}/15)")
        } else {
            format!("{api_state} · {url_short}")
        };
        wt_flat_row(
            ui,
            st.local_api_status_label,
            Some(st.local_api_status_tip),
            360.0,
            |ui| {
                ui.add(egui::Label::new(rt_ui(status_summary, 11.5, api_col)).truncate());
            },
        );
        if snap.webui_hud_degraded {
            ui.add_space(4.0);
            egui::Frame::new()
                .fill(BG_WELL)
                .stroke(Stroke::new(1.0_f32, with_alpha(COLOR_DANGER, 0.72)))
                .corner_radius(CornerRadius::same(2))
                .inner_margin(egui::Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(rt_ui(st.local_api_degraded_hint, 10.8, COLOR_WARN))
                            .wrap(),
                    );
                });
        }
    }

    let url_trimmed = config.server.url.trim();
    let can_reset_default = !url_trimmed.is_empty() && url_trimmed != DEFAULT_SERVER_URL;
    let placeholder_url = if DEFAULT_SERVER_URL.is_empty() {
        "https://wtbot.example.com"
    } else {
        DEFAULT_SERVER_URL
    };
    wt_flat_row(ui, st.server_url, Some(st.server_url_tip), 400.0, |ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        let ctrl_avail = ui.available_width();
        let def_w = wt_measure_small_button_width(ui, &[cmn.default], 56.0);
        let apply_w = wt_measure_small_button_width(ui, &[cmn.apply], 54.0);
        let single_line_input_w = ctrl_avail - def_w - apply_w - 10.0;
        let min_comfortable_input_w =
            (wt_measure_text_width(ui, placeholder_url, font_ui(12.0)) + 28.0).max(160.0);
        if single_line_input_w >= min_comfortable_input_w {
            if wt_small_button_fixed(
                ui,
                def_w,
                can_reset_default,
                cmn.default,
                WtButtonTone::Standard,
            )
            .clicked()
            {
                DEFAULT_SERVER_URL.clone_into(&mut config.server.url);
                actions.push(UiAction::SaveConfig);
            }
            if wt_small_button_fixed(ui, apply_w, true, cmn.apply, WtButtonTone::Standard)
                .on_hover_text(st.server_url_apply_tip)
                .clicked()
            {
                actions.push(UiAction::SaveConfig);
            }
            // Keep input width strictly invariant within available row space.
            wt_text_input(
                ui,
                &mut config.server.url,
                placeholder_url,
                single_line_input_w,
            );
        } else {
            ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
                ui.set_min_width(ctrl_avail);
                ui.set_max_width(ctrl_avail);
                ui.spacing_mut().item_spacing.y = 4.0;
                wt_text_input(ui, &mut config.server.url, placeholder_url, ctrl_avail);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    if wt_small_button_fixed(
                        ui,
                        def_w,
                        can_reset_default,
                        cmn.default,
                        WtButtonTone::Standard,
                    )
                    .clicked()
                    {
                        DEFAULT_SERVER_URL.clone_into(&mut config.server.url);
                        actions.push(UiAction::SaveConfig);
                    }
                    if wt_small_button_fixed(ui, apply_w, true, cmn.apply, WtButtonTone::Standard)
                        .on_hover_text(st.server_url_apply_tip)
                        .clicked()
                    {
                        actions.push(UiAction::SaveConfig);
                    }
                });
            });
        }
    });

    wt_group_header(ui, st.grp_quick_actions, 14.0);
    wt_flat_row_wrapped(ui, true, st.actions_label, None, 360.0, |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if snap.permissions().contains(Capability::ManageRoom)
            && wt_small_button_icon(
                ui,
                st.reset_room,
                WtButtonTone::GhostDanger,
                Some(WtAtlasIcon::Trash),
                None,
            )
            .clicked()
        {
            actions.push(UiAction::ResetRoom);
        }
        if wt_small_button_icon(
            ui,
            st.hide_show,
            WtButtonTone::Standard,
            None,
            Some(WtFontGlyph::SlashedEye),
        )
        .clicked()
        {
            actions.push(UiAction::ToggleOverlayVisibility);
        }
        let can_force = snap.scout_state != ScoutState::Needed
            && snap.permissions().contains(Capability::ForceRescout);
        let cap_label = if snap.capture_in_progress {
            st.capturing
        } else if snap.wants_flags_refresh && snap.scout_state == ScoutState::Ready && !can_force {
            st.refresh_flags_btn
        } else {
            st.capture_tab_btn
        };
        // Lock button width across all capture states so starting capture never shifts siblings.
        let cap_w = wt_measure_small_button_width(
            ui,
            &[st.capture_tab_btn, st.refresh_flags_btn, st.capturing],
            88.0,
        ) + 16.0;
        if wt_small_button_fixed_icon(
            ui,
            cap_w,
            !snap.capture_in_progress,
            cap_label,
            WtButtonTone::Standard,
            Some(WtAtlasIcon::Scouting),
            Some(WtFontGlyph::Binoculars),
        )
        .clicked()
        {
            actions.push(UiAction::ManualTabCapture {
                force_refresh: can_force,
            });
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn render_hud_layout_tab(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    config: &mut ClientConfig,
    workspace: &mut HudWorkspace,
    lang: UiLanguage,
    state: &mut EditModeState,
    actions: &mut Vec<UiAction>,
    interactive_rects: &mut Vec<Rect>,
) {
    let st = &lang.text().settings;
    let gm = &lang.text().modes;
    let cmn = &lang.text().common;
    let avail_w = ui.available_width().max(260.0);

    // ── Active Game Mode & Squadron Separation ──
    wt_group_header(ui, gm.grp_game_mode, 0.0);
    let detected_mode = snap.effective_mode();
    let mode_src = lang.mode_source_label(snap.resolved_mode.source);
    let cur_mode_lbl = match snap.manual_mode_override {
        Some(m) => format!("{}: {}", gm.manual_override_prefix, lang.game_mode_label(m)),
        None => format!(
            "{}: {} ({mode_src})",
            gm.auto_detected_prefix,
            lang.game_mode_label(detected_mode)
        ),
    };
    let mut mode_opts: Vec<(Option<GameModeCategory>, String)> =
        Vec::with_capacity(GameModeCategory::ALL_SELECTABLE.len() + 1);
    mode_opts.push((
        None,
        format!(
            "{} ({})",
            gm.auto_detected_prefix,
            lang.game_mode_label(detected_mode)
        ),
    ));
    for &cat in GameModeCategory::ALL_SELECTABLE {
        mode_opts.push((Some(cat), lang.game_mode_label(cat).to_owned()));
    }
    let mut sel_mode = snap.manual_mode_override;
    wt_flat_row(
        ui,
        gm.active_mode_label,
        Some(gm.active_mode_tip),
        320.0,
        |ui| {
            let w = ui.available_width();
            let (ch, pr) = wt_dropdown(
                ui,
                "settings_active_game_mode",
                &cur_mode_lbl,
                w,
                &mut sel_mode,
                &mode_opts,
            );
            if let Some(r) = pr {
                interactive_rects.push(r);
            }
            if ch {
                actions.push(UiAction::SetManualGameMode(sel_mode));
            }
        },
    );
    if let Some(leader) = &snap.resolved_mode.leader_mode {
        let lname = leader
            .leader_nick
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("Squad Leader");
        ui.label(rt_mono(
            format!(
                "{}: {} — {}",
                gm.leader_mode_prefix,
                lname,
                lang.game_mode_label(leader.mode)
            ),
            10.5,
            COLOR_GOLD,
        ));
    }

    // ── Active Profile & Appearance (no duplicate HUD Studio CTA; header CTA is always visible) ──
    wt_group_header(ui, st.grp_atomic_hud, 16.0);

    let profile_options: Vec<(String, String)> = workspace
        .profiles
        .iter()
        .map(|p| {
            let display_name = lang
                .template_meta(&p.id)
                .map_or(p.name.as_str(), |(n, _)| n);
            let builtin_tag = if p.builtin {
                format!(" [{}]", st.builtin_preset_badge)
            } else {
                String::new()
            };
            let role_tag = if p.role == ProfileRole::Layer {
                " [Layer]"
            } else {
                ""
            };
            (
                p.id.clone(),
                format!(
                    "{display_name}{builtin_tag}{role_tag} ({})",
                    lang.format_items(p.nodes.len())
                ),
            )
        })
        .collect();
    let active_prof = workspace.active_profile();
    let active_is_builtin = active_prof.builtin;
    let active_label = lang
        .template_meta(&active_prof.id)
        .map_or_else(|| active_prof.name.clone(), |(n, _)| n.to_owned());
    let can_delete_profile = !active_is_builtin && workspace.profiles.len() > 1;
    let can_reset_profile = !active_is_builtin;
    let mut delete_active_profile = false;
    let mut reset_active_profile = false;
    let mut clone_active_profile = false;

    wt_flat_row(
        ui,
        st.active_hud_profile,
        Some(st.active_hud_profile_tip),
        360.0,
        |ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            let ctrl_avail = ui.available_width();
            if wt_small_button_fixed(ui, 24.0, can_delete_profile, "X", WtButtonTone::GhostDanger)
                .on_hover_text(if active_is_builtin {
                    st.builtin_delete_locked_tip
                } else {
                    st.delete_profile_tip
                })
                .clicked()
            {
                delete_active_profile = true;
            }
            let rst_w = wt_measure_small_button_width(ui, &[cmn.reset], 50.0);
            if wt_small_button_fixed(
                ui,
                rst_w,
                can_reset_profile,
                cmn.reset,
                WtButtonTone::Standard,
            )
            .on_hover_text(if active_is_builtin {
                st.builtin_reset_locked_tip
            } else {
                st.reset_active_tip
            })
            .clicked()
            {
                reset_active_profile = true;
            }
            let clone_w = wt_measure_small_button_width(ui, &[st.clone_btn], 50.0);
            if wt_small_button_fixed(ui, clone_w, true, st.clone_btn, WtButtonTone::Standard)
                .on_hover_text(st.new_clone_profile_tip)
                .clicked()
            {
                clone_active_profile = true;
            }
            let dd_w = (ctrl_avail - 24.0 - rst_w - clone_w - 15.0).max(120.0);
            let (changed, popup_r) = wt_dropdown(
                ui,
                "active_hud_profile_dropdown",
                &active_label,
                dd_w,
                &mut workspace.active_profile_id,
                &profile_options,
            );
            if let Some(pr) = popup_r {
                interactive_rects.push(pr);
            }
            if changed {
                actions.push(UiAction::SaveHudWorkspaceQuiet);
            }
        },
    );
    let auto_copy_name = |prof: &overlay_core::hud_schema::HudProfile| -> String {
        let raw = lang
            .template_meta(&prof.id)
            .map_or(prof.name.as_str(), |(n, _)| n);
        let base = raw
            .strip_suffix(" (Default)")
            .or_else(|| raw.strip_suffix(" (базовый)"))
            .unwrap_or(raw);
        match lang {
            UiLanguage::Ru => format!("{base} (Копия)"),
            UiLanguage::En => format!("{base} (Custom)"),
        }
    };
    if reset_active_profile && workspace.reset_active_profile_to_factory() {
        actions.push(UiAction::SaveHudWorkspaceQuiet);
    }
    if clone_active_profile {
        let copy_name = auto_copy_name(workspace.active_profile());
        let active_id = workspace.active_profile_id.clone();
        let _ = workspace.duplicate_profile(&active_id, Some(&copy_name));
        actions.push(UiAction::SaveHudWorkspaceQuiet);
    }
    if delete_active_profile && workspace.delete_profile(&workspace.active_profile_id.clone()) {
        actions.push(UiAction::SaveHudWorkspaceQuiet);
    }

    wt_flat_row(
        ui,
        st.new_clone_profile,
        Some(st.new_clone_profile_tip),
        270.0,
        |ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            let ctrl_avail = ui.available_width();
            let blank_w = wt_measure_small_button_width(ui, &[st.blank_plus_btn], 64.0);
            if wt_small_button_fixed(ui, blank_w, true, st.blank_plus_btn, WtButtonTone::Standard)
                .clicked()
            {
                let name = std::mem::take(&mut state.new_profile_name);
                workspace.create_blank_profile(&name);
                actions.push(UiAction::SaveHudWorkspaceQuiet);
            }
            let input_w = (ctrl_avail - blank_w - 5.0).max(100.0);
            wt_text_input(
                ui,
                &mut state.new_profile_name,
                st.new_profile_placeholder,
                input_w,
            );
        },
    );

    wt_flat_row(
        ui,
        gm.profile_role_label,
        Some(gm.profile_role_tip),
        270.0,
        |ui| {
            let mut role_draft = workspace.active_profile().role;
            let role_opts = [
                (ProfileRole::Full, gm.profile_role_full, false),
                (ProfileRole::Layer, gm.profile_role_layer, false),
            ];
            if wt_segmented_control(ui, &mut role_draft, &role_opts) {
                let copy_name = auto_copy_name(workspace.active_profile());
                let prof = workspace.ensure_active_profile_editable(Some(&copy_name));
                prof.role = role_draft;
                actions.push(UiAction::SaveHudWorkspaceQuiet);
            }
        },
    );

    wt_flat_row(
        ui,
        st.master_hud_opacity,
        Some(st.master_hud_opacity_tip),
        236.0,
        |ui| {
            let w = ui.available_width();
            let mut op_draft = workspace.active_profile().master_opacity;
            let lbl = format!("{:.0}%", op_draft * 100.0);
            let resp = wt_slider_f32(ui, &mut op_draft, 0.10..=1.0, Some(0.01), &lbl, w);
            if resp.changed() {
                let was_builtin = workspace.is_active_profile_builtin();
                let copy_name = auto_copy_name(workspace.active_profile());
                let prof = workspace.ensure_active_profile_editable(Some(&copy_name));
                prof.master_opacity = op_draft;
                if was_builtin {
                    actions.push(UiAction::SaveHudWorkspaceQuiet);
                }
            }
        },
    );

    wt_flat_row(ui, st.ui_scale, Some(st.ui_scale_tip), 236.0, |ui| {
        let w = ui.available_width();
        let mut shown_scale = state.draft_ui_scale.unwrap_or(config.overlay.ui_scale);
        let lbl = format!("{:.0}%", shown_scale * 100.0);
        let resp = wt_slider_f32(ui, &mut shown_scale, 0.75..=2.0, Some(0.05), &lbl, w);
        if resp.dragged() {
            state.draft_ui_scale = Some(shown_scale);
        } else if resp.drag_stopped() || resp.changed() {
            config.overlay.ui_scale = shown_scale.clamp(0.75, 2.0);
            state.draft_ui_scale = None;
        }
    });

    // ── Overlay Modules (8111 & Tactical) — works immediately on read-only built-in presets too ──
    wt_group_header(ui, st.grp_overlay_modules, 16.0);
    wt_flat_row(
        ui,
        st.mod_telemetry,
        Some(st.mod_telemetry_tip),
        50.0,
        |ui| {
            wt_toggle_switch(ui, &mut config.hud.enabled);
        },
    );
    wt_flat_row_enabled(
        ui,
        config.hud.enabled,
        st.ground_alerts_only,
        Some(st.ground_alerts_only_tip),
        50.0,
        |ui| {
            wt_toggle_switch(ui, &mut config.hud.ground_alerts_only);
        },
    );
    wt_flat_row_enabled(
        ui,
        config.hud.enabled,
        st.mod_vehicle_systems,
        Some(st.mod_vehicle_systems_tip),
        50.0,
        |ui| {
            wt_toggle_switch(ui, &mut config.hud.show_vehicle_systems);
        },
    );
    wt_flat_row(
        ui,
        st.mod_mission_rtb,
        Some(st.mod_mission_rtb_tip),
        50.0,
        |ui| {
            wt_toggle_switch(ui, &mut config.hud.show_mission_objectives);
        },
    );
    wt_flat_row(
        ui,
        st.mod_protection_log,
        Some(st.mod_protection_log_tip),
        50.0,
        |ui| {
            wt_toggle_switch(ui, &mut config.hud.show_protection_log);
        },
    );
    wt_flat_row(
        ui,
        st.mod_tactical_map,
        Some(st.mod_tactical_map_tip),
        50.0,
        |ui| {
            wt_toggle_switch(ui, &mut config.squadron.show_minimap);
        },
    );
    wt_flat_row(
        ui,
        st.mod_kill_feed,
        Some(st.mod_kill_feed_tip),
        50.0,
        |ui| {
            wt_toggle_switch(ui, &mut config.hud.show_kill_feed);
        },
    );
    wt_flat_row(
        ui,
        st.mod_battle_chat,
        Some(st.mod_battle_chat_tip),
        50.0,
        |ui| {
            wt_toggle_switch(ui, &mut config.hud.show_battle_chat);
        },
    );
    wt_flat_row(
        ui,
        st.mod_local_api_status,
        Some(st.mod_local_api_status_tip),
        50.0,
        |ui| {
            wt_toggle_switch(ui, &mut config.hud.show_local_api_status);
        },
    );

    // ── Auto-Switch by Vehicle (always rendered, dimmed when OFF -> zero vertical jump) ──
    wt_group_header(ui, st.grp_auto_switch, 16.0);
    wt_flat_row(
        ui,
        st.enable_auto_switch,
        Some(st.enable_auto_switch_tip),
        50.0,
        |ui| {
            if wt_toggle_switch(ui, &mut workspace.bindings.enabled).changed() {
                actions.push(UiAction::SaveHudWorkspaceQuiet);
            }
        },
    );
    let auto_enabled = workspace.bindings.enabled;
    let mut bind_opts: Vec<(Option<String>, String)> =
        Vec::with_capacity(workspace.profiles.len() + 1);
    bind_opts.push((None, st.use_active_profile.to_owned()));
    for p in &workspace.profiles {
        let display_name = lang
            .template_meta(&p.id)
            .map_or_else(|| p.name.clone(), |(n, _)| n.to_owned());
        bind_opts.push((Some(p.id.clone()), display_name));
    }
    let resolve_name =
        |opt: &Option<String>, profiles: &[overlay_core::hud_schema::HudProfile]| -> String {
            match opt {
                None => st.use_active_profile.to_owned(),
                Some(id) => profiles.iter().find(|p| &p.id == id).map_or_else(
                    || id.clone(),
                    |p| {
                        lang.template_meta(&p.id)
                            .map_or_else(|| p.name.clone(), |(n, _)| n.to_owned())
                    },
                ),
            }
        };
    let air_lbl = resolve_name(&workspace.bindings.air_profile_id, &workspace.profiles);
    let heli_lbl = resolve_name(&workspace.bindings.heli_profile_id, &workspace.profiles);
    let gnd_lbl = resolve_name(&workspace.bindings.ground_profile_id, &workspace.profiles);
    let nav_lbl = resolve_name(&workspace.bindings.naval_profile_id, &workspace.profiles);
    let hng_lbl = resolve_name(&workspace.bindings.hangar_profile_id, &workspace.profiles);

    for (id_salt, row_lbl, slot, cur_lbl) in [
        (
            "bind_air",
            st.aircraft_profile,
            &mut workspace.bindings.air_profile_id,
            air_lbl,
        ),
        (
            "bind_heli",
            st.helicopter_profile,
            &mut workspace.bindings.heli_profile_id,
            heli_lbl,
        ),
        (
            "bind_ground",
            st.ground_profile,
            &mut workspace.bindings.ground_profile_id,
            gnd_lbl,
        ),
        (
            "bind_naval",
            gm.naval_profile,
            &mut workspace.bindings.naval_profile_id,
            nav_lbl,
        ),
        (
            "bind_hangar",
            st.hangar_profile,
            &mut workspace.bindings.hangar_profile_id,
            hng_lbl,
        ),
    ] {
        wt_flat_row_enabled(ui, auto_enabled, row_lbl, None, 236.0, |ui| {
            let w = ui.available_width();
            let (ch, pr) = wt_dropdown(ui, id_salt, &cur_lbl, w, slot, &bind_opts);
            if let Some(r) = pr {
                interactive_rects.push(r);
            }
            if ch {
                actions.push(UiAction::SaveHudWorkspaceQuiet);
            }
        });
    }

    // Optional Squadron Battles Add-on Layer (stacks automatically on top of vehicle profile in SRE).
    let mut layer_opts: Vec<(Option<String>, String)> =
        Vec::with_capacity(workspace.profiles.len() + 1);
    layer_opts.push((None, gm.sre_layer_none.to_owned()));
    for p in &workspace.profiles {
        let display_name = lang
            .template_meta(&p.id)
            .map_or_else(|| p.name.clone(), |(n, _)| n.to_owned());
        let suffix = if p.role == ProfileRole::Layer {
            " [Layer]"
        } else {
            ""
        };
        layer_opts.push((Some(p.id.clone()), format!("{display_name}{suffix}")));
    }
    let sre_layer_lbl = match &workspace.bindings.sre_layer_profile_id {
        None => gm.sre_layer_none.to_owned(),
        Some(id) => workspace.profiles.iter().find(|p| &p.id == id).map_or_else(
            || id.clone(),
            |p| {
                lang.template_meta(&p.id)
                    .map_or_else(|| p.name.clone(), |(n, _)| n.to_owned())
            },
        ),
    };
    wt_flat_row_enabled(
        ui,
        auto_enabled,
        gm.sre_layer_profile,
        Some(gm.sre_layer_profile_tip),
        236.0,
        |ui| {
            let w = ui.available_width();
            let (ch, pr) = wt_dropdown(
                ui,
                "bind_sre_layer",
                &sre_layer_lbl,
                w,
                &mut workspace.bindings.sre_layer_profile_id,
                &layer_opts,
            );
            if let Some(r) = pr {
                interactive_rects.push(r);
            }
            if ch {
                actions.push(UiAction::SaveHudWorkspaceQuiet);
            }
        },
    );

    // ── Advanced Mode & Vehicle Routing Rules ──
    wt_group_header(ui, gm.grp_routing_rules, 16.0);
    wt_flat_row(
        ui,
        gm.enable_routing_rules,
        Some(gm.enable_routing_rules_tip),
        160.0,
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let can_add = workspace.routing.rules.len() < MAX_ROUTING_RULES;
            if wt_small_button_enabled(ui, can_add, gm.add_rule_btn, WtButtonTone::PrimaryBlue)
                .clicked()
            {
                let id = workspace.next_unique_rule_id("rule");
                let default_layer = workspace
                    .profiles
                    .iter()
                    .find(|p| p.role == ProfileRole::Layer)
                    .map(|p| p.id.clone());
                workspace.routing.rules.push(ProfileRoutingRule {
                    id,
                    name: format!("Rule {}", workspace.routing.rules.len() + 1),
                    enabled: true,
                    phase: RulePhase::Any,
                    mode_filter: GameModeFilter::SquadronOnly,
                    vehicles: Vec::new(),
                    squad_scope: SquadVisibilityScope::Any,
                    profile_id: None,
                    overlay_profile_ids: default_layer.into_iter().collect(),
                });
                workspace.routing.enabled = true;
                actions.push(UiAction::SaveHudWorkspaceQuiet);
            }
            if wt_toggle_switch(ui, &mut workspace.routing.enabled).changed() {
                actions.push(UiAction::SaveHudWorkspaceQuiet);
            }
        },
    );

    let live_ctx = HudResolutionContext {
        in_battle: snap.in_battle,
        vehicle: (snap.in_battle && snap.telemetry.valid).then(|| snap.telemetry.hud_preset()),
        mode: snap.effective_mode(),
        difficulty: snap.resolved_mode.difficulty,
        in_squad: snap.is_in_squad(),
    };
    let active_stack = workspace.resolve_stack(&live_ctx);
    let routing_on = workspace.routing.enabled;

    let mut rule_base_opts: Vec<(Option<String>, String)> =
        Vec::with_capacity(workspace.profiles.len() + 1);
    rule_base_opts.push((None, gm.rule_keep_base.to_owned()));
    for p in &workspace.profiles {
        let dn = lang
            .template_meta(&p.id)
            .map_or_else(|| p.name.clone(), |(n, _)| n.to_owned());
        rule_base_opts.push((Some(p.id.clone()), dn));
    }
    let mut rule_layer_opts: Vec<(Option<String>, String)> =
        Vec::with_capacity(workspace.profiles.len() + 1);
    rule_layer_opts.push((None, gm.rule_no_layer.to_owned()));
    for p in &workspace.profiles {
        let dn = lang
            .template_meta(&p.id)
            .map_or_else(|| p.name.clone(), |(n, _)| n.to_owned());
        let suffix = if p.role == ProfileRole::Layer {
            " [Layer]"
        } else {
            ""
        };
        rule_layer_opts.push((Some(p.id.clone()), format!("{dn}{suffix}")));
    }

    if workspace.routing.rules.is_empty() {
        ui.label(rt_ui(gm.rule_empty_hint, 11.0, COLOR_MUTED));
    } else {
        let mut move_up: Option<usize> = None;
        let mut move_down: Option<usize> = None;
        let mut delete_idx: Option<usize> = None;
        let mut rules_changed = false;
        let rule_count = workspace.routing.rules.len();
        let st_vis = &lang.text().studio;
        let profile_names: Vec<(String, String)> = workspace
            .profiles
            .iter()
            .map(|p| {
                let dn = lang
                    .template_meta(&p.id)
                    .map_or_else(|| p.name.clone(), |(n, _)| n.to_owned());
                (p.id.clone(), dn)
            })
            .collect();

        ui.add_enabled_ui(routing_on, |ui| {
            for (idx, rule) in workspace.routing.rules.iter_mut().enumerate() {
                let is_matched = active_stack.matched_rule_id.as_deref() == Some(rule.id.as_str())
                    || (rule.profile_id.is_none()
                        && !rule.overlay_profile_ids.is_empty()
                        && rule.matches(&live_ctx));
                let border_col = if is_matched && routing_on {
                    COLOR_OK
                } else {
                    BORDER_CARD
                };
                egui::Frame::new()
                    .fill(BG_WELL)
                    .stroke(Stroke::new(1.0_f32, border_col))
                    .corner_radius(CornerRadius::same(2))
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 5.0;
                        // Header line: enable toggle, name, ACTIVE badge, reorder/delete
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            if wt_toggle_switch(ui, &mut rule.enabled).changed() {
                                rules_changed = true;
                            }
                            let name_w = (avail_w - 200.0).clamp(90.0, 220.0);
                            if wt_text_input(ui, &mut rule.name, "Rule", name_w).changed() {
                                rules_changed = true;
                            }
                            if is_matched && routing_on {
                                ui.label(rt_mono(gm.rule_active_badge, 10.0, COLOR_OK));
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if wt_small_button_fixed(
                                        ui,
                                        22.0,
                                        true,
                                        "X",
                                        WtButtonTone::GhostDanger,
                                    )
                                    .clicked()
                                    {
                                        delete_idx = Some(idx);
                                    }
                                    if wt_small_button_fixed(
                                        ui,
                                        22.0,
                                        idx + 1 < rule_count,
                                        "v",
                                        WtButtonTone::Standard,
                                    )
                                    .clicked()
                                    {
                                        move_down = Some(idx);
                                    }
                                    if wt_small_button_fixed(
                                        ui,
                                        22.0,
                                        idx > 0,
                                        "^",
                                        WtButtonTone::Standard,
                                    )
                                    .clicked()
                                    {
                                        move_up = Some(idx);
                                    }
                                },
                            );
                        });

                        // Row A: Phase + Mode Filter + Squad Scope
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
                            let phase_opts = [
                                (RulePhase::Any, gm.rule_phase_any, false),
                                (RulePhase::InBattle, gm.rule_phase_battle, false),
                                (RulePhase::Hangar, gm.rule_phase_hangar, false),
                            ];
                            if wt_segmented_control(ui, &mut rule.phase, &phase_opts) {
                                rules_changed = true;
                            }
                            let mut fkind = match &rule.mode_filter {
                                GameModeFilter::Any => 0_u8,
                                GameModeFilter::SquadronOnly => 1,
                                GameModeFilter::NonSquadronOnly => 2,
                                GameModeFilter::Custom { .. } => 3,
                            };
                            let fopts = [
                                (0_u8, gm.filter_all, false),
                                (1_u8, gm.filter_sre_only, false),
                                (2_u8, gm.filter_non_sre, false),
                                (3_u8, gm.filter_custom, false),
                            ];
                            if wt_segmented_control(ui, &mut fkind, &fopts) {
                                rule.mode_filter = match fkind {
                                    0 => GameModeFilter::Any,
                                    1 => GameModeFilter::SquadronOnly,
                                    2 => GameModeFilter::NonSquadronOnly,
                                    _ => GameModeFilter::Custom {
                                        modes: vec![GameModeCategory::GroundRealistic],
                                        difficulties: Vec::new(),
                                        exclude_replay: true,
                                        exclude_test_drive: false,
                                    },
                                };
                                rules_changed = true;
                            }
                        });

                        // Custom mode chips when filter == Custom
                        if let GameModeFilter::Custom {
                            modes,
                            difficulties,
                            exclude_replay,
                            exclude_test_drive,
                        } = &mut rule.mode_filter
                        {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                                for &cat in GameModeCategory::ALL_SELECTABLE {
                                    let mut on = modes.contains(&cat);
                                    if wt_toggle_chip(ui, &mut on, lang.game_mode_short_label(cat))
                                    {
                                        if on {
                                            if !modes.contains(&cat) {
                                                modes.push(cat);
                                            }
                                        } else {
                                            modes.retain(|&c| c != cat);
                                        }
                                        rules_changed = true;
                                    }
                                }
                                for (diff, lbl) in [
                                    (BattleDifficulty::Arcade, "AB"),
                                    (BattleDifficulty::Realistic, "RB"),
                                    (BattleDifficulty::Simulator, "SB"),
                                ] {
                                    let mut on = difficulties.contains(&diff);
                                    if wt_toggle_chip(ui, &mut on, lbl) {
                                        if on {
                                            if !difficulties.contains(&diff) {
                                                difficulties.push(diff);
                                            }
                                        } else {
                                            difficulties.retain(|&d| d != diff);
                                        }
                                        rules_changed = true;
                                    }
                                }
                                rules_changed |=
                                    wt_toggle_chip(ui, exclude_replay, gm.filter_exclude_replay);
                                rules_changed |= wt_toggle_chip(
                                    ui,
                                    exclude_test_drive,
                                    gm.filter_exclude_test_drive,
                                );
                            });
                        }

                        // Row B: Vehicle multi-toggle (empty = all) + Squad Scope
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
                            for (veh, lbl) in [
                                (HudVehiclePreset::Air, st_vis.vis_air),
                                (HudVehiclePreset::Heli, st_vis.vis_heli),
                                (HudVehiclePreset::Ground, st_vis.vis_ground),
                                (HudVehiclePreset::Naval, st_vis.vis_naval),
                            ] {
                                let mut on = rule.vehicles.contains(&veh);
                                if wt_toggle_chip(ui, &mut on, lbl) {
                                    if on {
                                        if !rule.vehicles.contains(&veh) {
                                            rule.vehicles.push(veh);
                                        }
                                    } else {
                                        rule.vehicles.retain(|&v| v != veh);
                                    }
                                    rules_changed = true;
                                }
                            }
                            let sq_opts = [
                                (SquadVisibilityScope::Any, gm.squad_any, false),
                                (SquadVisibilityScope::InSquadOnly, gm.squad_in_squad, false),
                                (SquadVisibilityScope::SoloOnly, gm.squad_solo, false),
                            ];
                            if wt_segmented_control(ui, &mut rule.squad_scope, &sq_opts) {
                                rules_changed = true;
                            }
                        });

                        // Row C: Base profile & Add-on layer dropdowns
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                            let base_lbl = match &rule.profile_id {
                                None => gm.rule_keep_base.to_owned(),
                                Some(id) => profile_names
                                    .iter()
                                    .find(|(pid, _)| pid == id)
                                    .map_or_else(|| id.clone(), |(_, n)| n.clone()),
                            };
                            ui.label(rt_ui(gm.rule_base_prefix, 11.0, COLOR_LABEL));
                            let dd_w = ((avail_w - 130.0) * 0.5).clamp(110.0, 200.0);
                            let (b_ch, b_pr) = wt_dropdown(
                                ui,
                                ("rule_base", idx),
                                &base_lbl,
                                dd_w,
                                &mut rule.profile_id,
                                &rule_base_opts,
                            );
                            if let Some(r) = b_pr {
                                interactive_rects.push(r);
                            }
                            if b_ch {
                                rules_changed = true;
                            }

                            let mut primary_layer = rule.overlay_profile_ids.first().cloned();
                            let layer_lbl = match &primary_layer {
                                None => gm.rule_no_layer.to_owned(),
                                Some(id) => profile_names
                                    .iter()
                                    .find(|(pid, _)| pid == id)
                                    .map_or_else(|| id.clone(), |(_, n)| n.clone()),
                            };
                            ui.label(rt_ui(gm.rule_layer_prefix, 11.0, COLOR_LABEL));
                            let (l_ch, l_pr) = wt_dropdown(
                                ui,
                                ("rule_layer", idx),
                                &layer_lbl,
                                dd_w,
                                &mut primary_layer,
                                &rule_layer_opts,
                            );
                            if let Some(r) = l_pr {
                                interactive_rects.push(r);
                            }
                            if l_ch {
                                rule.overlay_profile_ids.clear();
                                if let Some(lid) = primary_layer {
                                    rule.overlay_profile_ids.push(lid);
                                }
                                rules_changed = true;
                            }
                        });
                    });
                ui.add_space(4.0);
            }
        });
        if let Some(i) = move_up
            && i > 0
        {
            workspace.routing.rules.swap(i - 1, i);
            rules_changed = true;
        } else if let Some(i) = move_down
            && i + 1 < workspace.routing.rules.len()
        {
            workspace.routing.rules.swap(i, i + 1);
            rules_changed = true;
        } else if let Some(i) = delete_idx
            && i < workspace.routing.rules.len()
        {
            workspace.routing.rules.remove(i);
            rules_changed = true;
        }
        if rules_changed {
            workspace.sanitize();
            actions.push(UiAction::SaveHudWorkspaceQuiet);
        }
    }

    // ── Templates (fixed 2-column grid strictly within `avail_w` — never overflows modal!) ──
    wt_group_header(
        ui,
        &format!(
            "{} ({})",
            st.my_templates_prefix,
            workspace.user_templates.len()
        ),
        16.0,
    );
    wt_flat_row(
        ui,
        st.create_template,
        Some(st.create_template_tip),
        340.0,
        |ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            let ctrl_avail = ui.available_width();
            let blank_w = wt_measure_small_button_width(ui, &[st.blank_plus_btn], 60.0);
            let save_w = wt_measure_small_button_width(ui, &[st.save_active_btn], 86.0);
            if wt_small_button_fixed(ui, blank_w, true, st.blank_plus_btn, WtButtonTone::Standard)
                .on_hover_text(st.blank_template_tip)
                .clicked()
            {
                let name = std::mem::take(&mut state.new_template_name);
                workspace.create_blank_template(&name, "");
                actions.push(UiAction::SaveHudWorkspaceQuiet);
            }
            if wt_small_button_fixed(
                ui,
                save_w,
                true,
                st.save_active_btn,
                WtButtonTone::PrimaryBlue,
            )
            .on_hover_text(st.save_active_tip)
            .clicked()
            {
                let name = std::mem::take(&mut state.new_template_name);
                workspace.save_active_as_template(&name, "");
                actions.push(UiAction::SaveHudWorkspaceQuiet);
            }
            let input_w = (ctrl_avail - blank_w - save_w - 10.0).max(96.0);
            wt_text_input(
                ui,
                &mut state.new_template_name,
                st.template_name_placeholder,
                input_w,
            );
        },
    );

    let grid_inner_w = (avail_w - 16.0).max(240.0);
    let col_gap = 8.0_f32;
    let col_w = ((grid_inner_w - col_gap) * 0.5).floor().max(110.0);
    let action_btn_w = 26.0_f32;
    let main_btn_w = (col_w - action_btn_w - 4.0).max(80.0);

    if !workspace.user_templates.is_empty() {
        let mut load_tmpl: Option<overlay_core::hud_schema::HudProfile> = None;
        let mut delete_tmpl_id: Option<String> = None;
        egui::Frame::new()
            .fill(Color32::TRANSPARENT)
            .inner_margin(egui::Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::new(col_gap, 6.0);
                for pair in workspace.user_templates.chunks(2) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = col_gap;
                        for tmpl in pair {
                            ui.allocate_ui_with_layout(
                                Vec2::new(col_w, 24.0),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    if wt_small_button_fixed(
                                        ui,
                                        main_btn_w,
                                        true,
                                        &format!("{} ({})", tmpl.name, tmpl.nodes.len()),
                                        WtButtonTone::Standard,
                                    )
                                    .on_hover_text(format!(
                                        "{} '{}'\n{}",
                                        st.load_template_hover_prefix, tmpl.name, tmpl.description
                                    ))
                                    .clicked()
                                    {
                                        load_tmpl = Some(tmpl.clone());
                                    }
                                    if wt_small_button_fixed(
                                        ui,
                                        action_btn_w,
                                        true,
                                        "X",
                                        WtButtonTone::GhostDanger,
                                    )
                                    .on_hover_text(st.delete_template_tip)
                                    .clicked()
                                    {
                                        delete_tmpl_id = Some(tmpl.id.clone());
                                    }
                                },
                            );
                        }
                    });
                }
            });
        if let Some(tmpl) = load_tmpl {
            workspace.switch_or_instantiate_template(&tmpl);
            actions.push(UiAction::SaveHudWorkspaceQuiet);
        }
        if let Some(id) = delete_tmpl_id {
            workspace.delete_user_template(&id);
            actions.push(UiAction::SaveHudWorkspaceQuiet);
        }
    }

    wt_group_header(ui, st.grp_builtin_templates, 16.0);
    let factory_templates = builtin_templates();
    egui::Frame::new()
        .fill(Color32::TRANSPARENT)
        .inner_margin(egui::Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(col_gap, 6.0);
            for pair in factory_templates.chunks(2) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = col_gap;
                    for tmpl in pair {
                        let (t_name, t_desc) = lang
                            .template_meta(&tmpl.id)
                            .unwrap_or((tmpl.name.as_str(), tmpl.description.as_str()));
                        ui.allocate_ui_with_layout(
                            Vec2::new(col_w, 24.0),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                if wt_small_button_fixed(
                                    ui,
                                    main_btn_w,
                                    true,
                                    t_name,
                                    WtButtonTone::Standard,
                                )
                                .on_hover_text(t_desc)
                                .clicked()
                                {
                                    workspace.switch_or_instantiate_template(tmpl);
                                    actions.push(UiAction::SaveHudWorkspaceQuiet);
                                }
                                if wt_small_button_fixed(
                                    ui,
                                    action_btn_w,
                                    true,
                                    "+",
                                    WtButtonTone::Standard,
                                )
                                .on_hover_text(st.duplicate_template_tip)
                                .clicked()
                                {
                                    workspace.apply_template_as_new_profile(tmpl);
                                    actions.push(UiAction::SaveHudWorkspaceQuiet);
                                }
                            },
                        );
                    }
                });
            }
        });
}

fn render_battle_audio_tab(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    config: &mut ClientConfig,
    lang: UiLanguage,
    actions: &mut Vec<UiAction>,
) {
    let st = &lang.text().settings;
    wt_group_header(ui, st.grp_battle_capture, 0.0);

    wt_flat_row(
        ui,
        st.kill_feed_language,
        Some(st.kill_feed_language_tip),
        180.0,
        |ui| {
            let opts = [
                (GameLocale::En, st.kill_feed_en, false),
                (GameLocale::Ru, st.kill_feed_ru, false),
            ];
            wt_segmented_control(ui, &mut config.war_thunder.locale, &opts);
        },
    );

    wt_flat_row(
        ui,
        st.share_self_telemetry,
        Some(st.share_self_telemetry_tip),
        50.0,
        |ui| {
            wt_toggle_switch(ui, &mut config.squadron.share_self_telemetry);
        },
    );

    wt_flat_row(
        ui,
        st.share_local_wt_identity,
        Some(st.share_local_wt_identity_tip),
        50.0,
        |ui| {
            wt_toggle_switch(ui, &mut config.squadron.share_local_wt_identity);
        },
    );

    wt_flat_row(
        ui,
        st.auto_capture_tab,
        Some(st.auto_capture_tab_tip),
        50.0,
        |ui| {
            wt_toggle_switch(ui, &mut config.capture.auto_capture_tab);
        },
    );

    // Always render Tab hold delay (dimmed when auto-capture is OFF) -> zero vertical jump.
    wt_flat_row_enabled(
        ui,
        config.capture.auto_capture_tab,
        st.tab_hold_delay,
        Some(st.tab_hold_delay_tip),
        236.0,
        |ui| {
            let w = ui.available_width();
            #[allow(clippy::cast_precision_loss)]
            let mut ms_f = config.capture.tab_hold_ms as f32;
            let lbl = format!(
                "{} {}",
                config.capture.tab_hold_ms,
                lang.text().hotkeys.ms_unit
            );
            if wt_slider_f32(ui, &mut ms_f, 100.0..=1_500.0, Some(20.0), &lbl, w).changed() {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                {
                    config.capture.tab_hold_ms = ms_f.round() as u64;
                }
            }
        },
    );

    #[cfg(target_os = "linux")]
    {
        let evdev_tip = if snap.evdev_active {
            st.wayland_evdev_active_tip
        } else {
            st.wayland_evdev_inactive_tip
        };
        wt_flat_row(ui, st.wayland_evdev, Some(evdev_tip), 175.0, |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            wt_toggle_switch(ui, &mut config.capture.wayland_evdev_tab);
            let restart_needed = config.capture.wayland_evdev_tab != snap.evdev_active;
            let (txt, col) = if restart_needed {
                let lbl = if lang == UiLanguage::Ru {
                    "перезапуск"
                } else {
                    "restart"
                };
                (lbl, COLOR_WARN)
            } else if snap.evdev_active {
                (st.active_lower, COLOR_OK)
            } else {
                (st.inactive_lower, COLOR_WARN)
            };
            ui.label(rt_mono(txt, 10.5, col));
        });
    }

    wt_group_header(ui, st.grp_tactical_audio, 16.0);

    wt_flat_row(
        ui,
        st.audio_alerts,
        Some(st.audio_alerts_tip),
        180.0,
        |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            wt_toggle_switch(ui, &mut config.audio.enabled);
            let (lbl, tone) = if snap.audio_muted {
                (st.unmute, WtButtonTone::DangerCrimson)
            } else {
                (st.mute, WtButtonTone::Standard)
            };
            // Fixed width across Mute/Unmute and disabled when audio is OFF -> zero shift/clutter.
            let mute_w = wt_measure_small_button_width(ui, &[st.mute, st.unmute], 68.0);
            if wt_small_button_fixed(ui, mute_w, config.audio.enabled, lbl, tone).clicked() {
                actions.push(UiAction::ToggleAudioMute);
            }
        },
    );

    // Always render Volume & Triggers (dimmed when audio is OFF) -> zero vertical jump.
    wt_flat_row_enabled(ui, config.audio.enabled, st.volume, None, 236.0, |ui| {
        let w = ui.available_width();
        let lbl = format!("{:.0}%", config.audio.volume * 100.0);
        wt_slider_f32(ui, &mut config.audio.volume, 0.0..=1.0, Some(0.05), &lbl, w);
    });
    wt_flat_row_wrapped(ui, config.audio.enabled, st.triggers, None, 330.0, |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        wt_toggle_chip(ui, &mut config.audio.alert_commander_ping, st.trigger_ping);
        wt_toggle_chip(ui, &mut config.audio.alert_action, st.trigger_action);
        wt_toggle_chip(ui, &mut config.audio.alert_critical, st.trigger_critical);
    });
}

fn render_display_startup_tab(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    config: &mut ClientConfig,
    lang: UiLanguage,
    actions: &mut Vec<UiAction>,
    interactive_rects: &mut Vec<Rect>,
) {
    let st = &lang.text().settings;
    let cmn = &lang.text().common;
    wt_group_header(ui, st.grp_display, 0.0);

    let selected_label = if config.overlay.monitor.trim().is_empty() {
        st.auto_follow_wt.to_owned()
    } else {
        snap.available_monitors
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(config.overlay.monitor.trim()))
            .map_or_else(|| config.overlay.monitor.clone(), |m| m.label.clone())
    };
    let mut monitor_options: Vec<(String, String)> =
        Vec::with_capacity(snap.available_monitors.len() + 1);
    monitor_options.push((String::new(), st.auto_follow_wt.to_owned()));
    for mon in &snap.available_monitors {
        monitor_options.push((mon.name.clone(), mon.label.clone()));
    }

    wt_flat_row(
        ui,
        st.target_screen,
        Some(st.target_screen_tip),
        236.0,
        |ui| {
            let w = ui.available_width();
            let (_changed, popup_rect) = wt_dropdown(
                ui,
                "target_monitor_dropdown",
                &selected_label,
                w,
                &mut config.overlay.monitor,
                &monitor_options,
            );
            if let Some(pr) = popup_rect {
                interactive_rects.push(pr);
            }
        },
    );

    let active_txt = snap.active_monitor_name.as_deref().unwrap_or(cmn.default);
    let wt_txt = snap.wt_monitor_name.as_deref().unwrap_or(cmn.none);
    wt_flat_row(ui, st.detected_screens, None, 280.0, |ui| {
        ui.add(
            egui::Label::new(rt_mono(
                format!("{}: {active_txt}  ·  WT: {wt_txt}", st.overlay_label),
                11.0,
                COLOR_MUTED,
            ))
            .truncate(),
        );
    });

    wt_flat_row(
        ui,
        st.display_mode,
        Some(st.display_mode_tip),
        210.0,
        |ui| {
            let prev_mode = config.overlay.display_mode;
            let opts = [
                (DisplayMode::Overlay, st.mode_overlay, false),
                (DisplayMode::Windowed, st.mode_windowed, false),
            ];
            wt_segmented_control(ui, &mut config.overlay.display_mode, &opts);
            if config.overlay.display_mode != prev_mode {
                // Reset any legacy explicit `overlay.backend` override so `display_mode` takes effect.
                config.overlay.backend = overlay_core::config::OverlayBackend::Auto;
            }
        },
    );

    let is_overlay_mode = config.overlay.display_mode == DisplayMode::Overlay;
    wt_flat_row_enabled(
        ui,
        is_overlay_mode,
        st.hide_unfocused,
        Some(st.hide_unfocused_tip),
        50.0,
        |ui| {
            wt_toggle_switch(ui, &mut config.overlay.hide_when_unfocused);
        },
    );

    // Windowed-mode companion defaults live cleanly under Display instead of cluttering HUD & Layout.
    let is_windowed_mode = config.overlay.display_mode == DisplayMode::Windowed;
    wt_flat_row_enabled(
        ui,
        is_windowed_mode,
        st.legacy_opacity,
        Some(st.legacy_opacity_tip),
        236.0,
        |ui| {
            let w = ui.available_width();
            let lbl = format!("{:.0}%", config.overlay.opacity * 100.0);
            wt_slider_f32(
                ui,
                &mut config.overlay.opacity,
                0.0..=0.95,
                Some(0.01),
                &lbl,
                w,
            );
        },
    );

    wt_group_header(ui, st.grp_startup, 16.0);

    wt_flat_row(
        ui,
        st.launch_with_wt,
        Some(st.launch_with_wt_tip),
        50.0,
        |ui| {
            let mut auto_launch = config.startup.auto_launch_with_game;
            if wt_toggle_switch(ui, &mut auto_launch).changed() {
                actions.push(UiAction::SetAutoLaunchWithGame(auto_launch));
            }
        },
    );

    // Always render Close with WT (dimmed when Launch with WT is OFF) -> zero vertical jump.
    wt_flat_row_enabled(
        ui,
        config.startup.auto_launch_with_game,
        st.close_with_wt,
        Some(st.close_with_wt_tip),
        50.0,
        |ui| {
            wt_toggle_switch(ui, &mut config.startup.auto_close_with_game);
        },
    );

    wt_flat_row_wrapped(
        ui,
        true,
        st.watcher_status,
        Some(st.watcher_status_tip),
        320.0,
        |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if snap.watcher_active
                && !config.startup.auto_launch_with_game
                && wt_small_button(ui, st.stop_btn, WtButtonTone::GhostDanger).clicked()
            {
                actions.push(UiAction::StopBackgroundWatcher);
            }
            let watcher_txt = if snap.watcher_active {
                st.running
            } else {
                st.stopped
            };
            let watcher_col = if snap.watcher_active {
                COLOR_OK
            } else {
                COLOR_MUTED
            };
            ui.label(rt_mono(watcher_txt, 11.0, watcher_col));
            ui.label(rt_ui("·", 11.0, COLOR_DIM));
            ui.label(rt_mono(
                format!(
                    "{}: {}",
                    st.autostart_prefix,
                    snap.autostart_status.label(lang)
                ),
                11.0,
                if snap.autostart_registered {
                    COLOR_OK
                } else {
                    COLOR_MUTED
                },
            ));
        },
    );
}

fn render_first_run_privacy_card(
    ui: &mut egui::Ui,
    config: &mut ClientConfig,
    lang: UiLanguage,
    state: &mut EditModeState,
    actions: &mut Vec<UiAction>,
) {
    if !state.first_run_initialized {
        state.first_run_update_policy = config.effective_update_policy();
        state.first_run_crash_mode = config.privacy.crash_reporting;
        state.first_run_initialized = true;
    }
    let st = &lang.text().settings;
    egui::Frame::new()
        .fill(BG_WELL)
        .stroke(Stroke::new(1.0_f32, with_alpha(COLOR_UI_ACCENT, 0.55)))
        .corner_radius(CornerRadius::same(2))
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(rt_accent(st.privacy_notice_title, 12.0, COLOR_UI_ACCENT));
            ui.add_space(4.0);
            ui.add(egui::Label::new(rt_ui(st.privacy_notice_body, 11.0, COLOR_TEXT)).wrap());
            ui.add_space(6.0);

            wt_flat_row(
                ui,
                st.update_policy_label,
                Some(st.privacy_notice_github_note),
                270.0,
                |ui| {
                    let opts = [
                        (UpdatePolicy::AutoInstall, st.update_policy_auto, false),
                        (UpdatePolicy::NotifyOnly, st.update_policy_notify, false),
                        (UpdatePolicy::ManualOnly, st.update_policy_manual, false),
                    ];
                    wt_segmented_control(ui, &mut state.first_run_update_policy, &opts);
                },
            );

            wt_flat_row(
                ui,
                st.crash_reporting_label,
                Some(st.crash_reporting_tip),
                270.0,
                |ui| {
                    let opts = [
                        (CrashReportMode::Off, st.crash_mode_off, false),
                        (CrashReportMode::Ask, st.crash_mode_ask, false),
                        (CrashReportMode::Auto, st.crash_mode_auto, false),
                    ];
                    wt_segmented_control(ui, &mut state.first_run_crash_mode, &opts);
                },
            );

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if wt_small_button(ui, st.privacy_notice_accept_btn, WtButtonTone::PrimaryBlue)
                    .clicked()
                {
                    config.privacy.notice_version = CURRENT_PRIVACY_NOTICE_VERSION;
                    config.privacy.crash_reporting = state.first_run_crash_mode;
                    config.set_update_policy(state.first_run_update_policy);
                    actions.push(UiAction::AcceptPrivacyNotice {
                        update_policy: state.first_run_update_policy,
                        crash_mode: state.first_run_crash_mode,
                    });
                }
            });
        });
}

fn render_pending_crash_review_card(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    config: &ClientConfig,
    pending: &overlay_core::crash::PendingCrashItem,
    lang: UiLanguage,
    actions: &mut Vec<UiAction>,
) {
    let st = &lang.text().settings;
    let has_server = config.server_url().is_some();
    let busy = snap.crash_upload_in_progress;
    let json_preview =
        serde_json::to_string_pretty(&pending.report).unwrap_or_else(|_| "{}".to_owned());

    egui::Frame::new()
        .fill(BG_WELL)
        .stroke(Stroke::new(1.0_f32, with_alpha(COLOR_WARN, 0.55)))
        .corner_radius(CornerRadius::same(2))
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(rt_ui(st.pending_crash_title, 12.0, COLOR_WARN));
            ui.add_space(4.0);
            ui.add(egui::Label::new(rt_ui(st.pending_crash_body, 11.0, COLOR_TEXT)).wrap());
            if !has_server {
                ui.add_space(3.0);
                ui.add(
                    egui::Label::new(rt_ui(st.pending_crash_no_server, 10.5, COLOR_MUTED)).wrap(),
                );
            }
            ui.add_space(5.0);
            egui::ScrollArea::vertical()
                .id_salt("pending_crash_json_preview")
                .max_height(110.0)
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(rt_mono(&json_preview, 10.0, COLOR_TEXT_BRIGHT)).wrap(),
                    );
                });
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if has_server {
                    if wt_small_button_enabled(
                        ui,
                        !busy,
                        st.pending_crash_send_once,
                        WtButtonTone::PrimaryBlue,
                    )
                    .clicked()
                    {
                        actions.push(UiAction::SendPendingCrash { enable_auto: false });
                    }
                    if wt_small_button_enabled(
                        ui,
                        !busy,
                        st.pending_crash_always_auto,
                        WtButtonTone::Standard,
                    )
                    .clicked()
                    {
                        actions.push(UiAction::SendPendingCrash { enable_auto: true });
                    }
                }
                if wt_small_button(ui, st.pending_crash_copy_github, WtButtonTone::Standard)
                    .clicked()
                {
                    actions.push(UiAction::CopyPendingCrash);
                }
                if wt_small_button_enabled(
                    ui,
                    !busy,
                    st.pending_crash_delete,
                    WtButtonTone::GhostDanger,
                )
                .clicked()
                {
                    actions.push(UiAction::DismissPendingCrash);
                }
            });
        });
}

fn render_updates_tab(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    config: &mut ClientConfig,
    lang: UiLanguage,
    state: &mut EditModeState,
    actions: &mut Vec<UiAction>,
) {
    let st = &lang.text().settings;
    wt_group_header(ui, st.grp_client_build, 0.0);

    let busy = snap.update_check_in_progress || snap.update_apply_in_progress;
    wt_flat_row_wrapped(
        ui,
        true,
        st.installed_version,
        Some(st.installed_version_tip),
        320.0,
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if wt_small_button(ui, st.releases_btn, WtButtonTone::Standard).clicked() {
                actions.push(UiAction::OpenReleasesPage);
            }
            if wt_small_button_enabled(ui, !busy, st.check_btn, WtButtonTone::Standard).clicked() {
                actions.push(UiAction::CheckForUpdates);
            }
            ui.label(rt_mono(
                format!("v{} ({})", env!("CARGO_PKG_VERSION"), current_target_key()),
                11.0,
                COLOR_TEXT_BRIGHT,
            ));
        },
    );

    let (state_col, state_txt) = if snap.update_apply_in_progress {
        (COLOR_WARN, st.state_downloading.to_owned())
    } else if snap.update_check_in_progress {
        (COLOR_LABEL, st.state_checking.to_owned())
    } else if let Some(ver) = &snap.available_update_version {
        if snap.update_required {
            (
                COLOR_DANGER,
                format!(
                    "{} v{ver} {}",
                    st.state_required_prefix, st.state_ready_suffix
                ),
            )
        } else if snap.in_battle {
            (
                COLOR_WARN,
                format!("v{ver} {}", st.state_ready_hangar_suffix),
            )
        } else {
            (COLOR_OK, format!("v{ver} {}", st.state_ready_suffix))
        }
    } else {
        (COLOR_OK, st.state_up_to_date.to_owned())
    };
    wt_flat_row_wrapped(ui, true, st.status_label, None, 370.0, |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if let Some(ver) = &snap.available_update_version {
            if snap.manual_update_required {
                if wt_small_button(ui, st.open_releases_page, WtButtonTone::PrimaryBlue)
                    .on_hover_text(st.manual_update_note)
                    .clicked()
                {
                    actions.push(UiAction::OpenReleasesPage);
                }
            } else if snap.in_battle {
                let lbl = format!("{} v{ver}", st.force_update_in_battle);
                if wt_small_button_enabled(ui, !busy, &lbl, WtButtonTone::DangerCrimson)
                    .on_hover_text(st.force_update_in_battle_tip)
                    .clicked()
                {
                    actions.push(UiAction::ApplyUpdate {
                        force_in_battle: true,
                    });
                }
            } else {
                let lbl = format!("{} v{ver}", st.install_prefix);
                if wt_small_button_enabled(ui, !busy, &lbl, WtButtonTone::PrimaryBlue).clicked() {
                    actions.push(UiAction::ApplyUpdate {
                        force_in_battle: false,
                    });
                }
            }
        }
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        ui.label(rt_mono(
            lang.format_elapsed_since(now_ms, snap.last_update_check_ms),
            10.5,
            COLOR_DIM,
        ));
        ui.label(rt_ui(&state_txt, 12.0, state_col));
    });

    if let Some(notes) = &snap.available_update_notes
        && !notes.trim().is_empty()
    {
        ui.add_space(6.0);
        egui::Frame::new()
            .fill(BG_WELL)
            .stroke(Stroke::new(1.0_f32, BORDER_WELL_SUBTLE))
            .corner_radius(CornerRadius::same(2))
            .inner_margin(egui::Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.add(egui::Label::new(rt_ui(notes.trim(), 11.5, COLOR_TEXT)).wrap());
            });
    }

    wt_group_header(ui, st.grp_auto_update_policy, 14.0);

    if snap.updater_disabled_by_env {
        ui.add(egui::Label::new(rt_ui(st.updater_disabled_env_note, 11.0, COLOR_WARN)).wrap());
        ui.add_space(4.0);
    }

    let mut policy = config.effective_update_policy();
    wt_flat_row(
        ui,
        st.update_policy_label,
        Some(st.update_policy_tip),
        270.0,
        |ui| {
            let opts = [
                (UpdatePolicy::AutoInstall, st.update_policy_auto, false),
                (UpdatePolicy::NotifyOnly, st.update_policy_notify, false),
                (UpdatePolicy::ManualOnly, st.update_policy_manual, false),
            ];
            if wt_segmented_control(ui, &mut policy, &opts) {
                config.set_update_policy(policy);
            }
        },
    );

    wt_flat_row_enabled(
        ui,
        policy.allows_background_checks() && !snap.updater_disabled_by_env,
        st.check_interval,
        None,
        210.0,
        |ui| {
            let opts = [
                (15_u64, st.interval_15m, false),
                (30, st.interval_30m, false),
                (60, st.interval_1h, false),
                (360, st.interval_6h, false),
            ];
            wt_segmented_control(ui, &mut config.updater.check_interval_minutes, &opts);
        },
    );

    ui.add_space(6.0);
    ui.label(rt_mono(
        format!("{} · Ed25519 + SHA-256", config.updater.github_repo),
        10.5,
        COLOR_DIM,
    ));

    wt_group_header(ui, st.grp_privacy_diagnostics, 16.0);

    wt_flat_row(
        ui,
        st.crash_reporting_label,
        Some(st.crash_reporting_tip),
        270.0,
        |ui| {
            let opts = [
                (CrashReportMode::Off, st.crash_mode_off, false),
                (CrashReportMode::Ask, st.crash_mode_ask, false),
                (CrashReportMode::Auto, st.crash_mode_auto, false),
            ];
            wt_segmented_control(ui, &mut config.privacy.crash_reporting, &opts);
        },
    );

    wt_flat_row(
        ui,
        st.device_label,
        Some(st.device_label_tip),
        240.0,
        |ui| {
            let w = ui.available_width();
            let _ = wt_text_input(
                ui,
                &mut config.privacy.device_label,
                st.device_label_placeholder,
                w,
            );
        },
    );

    wt_flat_row_wrapped(
        ui,
        true,
        st.clear_local_diag_btn,
        Some(st.clear_local_diag_tip),
        320.0,
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if wt_small_button(ui, st.clear_local_diag_btn, WtButtonTone::Standard).clicked() {
                actions.push(UiAction::ClearLocalDiagnostics);
            }
            if snap.last_sent_crash.is_some() {
                let lbl = if state.show_last_sent_crash_json {
                    st.hide_crash_json
                } else {
                    st.view_last_sent_crash
                };
                if wt_small_button(ui, lbl, WtButtonTone::Standard).clicked() {
                    state.show_last_sent_crash_json = !state.show_last_sent_crash_json;
                }
            }
        },
    );

    if state.show_last_sent_crash_json
        && let Some(sent) = snap.last_sent_crash.as_ref()
    {
        let pretty = serde_json::to_string_pretty(sent).unwrap_or_else(|_| "{}".to_owned());
        egui::Frame::new()
            .fill(BG_WELL)
            .stroke(Stroke::new(1.0_f32, BORDER_WELL_SUBTLE))
            .corner_radius(CornerRadius::same(2))
            .inner_margin(egui::Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                egui::ScrollArea::vertical()
                    .id_salt("last_sent_crash_json_view")
                    .max_height(110.0)
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(rt_mono(&pretty, 10.0, COLOR_TEXT)).wrap());
                    });
            });
    }

    if config.server_url().is_some() && config.session_token().is_some() {
        wt_flat_row(
            ui,
            st.delete_server_data_btn,
            Some(st.delete_server_data_tip),
            240.0,
            |ui| {
                let lbl = if state.confirm_delete_server_data {
                    st.delete_server_data_confirm
                } else {
                    st.delete_server_data_btn
                };
                if wt_small_button_enabled(
                    ui,
                    !snap.auth_in_progress,
                    lbl,
                    WtButtonTone::GhostDanger,
                )
                .clicked()
                {
                    if state.confirm_delete_server_data {
                        state.confirm_delete_server_data = false;
                        actions.push(UiAction::DeleteServerData);
                    } else {
                        state.confirm_delete_server_data = true;
                    }
                }
            },
        );
    } else {
        state.confirm_delete_server_data = false;
    }
}
