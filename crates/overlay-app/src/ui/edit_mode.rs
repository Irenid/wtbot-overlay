//! Compact game-native Settings modal (`640 × 448`, CS2 / NVIDIA Overlay / Battlefield DNA)
//! and collapsible bottom HUD Layout Editor dock:
//! - Neutral carbon/graphite surfaces (`#101113` / `#141618`), sharp `2px` corners, zero nested cards
//! - Dense single-line tabular rows separated by `1px` hairlines; explanations strictly on hover
//! - Sharp machined `2px` toggles, precision vertical-handle fader sliders, flat segmented strips
//! - Header-only dragging (double-click re-centers), quiet auto-save, popup hit-rect forwarding.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use egui::{Color32, CornerRadius, Pos2, Rect, Sense, Stroke, Vec2};
use overlay_core::config::{ClientConfig, DEFAULT_SERVER_URL, DisplayMode, GameLocale};
use overlay_core::permissions::Capability;
use overlay_core::protocol::{CommanderActionKind, ScoutState};
use overlay_core::state::{AppSnapshot, ConnectionState};
use overlay_core::wt8111::HudVehiclePreset;
use overlay_net::updater::current_target_key;

use super::theme::{
    BG_FOOTER, BG_LAYOUT_DOCK, BG_MODAL_CANVAS, BG_MODAL_HEADER, BG_SIDEBAR, BG_WELL,
    BORDER_MODAL_RIM, BORDER_RULE, BORDER_WELL_SUBTLE, COLOR_DANGER, COLOR_DIM, COLOR_GOLD,
    COLOR_LABEL, COLOR_MUTED, COLOR_OK, COLOR_TEXT, COLOR_TEXT_BRIGHT, COLOR_WARN,
    MODAL_BODY_ALPHA, font_ui, rgba_const, rt_accent, rt_mono, rt_ui, with_alpha,
};
use super::wt_widgets::{
    WtButtonTone, soft_shadow_shape_rounded, wt_close_button, wt_dotted_row, wt_dropdown,
    wt_flat_row, wt_group_header, wt_nav_tab, wt_segmented_control, wt_slider_f32, wt_small_button,
    wt_small_button_enabled, wt_text_input, wt_toggle_chip, wt_toggle_switch,
};

/// Active section inside the `Alt+O` Options modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SettingsTab {
    #[default]
    Overview,
    HudLayout,
    BattleAudio,
    DisplayStartup,
    Updates,
}

/// Persistent transient UI state for the Settings modal & HUD Layout Editor.
#[derive(Debug)]
pub(crate) struct EditModeState {
    pub(crate) modal_pos: Option<Pos2>,
    pub(crate) dock_pos: Option<Pos2>,
    pub(crate) draft_ui_scale: Option<f32>,
    pub(crate) copied_link_at: Option<Instant>,
    pub(crate) copied_wt_at: Option<Instant>,
    pub(crate) last_saved_at: Option<Instant>,
    pub(crate) snap_to_grid: bool,
}

impl Default for EditModeState {
    fn default() -> Self {
        Self {
            modal_pos: None,
            dock_pos: None,
            draft_ui_scale: None,
            copied_link_at: None,
            copied_wt_at: None,
            last_saved_at: None,
            snap_to_grid: true,
        }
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
    StartDiscordOAuth {
        server_url: String,
    },
    StartLinkCode {
        server_url: String,
    },
    CancelAuth,
    Logout,
    StartWtVerify,
    ManualTabCapture {
        force_refresh: bool,
    },
    CommanderAction {
        action: CommanderActionKind,
        sector: Option<String>,
        note: Option<String>,
    },
    JumpReplay {
        session_id: String,
        timestamp_sec: Option<u32>,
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
    SelectEditLayoutPreset(Option<HudVehiclePreset>),
    ClearVehicleLayoutPreset(HudVehiclePreset),
    ToggleAudioMute,
    ToggleOverlayVisibility,
    ToggleEditMode,
    SetAutoLaunchWithGame(bool),
    StopBackgroundWatcher,
    ResetRoom,
    SaveConfig,
    SaveConfigQuiet,
    ResetLayout,
    CheckForUpdates,
    ApplyUpdate,
    OpenReleasesPage,
    CloseEditMode,
    ExitOverlay,
}

fn format_elapsed_since(ms: Option<u64>) -> String {
    let Some(ts) = ms else {
        return "Never".to_owned();
    };
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    if now_ms <= ts {
        return "Just now".to_owned();
    }
    let secs = (now_ms - ts) / 1_000;
    if secs < 45 {
        "Just now".to_owned()
    } else if secs < 3_600 {
        format!("{}m ago", secs / 60)
    } else {
        format!("{}h ago", secs / 3_600)
    }
}

fn recently_copied(at: Option<Instant>, ctx: &egui::Context) -> bool {
    if let Some(t) = at {
        let elapsed = t.elapsed();
        if elapsed < Duration::from_millis(1_500) {
            ctx.request_repaint_after(Duration::from_millis(1_500).saturating_sub(elapsed));
            return true;
        }
    }
    false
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

/// Renders one quiet compact status line in the bottom of the left rail.
fn paint_sidebar_status_row(ui: &mut egui::Ui, dot_color: Color32, text: &str) {
    let avail_w = ui.available_width().max(80.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, 16.0), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter();
    painter.rect_filled(
        Rect::from_center_size(
            Pos2::new(rect.min.x + 3.0, rect.center().y),
            Vec2::splat(4.0),
        ),
        CornerRadius::ZERO,
        dot_color,
    );
    let galley = painter.layout_no_wrap(text.to_owned(), font_ui(11.0), COLOR_MUTED);
    let clip = Rect::from_min_max(Pos2::new(rect.min.x + 10.0, rect.min.y), rect.max);
    painter.with_clip_rect(clip).galley(
        Pos2::new(rect.min.x + 10.0, rect.center().y - galley.size().y * 0.5),
        galley,
        COLOR_MUTED,
    );
}

/// Renders either the compact `640 × 448` Settings modal (`layout_editor == false`) or the
/// bottom HUD Layout Editor bar (`layout_editor == true && allow_layout_editor`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_edit_mode(
    ctx: &egui::Context,
    snap: &AppSnapshot,
    config: &mut ClientConfig,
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
        render_layout_editor_dock(
            ctx,
            snap,
            config,
            layout_editor,
            state,
            actions,
            &mut output,
        );
        return output;
    }

    let screen = ctx.screen_rect();
    let max_w = (screen.width() - 24.0).max(460.0);
    let max_h = (screen.height() - 32.0).max(320.0);
    let modal_w = (screen.width() - 64.0).clamp(560.0_f32.min(max_w), 640.0_f32.min(max_w));
    let modal_h = (screen.height() - 72.0).clamp(420.0_f32.min(max_h), 516.0_f32.min(max_h));
    let sidebar_w = 136.0_f32;
    let hdr_h = 36.0_f32;
    let foot_h = 34.0_f32;
    let body_h = (modal_h - hdr_h - foot_h).max(200.0);
    let modal_size = Vec2::new(modal_w, modal_h);

    let centered_pos = Pos2::new(
        screen.min.x + ((screen.width() - modal_w) * 0.5).max(12.0),
        screen.min.y + ((screen.height() - modal_h) * 0.45).max(16.0),
    );
    let current_pos =
        clamp_floating_pos(state.modal_pos.unwrap_or(centered_pos), modal_size, screen);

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

            let mut hdr_rect = Rect::NOTHING;
            let mut side_rect = Rect::NOTHING;
            let mut canvas_rect = Rect::NOTHING;
            let mut foot_rect = Rect::NOTHING;

            let modal_resp = egui::Frame::new()
                .fill(Color32::TRANSPARENT)
                .inner_margin(egui::Margin::same(0))
                .show(ui, |ui| {
                    ui.set_min_size(modal_size);
                    ui.set_max_size(modal_size);
                    ui.spacing_mut().item_spacing = Vec2::ZERO;

                    // ── Top Header Bar (draggable; double-click re-centers) ──
                    let hdr_resp = egui::Frame::new()
                        .fill(Color32::TRANSPARENT)
                        .inner_margin(egui::Margin::symmetric(12, 6))
                        .show(ui, |ui| {
                            ui.set_min_size(Vec2::new(modal_w - 24.0, hdr_h - 12.0));
                            ui.set_max_size(Vec2::new(modal_w - 24.0, hdr_h - 12.0));
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                ui.label(rt_accent("WTBot Overlay", 13.0, COLOR_TEXT_BRIGHT));
                                ui.label(rt_ui("/", 12.0, COLOR_DIM));
                                ui.label(rt_ui("Settings", 12.5, COLOR_MUTED));
                                ui.label(rt_mono(
                                    format!("v{}", env!("CARGO_PKG_VERSION")),
                                    10.5,
                                    COLOR_DIM,
                                ));

                                let right_reserve = if allow_layout_editor { 126.0 } else { 30.0 };
                                let drag_w = (ui.available_width() - right_reserve).max(16.0);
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
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        if wt_close_button(ui)
                                            .on_hover_text("Save & close (Esc)")
                                            .clicked()
                                        {
                                            actions.push(UiAction::CloseEditMode);
                                        }
                                        if allow_layout_editor
                                            && wt_small_button(
                                                ui,
                                                "HUD Layout",
                                                WtButtonTone::Standard,
                                            )
                                            .on_hover_text(
                                                "Reposition HUD panels directly on screen",
                                            )
                                            .clicked()
                                        {
                                            *layout_editor = true;
                                        }
                                    },
                                );
                            });
                        });
                    hdr_rect = hdr_resp.response.rect;

                    // ── Middle Split: Left Rail + Flat Tabular Settings Pane ──
                    let content_w = (modal_w - sidebar_w).max(300.0);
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
                        let s_resp = ui.allocate_ui_with_layout(
                            Vec2::new(sidebar_w, body_h),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_min_size(Vec2::new(sidebar_w, body_h));
                                ui.set_max_size(Vec2::new(sidebar_w, body_h));
                                ui.spacing_mut().item_spacing.y = 0.0;

                                ui.add_space(6.0);
                                if wt_nav_tab(
                                    ui,
                                    *active_tab == SettingsTab::Overview,
                                    "Account",
                                    None,
                                ) {
                                    *active_tab = SettingsTab::Overview;
                                }
                                if wt_nav_tab(
                                    ui,
                                    *active_tab == SettingsTab::HudLayout,
                                    "HUD & Layout",
                                    None,
                                ) {
                                    *active_tab = SettingsTab::HudLayout;
                                }
                                if wt_nav_tab(
                                    ui,
                                    *active_tab == SettingsTab::BattleAudio,
                                    "Battle & Audio",
                                    None,
                                ) {
                                    *active_tab = SettingsTab::BattleAudio;
                                }
                                if wt_nav_tab(
                                    ui,
                                    *active_tab == SettingsTab::DisplayStartup,
                                    "Display",
                                    None,
                                ) {
                                    *active_tab = SettingsTab::DisplayStartup;
                                }
                                if wt_nav_tab(
                                    ui,
                                    *active_tab == SettingsTab::Updates,
                                    "Updates",
                                    update_badge,
                                ) {
                                    *active_tab = SettingsTab::Updates;
                                }

                                // Pinned bottom: quiet live status + Quit button
                                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                                    let st_frame = egui::Frame::new()
                                        .fill(Color32::TRANSPARENT)
                                        .inner_margin(egui::Margin::symmetric(12, 8))
                                        .show(ui, |ui| {
                                            ui.set_min_width(sidebar_w - 24.0);
                                            ui.spacing_mut().item_spacing.y = 4.0;

                                            if wt_small_button(
                                                ui,
                                                "Quit Overlay",
                                                WtButtonTone::GhostDanger,
                                            )
                                            .on_hover_text("Save config and exit")
                                            .clicked()
                                            {
                                                actions.push(UiAction::ExitOverlay);
                                            }

                                            ui.add_space(2.0);
                                            let mon_txt = snap
                                                .active_monitor_name
                                                .as_deref()
                                                .unwrap_or("Auto");
                                            paint_sidebar_status_row(ui, COLOR_DIM, mon_txt);

                                            let (srv_col, srv_txt) = match &snap.connection {
                                                ConnectionState::Connected => (
                                                    COLOR_OK,
                                                    snap.member.as_ref().map_or_else(
                                                        || "Online".to_owned(),
                                                        |m| format!("[{}]", m.clan_tag),
                                                    ),
                                                ),
                                                ConnectionState::Connecting => {
                                                    (COLOR_WARN, "Connecting".to_owned())
                                                }
                                                ConnectionState::Revoked { .. } => {
                                                    (COLOR_DANGER, "Revoked".to_owned())
                                                }
                                                ConnectionState::Disconnected => {
                                                    (COLOR_DIM, "Local HUD".to_owned())
                                                }
                                            };
                                            paint_sidebar_status_row(ui, srv_col, &srv_txt);

                                            let (wt_col, wt_txt) = if snap.in_battle {
                                                (COLOR_OK, "WT · Battle")
                                            } else if snap.wt_connected {
                                                (COLOR_OK, "WT · Hangar")
                                            } else {
                                                (COLOR_WARN, "WT · Waiting")
                                            };
                                            paint_sidebar_status_row(ui, wt_col, wt_txt);
                                        });
                                    let sr_line = st_frame.response.rect;
                                    ui.painter().line_segment(
                                        [
                                            Pos2::new(sr_line.min.x + 10.0, sr_line.min.y),
                                            Pos2::new(sr_line.max.x - 10.0, sr_line.min.y),
                                        ],
                                        Stroke::new(1.0_f32, BORDER_RULE),
                                    );
                                    let font_txt = if snap.wt_fonts_loaded {
                                        "War Thunder TTF"
                                    } else {
                                        "System fallback"
                                    };
                                    let wt_mon =
                                        snap.wt_monitor_name.as_deref().unwrap_or("not detected");
                                    st_frame.response.on_hover_text(format!(
                                        "War Thunder display: {wt_mon}\nFonts: {font_txt}"
                                    ));
                                });
                            },
                        );
                        side_rect = s_resp.response.rect;

                        // Right Settings Pane
                        let c_resp = ui.allocate_ui_with_layout(
                            Vec2::new(content_w, body_h),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_min_size(Vec2::new(content_w, body_h));
                                ui.set_max_size(Vec2::new(content_w, body_h));
                                egui::Frame::new()
                                    .fill(Color32::TRANSPARENT)
                                    .inner_margin(egui::Margin {
                                        left: 16,
                                        right: 14,
                                        top: 10,
                                        bottom: 8,
                                    })
                                    .show(ui, |ui| {
                                        let scroll_w = (content_w - 30.0).max(240.0);
                                        let scroll_h = (body_h - 18.0).max(160.0);
                                        egui::ScrollArea::vertical()
                                            .id_salt(("settings_scroll", *active_tab as u8))
                                            .max_height(scroll_h)
                                            .auto_shrink([false, false])
                                            .show(ui, |ui| {
                                                let inner_w = (scroll_w - 4.0).max(236.0);
                                                ui.set_min_width(inner_w);
                                                ui.set_max_width(inner_w);
                                                ui.spacing_mut().item_spacing = Vec2::new(6.0, 0.0);
                                                match *active_tab {
                                                    SettingsTab::Overview => {
                                                        render_account_tab(
                                                            ctx, ui, snap, config, state, actions,
                                                        );
                                                    }
                                                    SettingsTab::HudLayout => {
                                                        render_hud_layout_tab(
                                                            ui,
                                                            snap,
                                                            config,
                                                            layout_editor,
                                                            allow_layout_editor,
                                                            state,
                                                            actions,
                                                        );
                                                    }
                                                    SettingsTab::BattleAudio => {
                                                        render_battle_audio_tab(
                                                            ui, snap, config, actions,
                                                        );
                                                    }
                                                    SettingsTab::DisplayStartup => {
                                                        render_display_startup_tab(
                                                            ui,
                                                            snap,
                                                            config,
                                                            actions,
                                                            &mut output.interactive_rects,
                                                        );
                                                    }
                                                    SettingsTab::Updates => {
                                                        render_updates_tab(
                                                            ui, snap, config, actions,
                                                        );
                                                    }
                                                }
                                                ui.add_space(4.0);
                                            });
                                    });
                            },
                        );
                        canvas_rect = c_resp.response.rect;
                    });

                    // ── Minimal Bottom Bar ──
                    let foot_resp = egui::Frame::new()
                        .fill(Color32::TRANSPARENT)
                        .inner_margin(egui::Margin::symmetric(12, 6))
                        .show(ui, |ui| {
                            let inner_w = (modal_w - 24.0).max(220.0);
                            let right_w = 126.0_f32;
                            let left_w = (inner_w - right_w - 10.0).max(100.0);
                            ui.set_min_size(Vec2::new(inner_w, foot_h - 12.0));
                            ui.set_max_size(Vec2::new(inner_w, foot_h - 12.0));
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 0.0;

                                ui.allocate_ui_with_layout(
                                    Vec2::new(left_w, 22.0),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.set_min_width(left_w);
                                        ui.set_max_width(left_w);
                                        if let Some(banner) = &snap.status_banner {
                                            let is_err = banner
                                                .to_ascii_lowercase()
                                                .contains("fail")
                                                || banner.to_ascii_lowercase().contains("error");
                                            let col =
                                                if is_err { COLOR_DANGER } else { COLOR_GOLD };
                                            ui.add(
                                                egui::Label::new(rt_ui(banner, 11.5, col))
                                                    .truncate(),
                                            );
                                        } else {
                                            ui.spacing_mut().item_spacing.x = 5.0;
                                            ui.label(rt_mono("Alt+O", 10.5, COLOR_LABEL));
                                            ui.label(rt_ui("Settings", 11.0, COLOR_DIM));
                                            ui.label(rt_ui("·", 11.0, COLOR_DIM));
                                            ui.label(rt_mono("Alt+H", 10.5, COLOR_LABEL));
                                            ui.label(rt_ui("Hide", 11.0, COLOR_DIM));
                                            ui.label(rt_ui("·", 11.0, COLOR_DIM));
                                            ui.label(rt_mono("F9", 10.5, COLOR_LABEL));
                                            ui.label(rt_ui("Capture", 11.0, COLOR_DIM));
                                        }
                                    },
                                );

                                ui.add_space(10.0);

                                ui.allocate_ui_with_layout(
                                    Vec2::new(right_w, 22.0),
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.set_min_width(right_w);
                                        ui.set_max_width(right_w);
                                        ui.spacing_mut().item_spacing.x = 8.0;
                                        if wt_small_button(ui, "Done", WtButtonTone::PrimaryBlue)
                                            .on_hover_text("Save & close (Esc)")
                                            .clicked()
                                        {
                                            actions.push(UiAction::CloseEditMode);
                                        }
                                        let saved_fresh = state
                                            .last_saved_at
                                            .is_some_and(|t| t.elapsed() < Duration::from_secs(5));
                                        if saved_fresh {
                                            ctx.request_repaint_after(Duration::from_millis(500));
                                            ui.label(rt_ui("Saved", 11.0, COLOR_OK));
                                        }
                                    },
                                );
                            });
                        });
                    foot_rect = foot_resp.response.rect;
                });

            let r = modal_resp.response.rect;
            let outer_r = CornerRadius::same(2);

            ui.painter()
                .set(shadow_slot, soft_shadow_shape_rounded(r, 0.92, outer_r));

            // Strictly non-overlapping 4-region carbon painting (zero double-alpha seams)
            let hr = Rect::from_min_max(r.min, Pos2::new(r.max.x, hdr_rect.max.y));
            let fr = Rect::from_min_max(Pos2::new(r.min.x, foot_rect.min.y), r.max);
            let sr = Rect::from_min_max(
                Pos2::new(r.min.x, hr.max.y),
                Pos2::new(side_rect.max.x, fr.min.y),
            );
            let cr = Rect::from_min_max(
                Pos2::new(sr.max.x, hr.max.y),
                Pos2::new(r.max.x.max(canvas_rect.max.x), fr.min.y),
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
                    with_alpha(BG_MODAL_HEADER, 0.97),
                ),
            );
            ui.painter().set(
                side_slot,
                egui::Shape::rect_filled(sr, CornerRadius::ZERO, with_alpha(BG_SIDEBAR, 0.97)),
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
                    with_alpha(BG_FOOTER, 0.97),
                ),
            );

            ui.painter().line_segment(
                [Pos2::new(r.min.x, hr.max.y), Pos2::new(r.max.x, hr.max.y)],
                Stroke::new(1.0_f32, BORDER_RULE),
            );
            ui.painter().line_segment(
                [Pos2::new(sr.max.x, sr.min.y), Pos2::new(sr.max.x, sr.max.y)],
                Stroke::new(1.0_f32, BORDER_RULE),
            );
            ui.painter().line_segment(
                [Pos2::new(r.min.x, fr.min.y), Pos2::new(r.max.x, fr.min.y)],
                Stroke::new(1.0_f32, BORDER_RULE),
            );
            ui.painter().rect_stroke(
                r,
                outer_r,
                Stroke::new(1.0_f32, BORDER_MODAL_RIM),
                egui::StrokeKind::Inside,
            );
        });

    output.interactive_rects.push(area.response.rect);
    output
}

/// Compact floating bottom-center HUD Layout Editor bar (`2px` carbon strip).
fn render_layout_editor_dock(
    ctx: &egui::Context,
    snap: &AppSnapshot,
    config: &mut ClientConfig,
    layout_editor: &mut bool,
    state: &mut EditModeState,
    actions: &mut Vec<UiAction>,
    output: &mut EditModeOutput,
) {
    let screen = ctx.screen_rect();

    if state.snap_to_grid {
        let guide_layer = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Background,
            egui::Id::new("hud_snap_guides"),
        ));
        let guide_st = Stroke::new(1.0_f32, rgba_const(255, 255, 255, 24));
        let cx = screen.center().x.round();
        let cy = screen.center().y.round();
        guide_layer.line_segment(
            [Pos2::new(cx, screen.min.y), Pos2::new(cx, screen.max.y)],
            guide_st,
        );
        guide_layer.line_segment(
            [Pos2::new(screen.min.x, cy), Pos2::new(screen.max.x, cy)],
            guide_st,
        );
    }

    let approx_w = 680.0_f32.min((screen.width() - 32.0).max(440.0));
    let default_pos = Pos2::new(
        screen.min.x + ((screen.width() - approx_w) * 0.5).max(16.0),
        (screen.max.y - 62.0).max(screen.min.y + 16.0),
    );
    let pos = clamp_floating_pos(
        state.dock_pos.unwrap_or(default_pos),
        Vec2::new(approx_w, 38.0),
        screen,
    );

    let area = egui::Area::new(egui::Id::new("hud_layout_editor_dock"))
        .current_pos(pos)
        .movable(false)
        .constrain(true)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            let shadow_slot = ui.painter().add(egui::Shape::Noop);
            let bg_slot = ui.painter().add(egui::Shape::Noop);

            let resp = egui::Frame::new()
                .fill(Color32::TRANSPARENT)
                .inner_margin(egui::Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 7.0;

                        let (grip_r, grip_resp) =
                            ui.allocate_exact_size(Vec2::new(10.0, 22.0), Sense::click_and_drag());
                        if grip_resp.double_clicked() {
                            state.dock_pos = None;
                        } else if grip_resp.dragged() {
                            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                            state.dock_pos = Some(clamp_floating_pos(
                                pos + grip_resp.drag_delta(),
                                Vec2::new(approx_w, 38.0),
                                screen,
                            ));
                        } else if grip_resp.hovered() {
                            ctx.set_cursor_icon(egui::CursorIcon::Grab);
                        }
                        if ui.is_rect_visible(grip_r) {
                            let dot_col = if grip_resp.hovered() || grip_resp.dragged() {
                                COLOR_TEXT_BRIGHT
                            } else {
                                COLOR_DIM
                            };
                            for col_i in 0..2 {
                                for row_i in 0..3 {
                                    #[allow(clippy::cast_precision_loss)]
                                    let c = Pos2::new(
                                        grip_r.min.x + 2.5 + col_i as f32 * 4.5,
                                        grip_r.center().y - 4.5 + row_i as f32 * 4.5,
                                    );
                                    ui.painter().rect_filled(
                                        Rect::from_center_size(c, Vec2::splat(2.0)),
                                        CornerRadius::ZERO,
                                        dot_col,
                                    );
                                }
                            }
                        }

                        ui.label(rt_accent("LAYOUT", 11.0, COLOR_MUTED));

                        let mut active_preset = snap.edit_layout_preset;
                        let preset_opts = [
                            (None, "Default", false),
                            (
                                Some(HudVehiclePreset::Air),
                                "Air",
                                config.overlay.air_preset.is_some(),
                            ),
                            (
                                Some(HudVehiclePreset::Heli),
                                "Heli",
                                config.overlay.heli_preset.is_some(),
                            ),
                            (
                                Some(HudVehiclePreset::Ground),
                                "Ground",
                                config.overlay.ground_preset.is_some(),
                            ),
                        ];
                        if wt_segmented_control(ui, &mut active_preset, &preset_opts) {
                            actions.push(UiAction::SelectEditLayoutPreset(active_preset));
                        }

                        if let Some(preset) = snap.edit_layout_preset {
                            let has_custom = match preset {
                                HudVehiclePreset::Air => config.overlay.air_preset.is_some(),
                                HudVehiclePreset::Heli => config.overlay.heli_preset.is_some(),
                                HudVehiclePreset::Ground => config.overlay.ground_preset.is_some(),
                            };
                            if has_custom
                                && wt_small_button(ui, "Revert", WtButtonTone::Standard).clicked()
                            {
                                actions.push(UiAction::ClearVehicleLayoutPreset(preset));
                            }
                        }

                        let lbl = format!("{:.0}%", config.overlay.opacity * 100.0);
                        wt_slider_f32(
                            ui,
                            &mut config.overlay.opacity,
                            0.0..=0.95,
                            Some(0.01),
                            &lbl,
                            124.0,
                        );

                        wt_toggle_chip(ui, &mut state.snap_to_grid, "Snap");

                        if wt_small_button(ui, "Reset", WtButtonTone::Standard)
                            .on_hover_text("Reset panel positions for the active preset")
                            .clicked()
                        {
                            actions.push(UiAction::ResetLayout);
                        }
                        if wt_small_button(ui, "Settings", WtButtonTone::Standard).clicked() {
                            *layout_editor = false;
                        }
                        if wt_small_button(ui, "Done", WtButtonTone::PrimaryBlue).clicked() {
                            *layout_editor = false;
                            actions.push(UiAction::CloseEditMode);
                        }
                    });
                });

            let r = resp.response.rect;
            let dock_r = CornerRadius::same(2);
            ui.painter()
                .set(shadow_slot, soft_shadow_shape_rounded(r, 0.92, dock_r));
            ui.painter().set(
                bg_slot,
                egui::Shape::rect_filled(r, dock_r, with_alpha(BG_LAYOUT_DOCK, 0.96)),
            );
            ui.painter().rect_stroke(
                r,
                dock_r,
                Stroke::new(1.0_f32, BORDER_MODAL_RIM),
                egui::StrokeKind::Inside,
            );
        });

    output.interactive_rects.push(area.response.rect);
}

fn render_account_tab(
    ctx: &egui::Context,
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    config: &mut ClientConfig,
    state: &mut EditModeState,
    actions: &mut Vec<UiAction>,
) {
    wt_group_header(ui, "Squadron Account", 0.0);

    if let Some(member) = &snap.member {
        let wt_info = member.wt_account.as_ref().map_or_else(
            || ("WT not linked".to_owned(), COLOR_WARN),
            |a| {
                if a.in_roster {
                    (format!("WT: {} (roster)", a.nick), COLOR_OK)
                } else {
                    (format!("WT: {} (not in roster)", a.nick), COLOR_WARN)
                }
            },
        );
        egui::Frame::new()
            .fill(Color32::TRANSPARENT)
            .inner_margin(egui::Margin::symmetric(4, 6))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.label(rt_accent(&member.display_name, 13.5, COLOR_TEXT_BRIGHT));
                    ui.label(rt_accent(format!("[{}]", member.clan_tag), 12.5, COLOR_OK));
                    ui.label(rt_ui("·", 12.0, COLOR_DIM));
                    ui.label(rt_ui(wt_info.0, 11.5, wt_info.1));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if wt_small_button(ui, "Logout", WtButtonTone::GhostDanger).clicked() {
                            actions.push(UiAction::Logout);
                        }
                        if wt_small_button(ui, "Verify WT", WtButtonTone::Standard).clicked() {
                            actions.push(UiAction::StartWtVerify);
                        }
                    });
                });
                if let Some(reason) = &member.access_blocked_reason {
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(rt_ui(
                            format!("Room access blocked: {reason}"),
                            11.5,
                            COLOR_DANGER,
                        ))
                        .wrap(),
                    );
                }
            });
        let r = ui.min_rect();
        ui.painter().line_segment(
            [Pos2::new(r.min.x, r.max.y), Pos2::new(r.max.x, r.max.y)],
            Stroke::new(1.0_f32, BORDER_RULE),
        );
    } else {
        wt_flat_row(
            ui,
            "Discord login",
            Some("Sign in via Discord OAuth2 or generate a one-time /overlay link code"),
            260.0,
            |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if config.session_token().is_some()
                    && wt_small_button(ui, "Logout", WtButtonTone::GhostDanger).clicked()
                {
                    actions.push(UiAction::Logout);
                }
                if snap.auth_in_progress
                    && wt_small_button(ui, "Cancel", WtButtonTone::Standard).clicked()
                {
                    actions.push(UiAction::CancelAuth);
                }
                if wt_small_button(ui, "Link Code", WtButtonTone::Standard)
                    .on_hover_text("Generate one-time /overlay link code for Discord")
                    .clicked()
                {
                    if config.server.url.trim().is_empty() {
                        DEFAULT_SERVER_URL.clone_into(&mut config.server.url);
                    }
                    actions.push(UiAction::StartLinkCode {
                        server_url: config.server.url.clone(),
                    });
                }
                if wt_small_button_enabled(
                    ui,
                    !snap.auth_in_progress,
                    "Login via Discord",
                    WtButtonTone::PrimaryBlue,
                )
                .clicked()
                {
                    if config.server.url.trim().is_empty() {
                        DEFAULT_SERVER_URL.clone_into(&mut config.server.url);
                    }
                    actions.push(UiAction::StartDiscordOAuth {
                        server_url: config.server.url.clone(),
                    });
                }
            },
        );
    }

    if let Some(code) = &snap.active_link_code {
        let cmd = format!("/overlay link {code}");
        let copied = recently_copied(state.copied_link_at, ctx);
        wt_flat_row(ui, "Link command", None, 280.0, |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if wt_small_button(
                ui,
                if copied { "Copied" } else { "Copy" },
                WtButtonTone::Standard,
            )
            .clicked()
            {
                ctx.copy_text(cmd.clone());
                state.copied_link_at = Some(Instant::now());
            }
            ui.label(rt_mono(&cmd, 11.5, COLOR_GOLD));
        });
    }

    if let Some(wt_code) = &snap.active_wt_verify_code {
        let copied = recently_copied(state.copied_wt_at, ctx);
        wt_flat_row(
            ui,
            "WT verify code",
            Some("Send this code in-game to the bot DM or squadron chat"),
            280.0,
            |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if wt_small_button(
                    ui,
                    if copied { "Copied" } else { "Copy" },
                    WtButtonTone::Standard,
                )
                .clicked()
                {
                    ctx.copy_text(wt_code.clone());
                    state.copied_wt_at = Some(Instant::now());
                }
                ui.label(rt_mono(wt_code, 11.5, COLOR_GOLD));
            },
        );
    }

    let is_default_url = config.server.url.trim() == DEFAULT_SERVER_URL;
    wt_flat_row(
        ui,
        "Server URL",
        Some("Companion wtbot server exposing /api/overlay/v1/*"),
        320.0,
        |ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            if !is_default_url && wt_small_button(ui, "Default", WtButtonTone::Standard).clicked() {
                DEFAULT_SERVER_URL.clone_into(&mut config.server.url);
                actions.push(UiAction::SaveConfig);
            }
            if wt_small_button(ui, "Apply", WtButtonTone::Standard)
                .on_hover_text("Save server URL and reconnect session")
                .clicked()
            {
                actions.push(UiAction::SaveConfig);
            }
            let input_w = if is_default_url { 256.0 } else { 196.0 };
            wt_text_input(ui, &mut config.server.url, DEFAULT_SERVER_URL, input_w);
        },
    );

    wt_group_header(ui, "Quick Actions", 14.0);
    wt_flat_row(ui, "Actions", None, 320.0, |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if snap.permissions().contains(Capability::ManageRoom)
            && wt_small_button(ui, "Reset Room", WtButtonTone::GhostDanger).clicked()
        {
            actions.push(UiAction::ResetRoom);
        }
        if wt_small_button(ui, "Hide / Show", WtButtonTone::Standard).clicked() {
            actions.push(UiAction::ToggleOverlayVisibility);
        }
        let can_force = snap.scout_state != ScoutState::Needed
            && snap.permissions().contains(Capability::ForceRescout);
        let cap_label = if snap.capture_in_progress {
            "Capturing..."
        } else if snap.wants_flags_refresh && snap.scout_state == ScoutState::Ready && !can_force {
            "Refresh Flags (F9)"
        } else {
            "Capture Tab (F9)"
        };
        if wt_small_button_enabled(
            ui,
            !snap.capture_in_progress,
            cap_label,
            WtButtonTone::Standard,
        )
        .clicked()
        {
            actions.push(UiAction::ManualTabCapture {
                force_refresh: can_force,
            });
        }
    });

    wt_group_header(ui, "Shortcuts", 14.0);
    egui::Frame::new()
        .fill(Color32::TRANSPARENT)
        .inner_margin(egui::Margin::symmetric(4, 2))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            wt_dotted_row(
                ui,
                "Open Settings / Layout",
                "Alt+O",
                COLOR_LABEL,
                COLOR_TEXT_BRIGHT,
                false,
            );
            wt_dotted_row(
                ui,
                "Hide or show overlay",
                "Alt+H",
                COLOR_LABEL,
                COLOR_TEXT_BRIGHT,
                false,
            );
            wt_dotted_row(
                ui,
                "Capture enemy scoreboard",
                "F9",
                COLOR_LABEL,
                COLOR_TEXT_BRIGHT,
                false,
            );
        });
}

fn render_hud_layout_tab(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    config: &mut ClientConfig,
    layout_editor: &mut bool,
    allow_layout_editor: bool,
    state: &mut EditModeState,
    actions: &mut Vec<UiAction>,
) {
    wt_group_header(ui, "Layout & Appearance", 0.0);

    if allow_layout_editor {
        wt_flat_row(
            ui,
            "Panel positions",
            Some("Collapse settings into a bottom bar to drag HUD panels freely on screen"),
            200.0,
            |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if wt_small_button(ui, "Reset", WtButtonTone::Standard)
                    .on_hover_text("Reset positions for active layout preset")
                    .clicked()
                {
                    actions.push(UiAction::ResetLayout);
                }
                if wt_small_button(ui, "Edit HUD Layout", WtButtonTone::PrimaryBlue).clicked() {
                    *layout_editor = true;
                }
            },
        );
    }

    let mut active_preset = snap.edit_layout_preset;
    let has_custom = active_preset.is_some_and(|p| match p {
        HudVehiclePreset::Air => config.overlay.air_preset.is_some(),
        HudVehiclePreset::Heli => config.overlay.heli_preset.is_some(),
        HudVehiclePreset::Ground => config.overlay.ground_preset.is_some(),
    });
    let preset_opts = [
        (None, "Default", false),
        (
            Some(HudVehiclePreset::Air),
            "Air",
            config.overlay.air_preset.is_some(),
        ),
        (
            Some(HudVehiclePreset::Heli),
            "Heli",
            config.overlay.heli_preset.is_some(),
        ),
        (
            Some(HudVehiclePreset::Ground),
            "Ground",
            config.overlay.ground_preset.is_some(),
        ),
    ];
    wt_flat_row(
        ui,
        "Vehicle preset",
        Some("Amber square indicates a preset with custom saved positions"),
        254.0,
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if wt_segmented_control(ui, &mut active_preset, &preset_opts) {
                actions.push(UiAction::SelectEditLayoutPreset(active_preset));
            }
            if has_custom
                && let Some(p) = active_preset
                && wt_small_button(ui, "Revert", WtButtonTone::Standard).clicked()
            {
                actions.push(UiAction::ClearVehicleLayoutPreset(p));
            }
        },
    );

    wt_flat_row(
        ui,
        "Auto-switch by vehicle",
        Some("Switch between Air, Heli, and Ground HUD layouts automatically when spawning"),
        50.0,
        |ui| {
            wt_toggle_switch(ui, &mut config.overlay.per_vehicle_presets);
        },
    );

    wt_flat_row(
        ui,
        "Panel opacity",
        Some("0% renders pure dark-outlined text; higher values add translucent backdrop"),
        210.0,
        |ui| {
            let lbl = format!("{:.0}%", config.overlay.opacity * 100.0);
            wt_slider_f32(
                ui,
                &mut config.overlay.opacity,
                0.0..=0.95,
                Some(0.01),
                &lbl,
                210.0,
            );
        },
    );

    wt_flat_row(
        ui,
        "UI scale",
        Some("Applied on slider release so controls stay steady while dragging"),
        210.0,
        |ui| {
            let mut shown_scale = state.draft_ui_scale.unwrap_or(config.overlay.ui_scale);
            let lbl = format!("{:.0}%", shown_scale * 100.0);
            let resp = wt_slider_f32(ui, &mut shown_scale, 0.75..=2.0, Some(0.05), &lbl, 210.0);
            if resp.dragged() {
                state.draft_ui_scale = Some(shown_scale);
            } else if resp.drag_stopped() || resp.changed() {
                config.overlay.ui_scale = shown_scale.clamp(0.75, 2.0);
                state.draft_ui_scale = None;
            }
        },
    );

    if config.squadron.show_minimap {
        wt_flat_row(
            ui,
            "Tactical map size",
            Some("Square size of the floating battle tactical map overlay (px)"),
            210.0,
            |ui| {
                let lbl = format!("{:.0} px", config.overlay.minimap_size);
                wt_slider_f32(
                    ui,
                    &mut config.overlay.minimap_size,
                    180.0..=440.0,
                    Some(10.0),
                    &lbl,
                    210.0,
                );
            },
        );
    }

    wt_group_header(ui, "Visible Panels", 9.0);
    ui.columns(2, |cols| {
        cols[0].spacing_mut().item_spacing.y = 0.0;
        cols[1].spacing_mut().item_spacing.y = 0.0;

        render_panel_toggle_cell(
            &mut cols[0],
            "Telemetry HUD",
            &mut config.hud.enabled,
            false,
        );
        render_panel_toggle_cell(
            &mut cols[0],
            "Enemy Intel",
            &mut config.squadron.show_scout_panel,
            false,
        );
        if config.squadron.show_scout_panel {
            render_panel_toggle_cell(
                &mut cols[0],
                "Opening sectors",
                &mut config.squadron.show_positions,
                true,
            );
        }
        render_panel_toggle_cell(
            &mut cols[0],
            "Callout Toasts",
            &mut config.squadron.show_tactical_toasts,
            false,
        );
        render_panel_toggle_cell(
            &mut cols[0],
            "Hangar Card",
            &mut config.squadron.show_hangar_panel,
            false,
        );

        render_panel_toggle_cell(
            &mut cols[1],
            "Force Bar",
            &mut config.squadron.show_force_bar,
            false,
        );
        render_panel_toggle_cell(
            &mut cols[1],
            "Squadron Roster",
            &mut config.squadron.show_ally_bar,
            false,
        );
        render_panel_toggle_cell(
            &mut cols[1],
            "Tactical Map",
            &mut config.squadron.show_minimap,
            false,
        );
        if config.squadron.show_minimap {
            render_panel_toggle_cell(
                &mut cols[1],
                "Ally trails",
                &mut config.squadron.show_ally_trails,
                true,
            );
            render_panel_toggle_cell(
                &mut cols[1],
                "Spawn detect",
                &mut config.squadron.show_detection_zones,
                true,
            );
            render_panel_toggle_cell(
                &mut cols[1],
                "SPAA rings",
                &mut config.squadron.show_spaa_rings,
                true,
            );
        }
    });

    if config.hud.enabled {
        wt_group_header(ui, "Telemetry", 8.0);
        wt_flat_row(
            ui,
            "Ground: combat alerts only",
            Some(
                "Hide speed/RPM/gear already shown by War Thunder; show LWS, fire, repair & low ammo",
            ),
            50.0,
            |ui| {
                wt_toggle_switch(ui, &mut config.hud.ground_alerts_only);
            },
        );
        wt_flat_row(ui, "Instruments", None, 310.0, |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            wt_toggle_chip(ui, &mut config.hud.show_fuel, "Fuel");
            wt_toggle_chip(ui, &mut config.hud.show_engine_temps, "Temps");
            wt_toggle_chip(ui, &mut config.hud.show_g_load, "G");
            wt_toggle_chip(ui, &mut config.hud.show_altitude, "Alt");
            wt_toggle_chip(ui, &mut config.hud.show_speed, "Speed");
        });
    }
}

fn render_panel_toggle_cell(ui: &mut egui::Ui, label: &str, value: &mut bool, indented: bool) {
    let left_pad = if indented { 14 } else { 4 };
    egui::Frame::new()
        .fill(Color32::TRANSPARENT)
        .inner_margin(egui::Margin {
            left: left_pad,
            right: 8,
            top: 3,
            bottom: 3,
        })
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                if indented {
                    let (br, _) = ui.allocate_exact_size(Vec2::new(7.0, 14.0), Sense::hover());
                    if ui.is_rect_visible(br) {
                        let st = Stroke::new(1.0_f32, COLOR_DIM);
                        let p = ui.painter();
                        p.line_segment(
                            [
                                Pos2::new(br.min.x + 1.0, br.min.y + 1.0),
                                Pos2::new(br.min.x + 1.0, br.center().y + 1.0),
                            ],
                            st,
                        );
                        p.line_segment(
                            [
                                Pos2::new(br.min.x + 1.0, br.center().y + 1.0),
                                Pos2::new(br.max.x, br.center().y + 1.0),
                            ],
                            st,
                        );
                    }
                }
                let col = if *value { COLOR_TEXT } else { COLOR_MUTED };
                ui.label(rt_ui(label, 12.0, col));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    wt_toggle_switch(ui, value);
                });
            });
        });
}

fn render_battle_audio_tab(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    config: &mut ClientConfig,
    actions: &mut Vec<UiAction>,
) {
    wt_group_header(ui, "Battle & Capture", 0.0);

    wt_flat_row(
        ui,
        "Kill-feed language",
        Some("Must match War Thunder client language for /hudmsg parsing"),
        140.0,
        |ui| {
            let opts = [
                (GameLocale::En, "English", false),
                (GameLocale::Ru, "Russian", false),
            ];
            wt_segmented_control(ui, &mut config.war_thunder.locale, &opts);
        },
    );

    wt_flat_row(
        ui,
        "Share live vehicle status",
        Some("Broadcast compact vehicle, altitude, fuel, fire & repair state to squadron allies"),
        50.0,
        |ui| {
            wt_toggle_switch(ui, &mut config.squadron.share_self_telemetry);
        },
    );

    wt_flat_row(
        ui,
        "Auto-capture Tab scoreboard",
        Some("Automatically scan enemy team once per battle while holding Tab"),
        50.0,
        |ui| {
            wt_toggle_switch(ui, &mut config.capture.auto_capture_tab);
        },
    );

    if config.capture.auto_capture_tab {
        wt_flat_row(
            ui,
            "Tab hold delay",
            Some("How long Tab must be held before capturing the scoreboard frame"),
            210.0,
            |ui| {
                #[allow(clippy::cast_precision_loss)]
                let mut ms_f = config.capture.tab_hold_ms as f32;
                let lbl = format!("{} ms", config.capture.tab_hold_ms);
                if wt_slider_f32(ui, &mut ms_f, 100.0..=1_500.0, Some(20.0), &lbl, 210.0).changed()
                {
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    {
                        config.capture.tab_hold_ms = ms_f.round() as u64;
                    }
                }
            },
        );
    }

    #[cfg(target_os = "linux")]
    {
        let evdev_tip = if snap.evdev_active {
            "Active: direct Alt+O, Alt+H, F9, and passive Tab detection via /dev/input"
        } else {
            "Inactive: add user to 'input' group (re-login) or bind 'pkill -USR1 wtbot-overlay' for Wayland Alt+O"
        };
        wt_flat_row(ui, "Wayland evdev hotkeys", Some(evdev_tip), 110.0, |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            wt_toggle_switch(ui, &mut config.capture.wayland_evdev_tab);
            let (txt, col) = if snap.evdev_active {
                ("active", COLOR_OK)
            } else {
                ("inactive", COLOR_WARN)
            };
            ui.label(rt_mono(txt, 10.5, col));
        });
    }

    wt_group_header(ui, "Tactical Audio", 14.0);

    wt_flat_row(
        ui,
        "Audio alerts",
        Some("Locally synthesized tactical audio cues for Gate callouts and commander pings"),
        118.0,
        |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            wt_toggle_switch(ui, &mut config.audio.enabled);
            let (lbl, tone) = if snap.audio_muted {
                ("Unmute", WtButtonTone::DangerCrimson)
            } else {
                ("Mute", WtButtonTone::Standard)
            };
            if wt_small_button(ui, lbl, tone).clicked() {
                actions.push(UiAction::ToggleAudioMute);
            }
        },
    );

    if config.audio.enabled {
        wt_flat_row(ui, "Volume", None, 210.0, |ui| {
            let lbl = format!("{:.0}%", config.audio.volume * 100.0);
            wt_slider_f32(
                ui,
                &mut config.audio.volume,
                0.0..=1.0,
                Some(0.05),
                &lbl,
                210.0,
            );
        });
        wt_flat_row(ui, "Triggers", None, 280.0, |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            wt_toggle_chip(ui, &mut config.audio.alert_commander_ping, "Ping");
            wt_toggle_chip(ui, &mut config.audio.alert_action, "Action");
            wt_toggle_chip(ui, &mut config.audio.alert_critical, "Critical");
        });
    }
}

fn render_display_startup_tab(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    config: &mut ClientConfig,
    actions: &mut Vec<UiAction>,
    interactive_rects: &mut Vec<Rect>,
) {
    wt_group_header(ui, "Display", 0.0);

    let selected_label = if config.overlay.monitor.trim().is_empty() {
        "Auto (Follow War Thunder)".to_owned()
    } else {
        snap.available_monitors
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(config.overlay.monitor.trim()))
            .map_or_else(|| config.overlay.monitor.clone(), |m| m.label.clone())
    };
    let mut monitor_options: Vec<(String, String)> =
        Vec::with_capacity(snap.available_monitors.len() + 1);
    monitor_options.push((String::new(), "Auto (Follow War Thunder)".to_owned()));
    for mon in &snap.available_monitors {
        monitor_options.push((mon.name.clone(), mon.label.clone()));
    }

    wt_flat_row(
        ui,
        "Target screen",
        Some("Pin overlay to a specific monitor or follow War Thunder automatically"),
        220.0,
        |ui| {
            let (_changed, popup_rect) = wt_dropdown(
                ui,
                "target_monitor_dropdown",
                &selected_label,
                220.0,
                &mut config.overlay.monitor,
                &monitor_options,
            );
            if let Some(pr) = popup_rect {
                interactive_rects.push(pr);
            }
        },
    );

    let active_txt = snap.active_monitor_name.as_deref().unwrap_or("Default");
    let wt_txt = snap.wt_monitor_name.as_deref().unwrap_or("none");
    wt_flat_row(ui, "Detected screens", None, 240.0, |ui| {
        ui.label(rt_mono(
            format!("Overlay: {active_txt}  ·  WT: {wt_txt}"),
            11.0,
            COLOR_MUTED,
        ));
    });

    wt_flat_row(
        ui,
        "Display mode",
        Some("Requires restart: Overlay sits above game; Windowed runs on a 2nd monitor"),
        180.0,
        |ui| {
            let opts = [
                (DisplayMode::Overlay, "Overlay", false),
                (DisplayMode::Windowed, "Windowed", false),
            ];
            wt_segmented_control(ui, &mut config.overlay.display_mode, &opts);
        },
    );

    wt_flat_row(
        ui,
        "Hide when unfocused",
        Some("Automatically hide overlay when Alt-Tabbing away from War Thunder"),
        50.0,
        |ui| {
            wt_toggle_switch(ui, &mut config.overlay.hide_when_unfocused);
        },
    );

    wt_group_header(ui, "Startup", 14.0);

    wt_flat_row(
        ui,
        "Launch with War Thunder",
        Some("Run zero-GPU watcher to launch overlay automatically when War Thunder starts"),
        50.0,
        |ui| {
            let mut auto_launch = config.startup.auto_launch_with_game;
            if wt_toggle_switch(ui, &mut auto_launch).changed() {
                actions.push(UiAction::SetAutoLaunchWithGame(auto_launch));
            }
        },
    );

    if config.startup.auto_launch_with_game {
        wt_flat_row(
            ui,
            "Close when game exits",
            Some("Exit overlay automatically after War Thunder closes"),
            50.0,
            |ui| {
                wt_toggle_switch(ui, &mut config.startup.auto_close_with_game);
            },
        );
    }

    let watcher_tip =
        "Detects Steam, Gaijin Launcher, Proton, Gamescope, Wine/Lutris, Flatpak, and native aces";
    wt_flat_row(ui, "Watcher status", Some(watcher_tip), 260.0, |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if snap.watcher_active
            && !config.startup.auto_launch_with_game
            && wt_small_button(ui, "Stop", WtButtonTone::GhostDanger).clicked()
        {
            actions.push(UiAction::StopBackgroundWatcher);
        }
        let watcher_txt = if snap.watcher_active {
            "Running"
        } else {
            "Stopped"
        };
        let watcher_col = if snap.watcher_active {
            COLOR_OK
        } else {
            COLOR_MUTED
        };
        ui.label(rt_mono(watcher_txt, 11.0, watcher_col));
        ui.label(rt_ui("·", 11.0, COLOR_DIM));
        ui.label(rt_mono(
            format!("Autostart: {}", snap.autostart_status),
            11.0,
            if snap.autostart_registered {
                COLOR_OK
            } else {
                COLOR_MUTED
            },
        ));
    });
}

fn render_updates_tab(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    config: &mut ClientConfig,
    actions: &mut Vec<UiAction>,
) {
    wt_group_header(ui, "Client Build", 0.0);

    let busy = snap.update_check_in_progress || snap.update_apply_in_progress;
    wt_flat_row(
        ui,
        "Installed version",
        Some("Releases are verified with Ed25519 signatures and SHA-256 checksums"),
        270.0,
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if wt_small_button(ui, "Releases", WtButtonTone::Standard).clicked() {
                actions.push(UiAction::OpenReleasesPage);
            }
            if wt_small_button_enabled(ui, !busy, "Check", WtButtonTone::Standard).clicked() {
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
        (COLOR_WARN, "Downloading & verifying...".to_owned())
    } else if snap.update_check_in_progress {
        (COLOR_LABEL, "Checking GitHub...".to_owned())
    } else if let Some(ver) = &snap.available_update_version {
        if snap.update_required {
            (COLOR_DANGER, format!("Required v{ver} ready"))
        } else if snap.in_battle {
            (COLOR_WARN, format!("v{ver} ready (hangar)"))
        } else {
            (COLOR_OK, format!("v{ver} ready"))
        }
    } else {
        (COLOR_OK, "Up to date".to_owned())
    };
    wt_flat_row(ui, "Status", None, 290.0, |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if let Some(ver) = &snap.available_update_version {
            let lbl = if snap.in_battle {
                "Wait for Hangar".to_owned()
            } else {
                format!("Install v{ver}")
            };
            if wt_small_button_enabled(
                ui,
                !busy && !snap.in_battle,
                &lbl,
                WtButtonTone::PrimaryBlue,
            )
            .clicked()
            {
                actions.push(UiAction::ApplyUpdate);
            }
        }
        ui.label(rt_mono(
            format_elapsed_since(snap.last_update_check_ms),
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

    wt_group_header(ui, "Auto-Update Policy", 14.0);

    wt_flat_row(
        ui,
        "Automatic checks",
        Some("Check GitHub Releases on startup and periodically in hangar"),
        50.0,
        |ui| {
            wt_toggle_switch(ui, &mut config.updater.check_on_startup);
        },
    );

    wt_flat_row(ui, "Check interval", None, 190.0, |ui| {
        let opts = [
            (15_u64, "15m", false),
            (30, "30m", false),
            (60, "1h", false),
            (360, "6h", false),
        ];
        wt_segmented_control(ui, &mut config.updater.check_interval_minutes, &opts);
    });

    wt_flat_row(
        ui,
        "Auto-install in hangar",
        Some("Install verified updates between battles — never restarts mid-match"),
        50.0,
        |ui| {
            wt_toggle_switch(ui, &mut config.updater.auto_apply_in_hangar);
        },
    );

    ui.add_space(8.0);
    ui.label(rt_mono(
        format!("{} · Ed25519 + SHA-256", config.updater.github_repo),
        10.5,
        COLOR_DIM,
    ));
}
