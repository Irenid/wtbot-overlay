//! Interactive HUD Studio — full visual atomic HUD Constructor & Inspector.
//!
//! Activated when `snap.edit_mode && layout_editor` is true. Provides:
//! - Full-screen transparent interactive canvas with click/Shift-click selection, rubber-band
//!   marquee multi-select, right-click context menu, drag-and-drop with real-time magnetic
//!   snapping (`compute_magnetic_snap`: edges, centers, docking gaps, viewport centerlines;
//!   hold `Alt` to bypass snap for 1px free placement, `Shift` to lock axis), corner resize
//!   handles, keyboard nudging (`Arrows` / `Shift+Arrows`), `Ctrl+Z`/`Ctrl+Y` undo/redo,
//!   `Ctrl+G`/`Ctrl+Shift+G` group/ungroup, `Ctrl+D` duplicate, and `Delete`;
//! - Slim top Studio toolbar (profile selector, 5 factory templates, JSON import/export,
//!   live preview scenario switcher, snap/grid toggles, group/undo/redo controls);
//! - Collapsible left drawer (`Widgets` 50+ searchable atomic catalog & `Layers` hierarchy tree);
//! - Collapsible right inspector (`Data | Style | Layout | Rules`) featuring inline formula
//!   editing, live evaluation previews, multi-stop Oklab/RGB/HSV/Step gradient editor with
//!   cross-field/cross-widget variable chips & 1-click recipes, spatial 2D background gradients,
//!   per-element/per-group opacity, outline/shadow/border controls, and a live telemetry
//!   variable simulator.

use std::collections::{HashMap, HashSet};

use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, Vec2};
use overlay_core::color_engine::{
    ColorGradient, ColorSource, FillStyle, FontChoice, GradientSpace, GradientStop, OpacitySource,
    OutlineMode, RgbaColor, SpatialGradientStop, StyleSpec, TextAlign, builtin_gradient_presets,
};
use overlay_core::formula::{CompiledExpr, FormulaVars, VARIABLE_CATALOG};
use overlay_core::hud_presets::{CatalogCategory, builtin_templates, widget_catalog};
use overlay_core::hud_schema::{
    AllyRosterFilter, Anchor9, BarOrientation, EnemyRosterFilter, ForceCounterKind,
    GroupLayoutMode, HudNode, HudProfile, HudWorkspace, MetricLayout, NodeContent, SnapGuide,
    SnapRect, StackAlign, StatusBadgeKind, WidgetKind, compute_magnetic_snap,
};
use overlay_core::permissions::Permissions;
use overlay_core::protocol::{
    AirLoadoutRoleView, AllyStatus, ClanmateRadarEntry, CommanderActionKind, EnemyLiveStatus,
    EnemyPlayerForecast, EnemySquadronInfo, HangarChecklistIssue, HangarChecklistView,
    MemberSessionInfo, NormalizedMapPos, OpeningPositionSummary, OverlayBattleAllySummary,
    OverlayBattleStateView, OverlayCaptureZoneView, OverlayCommanderPingView, OverlayEnemyLiveView,
    OverlayPostBattleDebriefView, OverlayScoutView, OverlaySetupHintSeat, OverlaySetupHintsView,
    PredictedVehicle, QueueDensityView, ScoutState, SetupSummary, TacticalAdviceView,
    TacticalCallout, TacticalGate, TacticalRecommendation, TacticalSeverity, VehicleClass,
    WtAccountStatus, ZoneOwner,
};
use overlay_core::state::{AppSnapshot, ConnectionState};
use overlay_core::wt8111::{CaptureZoneSide, LocalVehicleTelemetry};

use super::atomic_renderer::{FrameHitMap, build_linear_gradient_shape};
use super::edit_mode::UiAction;
use super::telemetry_ctx::{
    FormulaCache, HudEvalContext, StudioPreviewMode, StudioSimulator, rgba_to_color32,
};
use super::theme::{
    BG_BADGE_SUBTLE, BG_FOOTER, BG_MODAL_CANVAS, BG_MODAL_HEADER, BG_NAV_ACTIVE, BG_NAV_HOVER,
    BG_SETTINGS_CARD, BG_SIDEBAR, BG_WELL, BORDER_MODAL_RIM, BORDER_PANEL, BORDER_RULE,
    BORDER_WELL_SUBTLE, COLOR_ACCENT, COLOR_DANGER, COLOR_DIM, COLOR_GOLD, COLOR_LABEL,
    COLOR_MUTED, COLOR_OK, COLOR_TEXT, COLOR_TEXT_BRIGHT, COLOR_UI_ACCENT, COLOR_UI_ACCENT_BRIGHT,
    COLOR_WARN, font_accent, font_mono, font_ui, rgba_const, rt_accent, rt_micro, rt_mono, rt_ui,
    with_alpha,
};
use super::wt_widgets::{
    WtButtonTone, soft_shadow_shape_rounded, wt_close_button, wt_segmented_control, wt_slider_f32,
    wt_small_button, wt_small_button_enabled, wt_text_input, wt_toggle_chip, wt_toggle_switch,
};

const MAX_UNDO_HISTORY: usize = 64;
const TOOLBAR_HEIGHT: f32 = 34.0;
const LEFT_DRAWER_W: f32 = 236.0;
const RIGHT_DRAWER_W: f32 = 338.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum StudioLeftTab {
    #[default]
    Widgets,
    Layers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum StudioInspectorTab {
    #[default]
    Data,
    Style,
    Layout,
    Rules,
}

#[derive(Debug, Clone)]
enum StudioDragState {
    Move {
        anchor_pointer: Pos2,
        initial_rects: HashMap<String, Rect>,
        initial_offsets: HashMap<String, [f32; 2]>,
        moved_any: bool,
    },
    Resize {
        node_id: String,
        anchor_pointer: Pos2,
        initial_size: [f32; 2],
        resized_any: bool,
    },
    Marquee {
        start: Pos2,
        current: Pos2,
    },
}

/// Persistent UI state for the interactive HUD Studio constructor.
pub(crate) struct HudStudioState {
    pub(crate) selected_ids: Vec<String>,
    pub(crate) undo_stack: Vec<HudProfile>,
    pub(crate) redo_stack: Vec<HudProfile>,
    pub(crate) clipboard_style: Option<StyleSpec>,
    pub(crate) show_left_drawer: bool,
    pub(crate) show_right_drawer: bool,
    pub(crate) left_tab: StudioLeftTab,
    pub(crate) inspector_tab: StudioInspectorTab,
    pub(crate) widget_search: String,
    pub(crate) widget_category: Option<CatalogCategory>,
    pub(crate) show_hidden_widgets: bool,
    pub(crate) simulator: StudioSimulator,
    drag_state: Option<StudioDragState>,
    active_guides: Vec<SnapGuide>,
    context_menu: Option<(Pos2, String)>,
    pub(crate) json_modal_open: bool,
    json_buffer: String,
    json_status: Option<String>,
    template_picker_open: bool,
    profile_picker_open: bool,
    pub(crate) expanded_color_key: Option<String>,
    hex_drafts: HashMap<String, String>,
    pub(crate) dirty_workspace: bool,
}

impl Default for HudStudioState {
    fn default() -> Self {
        Self {
            selected_ids: Vec::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            clipboard_style: None,
            show_left_drawer: true,
            show_right_drawer: true,
            left_tab: StudioLeftTab::Widgets,
            inspector_tab: StudioInspectorTab::Data,
            widget_search: String::new(),
            widget_category: None,
            show_hidden_widgets: true,
            simulator: StudioSimulator::default(),
            drag_state: None,
            active_guides: Vec::new(),
            context_menu: None,
            json_modal_open: false,
            json_buffer: String::new(),
            json_status: None,
            template_picker_open: false,
            profile_picker_open: false,
            expanded_color_key: None,
            hex_drafts: HashMap::new(),
            dirty_workspace: false,
        }
    }
}

impl HudStudioState {
    fn push_undo(&mut self, snapshot: &HudProfile) {
        if self.undo_stack.last().is_some_and(|last| last == snapshot) {
            return;
        }
        if self.undo_stack.len() >= MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(snapshot.clone());
        self.redo_stack.clear();
    }

    fn undo(&mut self, profile: &mut HudProfile) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack.push(profile.clone());
        *profile = prev;
        self.prune_selection(profile);
        self.dirty_workspace = true;
        true
    }

    fn redo(&mut self, profile: &mut HudProfile) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        self.undo_stack.push(profile.clone());
        *profile = next;
        self.prune_selection(profile);
        self.dirty_workspace = true;
        true
    }

    fn prune_selection(&mut self, profile: &HudProfile) {
        self.selected_ids.retain(|id| profile.node(id).is_some());
    }

    fn is_selected(&self, id: &str) -> bool {
        self.selected_ids.iter().any(|s| s == id)
    }

    fn select_single(&mut self, id: String) {
        self.selected_ids.clear();
        self.selected_ids.push(id);
    }

    fn toggle_selected(&mut self, id: String) {
        if let Some(pos) = self.selected_ids.iter().position(|s| s == &id) {
            self.selected_ids.remove(pos);
        } else {
            self.selected_ids.push(id);
        }
    }
}

/// Output of one HUD Studio frame (interactive hit rects to keep un-masked on X11/Wayland/Win32).
#[derive(Debug, Default)]
pub(crate) struct StudioOutput {
    pub(crate) interactive_rects: Vec<Rect>,
    pub(crate) workspace_modified: bool,
}

/// Builds a realistic preview `AppSnapshot` when editing HUD layouts in Hangar or offline,
/// honoring the user's selected `StudioPreviewMode` (`Auto | Air | Ground | Heli | Hangar | LiveOnly`).
pub(crate) fn build_studio_preview_snapshot(
    live: &AppSnapshot,
    mode: StudioPreviewMode,
) -> AppSnapshot {
    let effective_mode = match mode {
        StudioPreviewMode::LiveOnly => return live.clone(),
        StudioPreviewMode::Auto => {
            if live.in_battle && live.telemetry.valid {
                return live.clone();
            }
            StudioPreviewMode::Air
        }
        other => other,
    };

    let mut snap = live.clone();
    snap.wt_connected = true;
    snap.connection = ConnectionState::Connected;
    if snap.member.is_none() {
        snap.member = Some(MemberSessionInfo {
            discord_user_id: "0".to_owned(),
            display_name: "Pilot".to_owned(),
            clan_tag: "SQD".to_owned(),
            wt_account: Some(WtAccountStatus {
                wt_user_id: "1001".to_owned(),
                nick: "Pilot".to_owned(),
                in_roster: true,
                roster_role: Some("commander".to_owned()),
                verified_via: Some("preview".to_owned()),
            }),
            permissions: Permissions::from_bits(u32::MAX),
            access_blocked_reason: None,
        });
    }

    let in_battle = !matches!(effective_mode, StudioPreviewMode::Hangar);
    snap.in_battle = in_battle;

    match effective_mode {
        StudioPreviewMode::Air => {
            snap.telemetry = LocalVehicleTelemetry {
                valid: true,
                army: Some("air".to_owned()),
                vehicle_name: Some("Su-30SM".to_owned()),
                vehicle_type: Some("su_30sm".to_owned()),
                ias_kmh: Some(892.0),
                tas_kmh: Some(1040.0),
                mach: Some(0.89),
                altitude_m: Some(3420.0),
                climb_ms: Some(24.0),
                specific_excess_power_ms: Some(31.0),
                g_load: Some(6.4),
                aoa_deg: Some(11.5),
                aos_deg: Some(1.2),
                roll_rate_deg_s: Some(42.0),
                pitch_deg: Some(8.5),
                roll_deg: Some(-18.0),
                throttle_pct: Some(108.0),
                rpm: Some(2650.0),
                water_temp_c: Some(98.0),
                oil_temp_c: Some(107.0),
                fuel_kg: Some(1420.0),
                max_fuel_kg: Some(3800.0),
                fuel_remaining_sec: Some(492.0),
                fuel_burn_kg_per_sec: Some(2.9),
                thrust_kgs: Some(14200.0),
                power_hp: Some(1850.0),
                accel_ms2: Some(6.2),
                turn_rate_deg_s: Some(14.5),
                specific_energy_m: Some(7680.0),
                compass_deg: Some(284.0),
                map_pos: Some(NormalizedMapPos { x: 0.34, y: 0.62 }),
                ..LocalVehicleTelemetry::default()
            };
        }
        StudioPreviewMode::Heli => {
            snap.telemetry = LocalVehicleTelemetry {
                valid: true,
                army: Some("air".to_owned()),
                vehicle_name: Some("Ka-52".to_owned()),
                vehicle_type: Some("ka_52".to_owned()),
                ias_kmh: Some(218.0),
                tas_kmh: Some(225.0),
                altitude_m: Some(185.0),
                climb_ms: Some(4.2),
                specific_excess_power_ms: Some(8.5),
                g_load: Some(1.4),
                aoa_deg: Some(4.5),
                pitch_deg: Some(-6.0),
                roll_deg: Some(12.0),
                throttle_pct: Some(86.0),
                water_temp_c: Some(94.0),
                oil_temp_c: Some(102.0),
                fuel_kg: Some(640.0),
                max_fuel_kg: Some(1200.0),
                fuel_remaining_sec: Some(680.0),
                lws: Some(true),
                ircm: Some(true),
                compass_deg: Some(142.0),
                map_pos: Some(NormalizedMapPos { x: 0.28, y: 0.72 }),
                ..LocalVehicleTelemetry::default()
            };
        }
        StudioPreviewMode::Ground => {
            snap.telemetry = LocalVehicleTelemetry {
                valid: true,
                army: Some("tank".to_owned()),
                vehicle_name: Some("T-90M".to_owned()),
                vehicle_type: Some("ussr_t_90m_2020".to_owned()),
                ground_speed_kmh: Some(48.0),
                gear: Some(5),
                cruise_control: Some(2),
                rpm: Some(1980.0),
                crew_current: Some(2),
                crew_total: Some(3),
                first_stage_ammo: Some(3),
                stabilizer: Some(true),
                lws: Some(true),
                ircm: Some(true),
                burns: false,
                is_repairing: true,
                repair_time_sec: Some(14.0),
                dmg_breech: true,
                dmg_track: true,
                damaged_modules: vec!["BREECH".to_owned(), "TRACK".to_owned()],
                compass_deg: Some(74.0),
                map_pos: Some(NormalizedMapPos { x: 0.44, y: 0.58 }),
                ..LocalVehicleTelemetry::default()
            };
        }
        StudioPreviewMode::Hangar | StudioPreviewMode::Auto | StudioPreviewMode::LiveOnly => {}
    }

    if in_battle && snap.battle_state.is_none() {
        snap.battle_state = Some(sample_battle_state());
    }
    if in_battle && snap.scout_view.is_none() {
        snap.scout_view = Some(sample_scout_view());
        snap.scout_state = ScoutState::Ready;
    }
    if in_battle && snap.allies.is_empty() {
        snap.allies = sample_allies();
    }
    if in_battle && snap.tactical_advice.is_none() {
        snap.tactical_advice = Some(sample_tactical_advice());
    }
    if in_battle && snap.last_commander_ping.is_none() {
        snap.last_commander_ping = Some(OverlayCommanderPingView {
            action: CommanderActionKind::Ping,
            actor_discord_user_id: "1".to_owned(),
            actor_display_name: "Commander".to_owned(),
            match_key: Some("preview".to_owned()),
            decision_id: None,
            sector: Some("D5".to_owned()),
            note: Some("Focus Pantsir then collapse B".to_owned()),
            at_ms: 0,
        });
    }
    if !in_battle {
        if snap.hangar_checklist.is_none() {
            snap.hangar_checklist = Some(sample_hangar_checklist());
        }
        if snap.setup_hints.is_none() {
            snap.setup_hints = Some(sample_setup_hints());
        }
        if snap.post_battle_debrief.is_none() {
            snap.post_battle_debrief = Some(OverlayPostBattleDebriefView {
                session_id: "preview".to_owned(),
                battle_summary: "WIN vs [NASHI] · Seversk-13 (+18 PSR)".to_owned(),
                highlights: vec![
                    "Air superiority secured at 01:45 (3-0 air kills)".to_owned(),
                    "Reserve SPAA denied enemy CAS wave at 03:20".to_owned(),
                ],
                replay_timestamp_sec: Some(105),
                at_ms: 0,
            });
        }
    }
    snap
}

/// Renders the entire interactive HUD Studio layer (canvas interactions + snap guides + toolbar +
/// left palette/layers drawer + right context-aware inspector + JSON modal).
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_hud_studio(
    ctx: &egui::Context,
    preview_snap: &AppSnapshot,
    workspace: &mut HudWorkspace,
    hit_map: &FrameHitMap,
    formula_cache: &mut FormulaCache,
    time_sec: f64,
    layout_editor: &mut bool,
    studio: &mut HudStudioState,
    actions: &mut Vec<UiAction>,
) -> StudioOutput {
    let mut output = StudioOutput::default();
    studio.dirty_workspace = false;
    let screen = ctx.screen_rect();
    let viewport = [screen.width().max(1.0), screen.height().max(1.0)];

    studio.prune_selection(workspace.active_profile());

    // 1. Handle keyboard shortcuts when no text input has focus.
    handle_studio_keyboard(
        ctx,
        workspace.active_profile_mut(),
        hit_map,
        viewport,
        layout_editor,
        studio,
    );

    // 2. Render full-screen transparent canvas interaction layer (selection, drag+snap, resize, marquee).
    render_studio_canvas(
        ctx,
        workspace.active_profile_mut(),
        hit_map,
        viewport,
        studio,
    );

    // 3. Top slim Studio toolbar.
    let top_rect = render_studio_toolbar(
        ctx,
        workspace,
        hit_map,
        viewport,
        layout_editor,
        studio,
        actions,
    );
    output.interactive_rects.push(top_rect);

    // 4. Left collapsible drawer (Widget Palette / Layers Hierarchy).
    if studio.show_left_drawer {
        let lr = render_left_drawer(
            ctx,
            screen,
            workspace.active_profile_mut(),
            viewport,
            studio,
        );
        output.interactive_rects.push(lr);
    }

    // 5. Right collapsible drawer (Data / Style / Layout / Rules Inspector).
    if studio.show_right_drawer {
        let rr = render_right_inspector(
            ctx,
            screen,
            preview_snap,
            workspace.active_profile_mut(),
            hit_map,
            viewport,
            formula_cache,
            time_sec,
            studio,
        );
        output.interactive_rects.push(rr);
    }

    // 6. Floating right-click context menu.
    if let Some(menu_r) = render_context_menu(
        ctx,
        workspace.active_profile_mut(),
        hit_map,
        viewport,
        studio,
    ) {
        output.interactive_rects.push(menu_r);
    }

    // 7. JSON Import / Export modal.
    if studio.json_modal_open {
        let jr = render_json_modal(ctx, screen, workspace, studio);
        output.interactive_rects.push(jr);
    }

    // Keep entire screen interactive while Studio is open so empty-canvas marquee & drags work seamlessly.
    output.interactive_rects.push(screen);
    output.workspace_modified = studio.dirty_workspace;
    output
}

// ===========================================================================
// Keyboard Shortcuts
// ===========================================================================

fn handle_studio_keyboard(
    ctx: &egui::Context,
    profile: &mut HudProfile,
    hit_map: &FrameHitMap,
    viewport: [f32; 2],
    layout_editor: &mut bool,
    studio: &mut HudStudioState,
) {
    if ctx.wants_keyboard_input() || studio.json_modal_open {
        return;
    }

    let (ctrl, shift, undo, redo, group_k, ungroup_k, dup_k, del_k, esc_k, nudge) =
        ctx.input(|i| {
            let ctrl = i.modifiers.ctrl || i.modifiers.command;
            let shift = i.modifiers.shift;
            let undo = ctrl && !shift && i.key_pressed(egui::Key::Z);
            let redo = (ctrl && i.key_pressed(egui::Key::Y))
                || (ctrl && shift && i.key_pressed(egui::Key::Z));
            let group_k = ctrl && !shift && i.key_pressed(egui::Key::G);
            let ungroup_k = ctrl && shift && i.key_pressed(egui::Key::G);
            let dup_k = ctrl && i.key_pressed(egui::Key::D);
            let del_k = i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace);
            let esc_k = i.key_pressed(egui::Key::Escape);
            let step = if shift { 8.0 } else { 1.0 };
            let mut dx = 0.0_f32;
            let mut dy = 0.0_f32;
            if i.key_pressed(egui::Key::ArrowLeft) {
                dx -= step;
            }
            if i.key_pressed(egui::Key::ArrowRight) {
                dx += step;
            }
            if i.key_pressed(egui::Key::ArrowUp) {
                dy -= step;
            }
            if i.key_pressed(egui::Key::ArrowDown) {
                dy += step;
            }
            (
                ctrl,
                shift,
                undo,
                redo,
                group_k,
                ungroup_k,
                dup_k,
                del_k,
                esc_k,
                [dx, dy],
            )
        });
    let _ = (ctrl, shift);

    if undo {
        let _ = studio.undo(profile);
        return;
    }
    if redo {
        let _ = studio.redo(profile);
        return;
    }
    if esc_k {
        if studio.context_menu.is_some() {
            studio.context_menu = None;
        } else if !studio.selected_ids.is_empty() {
            studio.selected_ids.clear();
        } else {
            *layout_editor = false;
        }
        return;
    }
    if group_k && !studio.selected_ids.is_empty() {
        studio.push_undo(profile);
        let snap_rects = hit_map_to_snap_rects(hit_map);
        if let Some(gid) = profile.group_nodes(
            &studio.selected_ids,
            &snap_rects,
            viewport,
            GroupLayoutMode::Free,
        ) {
            studio.select_single(gid);
            studio.dirty_workspace = true;
        }
        return;
    }
    if ungroup_k && studio.selected_ids.len() == 1 {
        let target = studio.selected_ids[0].clone();
        if profile.node(&target).is_some_and(HudNode::is_group) {
            studio.push_undo(profile);
            let snap_rects = hit_map_to_snap_rects(hit_map);
            let promoted = profile.ungroup_node(&target, &snap_rects, viewport);
            studio.selected_ids = promoted;
            studio.dirty_workspace = true;
        }
        return;
    }
    if dup_k && !studio.selected_ids.is_empty() {
        studio.push_undo(profile);
        let mut new_sel = Vec::new();
        for id in studio.selected_ids.clone() {
            if let Some(nid) = profile.duplicate_node_recursive(&id, [14.0, 14.0]) {
                new_sel.push(nid);
            }
        }
        if !new_sel.is_empty() {
            studio.selected_ids = new_sel;
            studio.dirty_workspace = true;
        }
        return;
    }
    if del_k && !studio.selected_ids.is_empty() {
        studio.push_undo(profile);
        for id in studio.selected_ids.clone() {
            profile.delete_node_recursive(&id);
        }
        studio.selected_ids.clear();
        studio.dirty_workspace = true;
        return;
    }
    if (nudge[0].abs() > 0.0 || nudge[1].abs() > 0.0) && !studio.selected_ids.is_empty() {
        studio.push_undo(profile);
        for id in &studio.selected_ids {
            if let Some(node) = profile.node_mut(id)
                && !node.locked
            {
                node.offset[0] += nudge[0];
                node.offset[1] += nudge[1];
            }
        }
        studio.dirty_workspace = true;
    }
}

// ===========================================================================
// Full-Screen Transparent Interactive Canvas (Selection, Magnetic Snap, Resize, Marquee)
// ===========================================================================

fn render_studio_canvas(
    ctx: &egui::Context,
    profile: &mut HudProfile,
    hit_map: &FrameHitMap,
    viewport: [f32; 2],
    studio: &mut HudStudioState,
) {
    let screen = ctx.screen_rect();
    let canvas_rect = Rect::from_min_max(
        Pos2::new(
            screen.min.x
                + if studio.show_left_drawer {
                    LEFT_DRAWER_W
                } else {
                    0.0
                },
            screen.min.y + TOOLBAR_HEIGHT,
        ),
        Pos2::new(
            screen.max.x
                - if studio.show_right_drawer {
                    RIGHT_DRAWER_W
                } else {
                    0.0
                },
            screen.max.y,
        ),
    );

    egui::Area::new(egui::Id::new("hud_studio_canvas_layer"))
        .fixed_pos(screen.min)
        .movable(false)
        .constrain(false)
        .order(egui::Order::Middle)
        .show(ctx, |ui| {
            let (full_r, resp) = ui.allocate_exact_size(screen.size(), Sense::click_and_drag());
            let _ = full_r;
            let painter = ui.painter();

            // Subtle viewport crosshair & optional grid overlay on canvas area
            if profile.snap.show_guides {
                let cx = screen.center().x.round();
                let cy = screen.center().y.round();
                let center_st = Stroke::new(1.0_f32, rgba_const(255, 255, 255, 20));
                painter.line_segment(
                    [Pos2::new(cx, screen.min.y), Pos2::new(cx, screen.max.y)],
                    center_st,
                );
                painter.line_segment(
                    [Pos2::new(screen.min.x, cy), Pos2::new(screen.max.x, cy)],
                    center_st,
                );
            }
            if profile.snap.grid_enabled && profile.snap.grid_size_px >= 6.0 {
                let step = (profile.snap.grid_size_px * 2.0).max(16.0);
                let dot_col = rgba_const(255, 255, 255, 18);
                let mut y = (canvas_rect.min.y / step).ceil() * step;
                while y < canvas_rect.max.y {
                    let mut x = (canvas_rect.min.x / step).ceil() * step;
                    while x < canvas_rect.max.x {
                        painter.rect_filled(
                            Rect::from_min_size(Pos2::new(x, y), Vec2::splat(1.0)),
                            CornerRadius::ZERO,
                            dot_col,
                        );
                        x += step;
                    }
                    y += step;
                }
            }

            let cursor_pos = ctx.input(|i| i.pointer.hover_pos().or(i.pointer.interact_pos()));
            let pointer_in_canvas =
                cursor_pos.is_some_and(|p| canvas_rect.contains(p)) && !studio.json_modal_open;
            let hovered_id = if pointer_in_canvas && studio.drag_state.is_none() {
                cursor_pos.and_then(|p| pick_node_at_pos(p, profile, hit_map, studio))
            } else {
                None
            };

            // Check resize handle hover on single selected node
            let resize_handle_node = single_selected_resize_handle(profile, hit_map, studio);
            let hovering_resize = pointer_in_canvas
                && resize_handle_node
                    .as_ref()
                    .is_some_and(|(_, hr)| cursor_pos.is_some_and(|p| hr.expand(4.0).contains(p)));

            if hovering_resize || matches!(studio.drag_state, Some(StudioDragState::Resize { .. }))
            {
                ctx.set_cursor_icon(egui::CursorIcon::ResizeNwSe);
            } else if matches!(studio.drag_state, Some(StudioDragState::Move { .. })) {
                ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
            } else if hovered_id.is_some() {
                ctx.set_cursor_icon(egui::CursorIcon::Grab);
            }

            // Right-click context menu trigger
            if resp.secondary_clicked()
                && let Some(pos) = resp.interact_pointer_pos()
                && canvas_rect.contains(pos)
            {
                if let Some(hit_id) = pick_node_at_pos(pos, profile, hit_map, studio) {
                    if !studio.is_selected(&hit_id) {
                        studio.select_single(hit_id.clone());
                    }
                    studio.context_menu = Some((pos, hit_id));
                } else {
                    studio.context_menu = None;
                }
            }

            // Left-click selection
            if resp.clicked()
                && let Some(pos) = resp.interact_pointer_pos()
                && canvas_rect.contains(pos)
            {
                studio.context_menu = None;
                let shift = ctx.input(|i| i.modifiers.shift);
                if let Some(hit_id) = pick_node_at_pos(pos, profile, hit_map, studio) {
                    if shift {
                        studio.toggle_selected(hit_id);
                    } else {
                        studio.select_single(hit_id);
                    }
                } else if !shift {
                    studio.selected_ids.clear();
                }
            }

            // Drag start: resize handle, move node(s), or empty-canvas marquee
            if resp.drag_started_by(egui::PointerButton::Primary)
                && let Some(start_pos) = resp.interact_pointer_pos()
                && canvas_rect.contains(start_pos)
            {
                studio.context_menu = None;
                if let Some((rid, hrect)) = &resize_handle_node
                    && hrect.expand(5.0).contains(start_pos)
                    && let Some(cur_r) = hit_map.rects.get(rid)
                {
                    studio.drag_state = Some(StudioDragState::Resize {
                        node_id: rid.clone(),
                        anchor_pointer: start_pos,
                        initial_size: [cur_r.width().max(16.0), cur_r.height().max(12.0)],
                        resized_any: false,
                    });
                } else if let Some(hit_id) = pick_node_at_pos(start_pos, profile, hit_map, studio) {
                    let shift = ctx.input(|i| i.modifiers.shift);
                    if !studio.is_selected(&hit_id) {
                        if shift {
                            studio.toggle_selected(hit_id);
                        } else {
                            studio.select_single(hit_id);
                        }
                    }
                    // Promote dragged selection to movable targets (if node is in an auto-layout stack,
                    // drag its nearest Free/root ancestor so grabbing a metric inside a Vertical Stack
                    // smoothly drags the whole stack!).
                    let movable_ids = resolve_draggable_ids(&studio.selected_ids, profile);
                    let mut initial_rects = HashMap::new();
                    let mut initial_offsets = HashMap::new();
                    for id in &movable_ids {
                        if let Some(n) = profile.node(id)
                            && !n.locked
                            && let Some(&r) = hit_map.rects.get(id)
                        {
                            initial_rects.insert(id.clone(), r);
                            initial_offsets.insert(id.clone(), n.offset);
                        }
                    }
                    if !initial_offsets.is_empty() {
                        studio.drag_state = Some(StudioDragState::Move {
                            anchor_pointer: start_pos,
                            initial_rects,
                            initial_offsets,
                            moved_any: false,
                        });
                    }
                } else {
                    studio.drag_state = Some(StudioDragState::Marquee {
                        start: start_pos,
                        current: start_pos,
                    });
                }
            }

            // Drag update
            if resp.dragged_by(egui::PointerButton::Primary)
                && let Some(cur_pos) = ctx.input(|i| i.pointer.interact_pos())
            {
                let (alt_held, shift_held) = ctx.input(|i| (i.modifiers.alt, i.modifiers.shift));
                studio.active_guides.clear();

                if let Some(mut drag) = studio.drag_state.take() {
                    match &mut drag {
                        StudioDragState::Move {
                            anchor_pointer,
                            initial_rects,
                            initial_offsets,
                            moved_any,
                        } => {
                            let mut delta = cur_pos - *anchor_pointer;
                            if shift_held {
                                if delta.x.abs() >= delta.y.abs() {
                                    delta.y = 0.0;
                                } else {
                                    delta.x = 0.0;
                                }
                            }
                            if delta.length() > 1.0 && !*moved_any {
                                studio.push_undo(profile);
                                *moved_any = true;
                            }

                            // Compute union bounding box of dragged items for magnetic snapping
                            if let Some(union_init) = union_rects(initial_rects.values().copied()) {
                                let cand = SnapRect::new(
                                    union_init.min.x + delta.x,
                                    union_init.min.y + delta.y,
                                    union_init.width(),
                                    union_init.height(),
                                );
                                let dragged_set: HashSet<&str> =
                                    initial_offsets.keys().map(String::as_str).collect();
                                let targets: Vec<SnapRect> = hit_map
                                    .rects
                                    .iter()
                                    .filter(|(id, _)| {
                                        !dragged_set.contains(id.as_str())
                                            && !dragged_set.iter().any(|d| {
                                                profile.is_ancestor(d, id)
                                                    || profile.is_ancestor(id, d)
                                            })
                                    })
                                    .map(|(_, r)| {
                                        SnapRect::new(r.min.x, r.min.y, r.width(), r.height())
                                    })
                                    .collect();
                                let snap_out = compute_magnetic_snap(
                                    cand,
                                    &targets,
                                    viewport,
                                    &profile.snap,
                                    alt_held,
                                );
                                let shift_x = snap_out.snapped_x - union_init.min.x;
                                let shift_y = snap_out.snapped_y - union_init.min.y;
                                studio.active_guides = snap_out.guides;

                                for (id, init_off) in initial_offsets.iter() {
                                    if let Some(node) = profile.node_mut(id) {
                                        node.offset =
                                            [init_off[0] + shift_x, init_off[1] + shift_y];
                                    }
                                }
                                studio.dirty_workspace = true;
                            }
                        }
                        StudioDragState::Resize {
                            node_id,
                            anchor_pointer,
                            initial_size,
                            resized_any,
                        } => {
                            let delta = cur_pos - *anchor_pointer;
                            if delta.length() > 1.0 && !*resized_any {
                                studio.push_undo(profile);
                                *resized_any = true;
                            }
                            let mut nw = (initial_size[0] + delta.x).clamp(24.0, 1200.0);
                            let mut nh = (initial_size[1] + delta.y).clamp(12.0, 800.0);
                            if profile.snap.grid_enabled
                                && !alt_held
                                && profile.snap.grid_size_px >= 2.0
                            {
                                let g = profile.snap.grid_size_px;
                                nw = (nw / g).round() * g;
                                nh = (nh / g).round() * g;
                            }
                            if let Some(node) = profile.node_mut(node_id) {
                                match &mut node.content {
                                    NodeContent::Widget(WidgetKind::TacticalMap(m)) => {
                                        let side = nw.max(nh).clamp(120.0, 640.0);
                                        m.size_px = side;
                                        node.size = [Some(side), Some(side)];
                                    }
                                    NodeContent::Widget(WidgetKind::ShapeBox { width, height }) => {
                                        *width = nw;
                                        *height = nh;
                                        node.size = [Some(nw), Some(nh)];
                                    }
                                    _ => {
                                        node.size = [Some(nw), Some(nh)];
                                    }
                                }
                                studio.dirty_workspace = true;
                            }
                        }
                        StudioDragState::Marquee { current, .. } => {
                            *current = cur_pos;
                        }
                    }
                    studio.drag_state = Some(drag);
                }
            }

            // Drag release
            if resp.drag_stopped() {
                if let Some(StudioDragState::Marquee { start, current }) = studio.drag_state.take()
                {
                    let sel_r = Rect::from_two_pos(start, current);
                    if sel_r.width() > 4.0 || sel_r.height() > 4.0 {
                        let mut picked = Vec::new();
                        for (id, &r) in &hit_map.rects {
                            if sel_r.intersects(r) {
                                // Prefer leaf widgets or root nodes when marqueeing
                                if profile
                                    .node(id)
                                    .is_some_and(|n| !n.is_group() || n.parent_id.is_none())
                                {
                                    picked.push(id.clone());
                                }
                            }
                        }
                        studio.selected_ids = picked;
                    }
                } else {
                    studio.drag_state = None;
                }
                studio.active_guides.clear();
            }

            // Paint subtle outlines for all visible groups so container hierarchy is visible
            for node in &profile.nodes {
                if !node.is_group() {
                    continue;
                }
                if let Some(&r) = hit_map.rects.get(&node.id)
                    && !studio.is_selected(&node.id)
                {
                    painter.rect_stroke(
                        r.expand(1.0),
                        CornerRadius::same(1),
                        Stroke::new(0.8_f32, rgba_const(154, 188, 208, 52)),
                        egui::StrokeKind::Outside,
                    );
                }
            }

            // Paint hover highlight
            if let Some(hid) = &hovered_id
                && !studio.is_selected(hid)
                && let Some(&r) = hit_map.rects.get(hid)
            {
                painter.rect_stroke(
                    r.expand(1.5),
                    CornerRadius::same(2),
                    Stroke::new(1.1_f32, with_alpha(COLOR_ACCENT, 0.80)),
                    egui::StrokeKind::Outside,
                );
                if let Some(node) = profile.node(hid) {
                    paint_canvas_tag(painter, r.left_top(), &node.name, COLOR_ACCENT);
                }
            }

            // Paint selection outlines, corner brackets, tags & resize handle
            for sid in &studio.selected_ids {
                if let Some(&r) = hit_map.rects.get(sid) {
                    let is_grp = profile.node(sid).is_some_and(HudNode::is_group);
                    let accent = if is_grp {
                        COLOR_GOLD
                    } else {
                        COLOR_UI_ACCENT_BRIGHT
                    };
                    painter.rect_stroke(
                        r.expand(1.5),
                        CornerRadius::same(2),
                        Stroke::new(1.5_f32, accent),
                        egui::StrokeKind::Outside,
                    );
                    paint_corner_brackets(painter, r.expand(1.5), accent);
                    if let Some(node) = profile.node(sid) {
                        let tag = if node.locked {
                            format!("🔒 {}", node.name)
                        } else if is_grp {
                            format!("[Group] {}", node.name)
                        } else {
                            node.name.clone()
                        };
                        paint_canvas_tag(painter, r.left_top(), &tag, accent);
                    }
                }
            }
            if let Some((_, hrect)) = resize_handle_node {
                painter.rect_filled(hrect, CornerRadius::same(1), COLOR_UI_ACCENT_BRIGHT);
                painter.rect_stroke(
                    hrect,
                    CornerRadius::same(1),
                    Stroke::new(1.0_f32, rgba_const(12, 14, 18, 240)),
                    egui::StrokeKind::Outside,
                );
            }

            // Paint marquee selection rectangle
            if let Some(StudioDragState::Marquee { start, current }) = studio.drag_state {
                let mr = Rect::from_two_pos(start, current);
                painter.rect_filled(mr, CornerRadius::ZERO, rgba_const(154, 188, 208, 34));
                painter.rect_stroke(
                    mr,
                    CornerRadius::ZERO,
                    Stroke::new(1.0_f32, COLOR_ACCENT),
                    egui::StrokeKind::Inside,
                );
            }

            // Paint live magnetic snapping guides & gap badges
            if profile.snap.show_guides {
                for guide in &studio.active_guides {
                    paint_snap_guide(painter, *guide);
                }
            }
        });
}

fn pick_node_at_pos(
    pos: Pos2,
    profile: &HudProfile,
    hit_map: &FrameHitMap,
    studio: &HudStudioState,
) -> Option<String> {
    // Prefer leaf widgets first (topmost in paint order), then groups.
    let mut group_hit: Option<String> = None;
    for id in hit_map.order.iter().rev() {
        if let Some(&r) = hit_map.rects.get(id)
            && r.expand(3.0).contains(pos)
            && let Some(node) = profile.node(id)
        {
            if node.is_group() {
                if studio.is_selected(id) {
                    return Some(id.clone());
                }
                if group_hit.is_none() {
                    group_hit = Some(id.clone());
                }
            } else {
                return Some(id.clone());
            }
        }
    }
    group_hit
}

fn resolve_draggable_ids(selected: &[String], profile: &HudProfile) -> Vec<String> {
    let mut out = Vec::new();
    for id in selected {
        let mut target = id.clone();
        while let Some(node) = profile.node(&target) {
            let Some(pid) = &node.parent_id else {
                break;
            };
            let parent_is_free = profile.node(pid).is_some_and(|p| {
                matches!(p.content, NodeContent::Group(ref g) if matches!(g.layout, GroupLayoutMode::Free))
            });
            if parent_is_free {
                break;
            }
            target.clone_from(pid);
        }
        if !out.contains(&target) {
            out.push(target);
        }
    }
    out
}

fn single_selected_resize_handle(
    profile: &HudProfile,
    hit_map: &FrameHitMap,
    studio: &HudStudioState,
) -> Option<(String, Rect)> {
    if studio.selected_ids.len() != 1 {
        return None;
    }
    let id = &studio.selected_ids[0];
    let node = profile.node(id)?;
    if node.locked {
        return None;
    }
    let r = hit_map.rects.get(id)?;
    let handle = Rect::from_center_size(r.right_bottom() + Vec2::new(1.5, 1.5), Vec2::splat(7.0));
    Some((id.clone(), handle))
}

fn union_rects(mut iter: impl Iterator<Item = Rect>) -> Option<Rect> {
    let mut acc = iter.next()?;
    for r in iter {
        acc = acc.union(r);
    }
    Some(acc)
}

fn hit_map_to_snap_rects(hit_map: &FrameHitMap) -> HashMap<String, SnapRect> {
    hit_map
        .rects
        .iter()
        .map(|(k, r)| {
            (
                k.clone(),
                SnapRect::new(r.min.x, r.min.y, r.width(), r.height()),
            )
        })
        .collect()
}

fn paint_corner_brackets(painter: &egui::Painter, rect: Rect, color: Color32) {
    let b = 6.0_f32.min(rect.width() * 0.25).min(rect.height() * 0.25);
    let st = Stroke::new(1.8_f32, color);
    let tl = rect.left_top();
    let tr = rect.right_top();
    let bl = rect.left_bottom();
    let br = rect.right_bottom();
    painter.line_segment([tl, tl + Vec2::new(b, 0.0)], st);
    painter.line_segment([tl, tl + Vec2::new(0.0, b)], st);
    painter.line_segment([tr, tr + Vec2::new(-b, 0.0)], st);
    painter.line_segment([tr, tr + Vec2::new(0.0, b)], st);
    painter.line_segment([bl, bl + Vec2::new(b, 0.0)], st);
    painter.line_segment([bl, bl + Vec2::new(0.0, -b)], st);
    painter.line_segment([br, br + Vec2::new(-b, 0.0)], st);
    painter.line_segment([br, br + Vec2::new(0.0, -b)], st);
}

fn paint_canvas_tag(painter: &egui::Painter, top_left: Pos2, label: &str, accent: Color32) {
    let galley = painter.layout_no_wrap(label.to_owned(), font_accent(10.0), COLOR_TEXT_BRIGHT);
    let tag_h = 15.0;
    let tag_w = galley.size().x + 10.0;
    let tag_r = Rect::from_min_size(
        Pos2::new(
            top_left.x,
            (top_left.y - tag_h - 2.0).max(TOOLBAR_HEIGHT + 2.0),
        ),
        Vec2::new(tag_w, tag_h),
    );
    painter.rect_filled(tag_r, CornerRadius::same(2), rgba_const(14, 16, 19, 235));
    painter.rect_stroke(
        tag_r,
        CornerRadius::same(2),
        Stroke::new(1.0_f32, with_alpha(accent, 0.7)),
        egui::StrokeKind::Inside,
    );
    painter.galley(
        Pos2::new(tag_r.min.x + 5.0, tag_r.center().y - galley.size().y * 0.5),
        galley,
        COLOR_TEXT_BRIGHT,
    );
}

fn paint_snap_guide(painter: &egui::Painter, guide: SnapGuide) {
    let cyan = Color32::from_rgb(76, 224, 245);
    let gold = COLOR_GOLD;
    match guide {
        SnapGuide::VerticalLine {
            x,
            y0,
            y1,
            is_viewport,
        } => {
            let col = if is_viewport { gold } else { cyan };
            painter.line_segment(
                [Pos2::new(x, y0), Pos2::new(x, y1)],
                Stroke::new(1.1_f32, col),
            );
        }
        SnapGuide::HorizontalLine {
            y,
            x0,
            x1,
            is_viewport,
        } => {
            let col = if is_viewport { gold } else { cyan };
            painter.line_segment(
                [Pos2::new(x0, y), Pos2::new(x1, y)],
                Stroke::new(1.1_f32, col),
            );
        }
        SnapGuide::HorizontalGap { x0, x1, y, gap_px } => {
            painter.line_segment(
                [Pos2::new(x0, y), Pos2::new(x1, y)],
                Stroke::new(1.5_f32, gold),
            );
            painter.line_segment(
                [Pos2::new(x0, y - 4.0), Pos2::new(x0, y + 4.0)],
                Stroke::new(1.0_f32, gold),
            );
            painter.line_segment(
                [Pos2::new(x1, y - 4.0), Pos2::new(x1, y + 4.0)],
                Stroke::new(1.0_f32, gold),
            );
            let mid = Pos2::new(f32::midpoint(x0, x1), y - 9.0);
            let g = painter.layout_no_wrap(format!("{gap_px:.0}px"), font_mono(9.5), gold);
            let bg = Rect::from_center_size(mid, g.size() + Vec2::new(6.0, 2.0));
            painter.rect_filled(bg, CornerRadius::same(1), rgba_const(14, 16, 19, 230));
            painter.galley(bg.min + Vec2::new(3.0, 1.0), g, gold);
        }
        SnapGuide::VerticalGap { y0, y1, x, gap_px } => {
            painter.line_segment(
                [Pos2::new(x, y0), Pos2::new(x, y1)],
                Stroke::new(1.5_f32, gold),
            );
            painter.line_segment(
                [Pos2::new(x - 4.0, y0), Pos2::new(x + 4.0, y0)],
                Stroke::new(1.0_f32, gold),
            );
            painter.line_segment(
                [Pos2::new(x - 4.0, y1), Pos2::new(x + 4.0, y1)],
                Stroke::new(1.0_f32, gold),
            );
            let mid = Pos2::new(x + 18.0, f32::midpoint(y0, y1));
            let g = painter.layout_no_wrap(format!("{gap_px:.0}px"), font_mono(9.5), gold);
            let bg = Rect::from_center_size(mid, g.size() + Vec2::new(6.0, 2.0));
            painter.rect_filled(bg, CornerRadius::same(1), rgba_const(14, 16, 19, 230));
            painter.galley(bg.min + Vec2::new(3.0, 1.0), g, gold);
        }
    }
}

// ===========================================================================
// Top Studio Toolbar
// ===========================================================================

#[allow(clippy::too_many_arguments)]
fn render_studio_toolbar(
    ctx: &egui::Context,
    workspace: &mut HudWorkspace,
    hit_map: &FrameHitMap,
    viewport: [f32; 2],
    layout_editor: &mut bool,
    studio: &mut HudStudioState,
    actions: &mut Vec<UiAction>,
) -> Rect {
    let screen = ctx.screen_rect();
    let bar_rect = Rect::from_min_size(screen.min, Vec2::new(screen.width(), TOOLBAR_HEIGHT));

    egui::Area::new(egui::Id::new("hud_studio_top_toolbar"))
        .fixed_pos(bar_rect.min)
        .movable(false)
        .constrain(false)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            let p = ui.painter();
            p.rect_filled(
                bar_rect,
                CornerRadius::ZERO,
                with_alpha(BG_MODAL_HEADER, 0.96),
            );
            p.line_segment(
                [
                    Pos2::new(bar_rect.min.x, bar_rect.max.y),
                    Pos2::new(bar_rect.max.x, bar_rect.max.y),
                ],
                Stroke::new(1.0_f32, BORDER_RULE),
            );

            ui.allocate_ui_with_layout(
                bar_rect.size(),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.add_space(10.0);
                    ui.spacing_mut().item_spacing.x = 6.0;

                    ui.label(rt_accent("HUD STUDIO", 12.5, COLOR_TEXT_BRIGHT));
                    ui.label(rt_ui("|", 11.5, COLOR_DIM));

                    // Active profile selector button (opens lightweight inline popover)
                    let active_name = workspace.active_profile().name.clone();
                    let prof_btn = wt_small_button(
                        ui,
                        &format!("Profile: {active_name} v"),
                        WtButtonTone::Standard,
                    );
                    if prof_btn.clicked() {
                        studio.profile_picker_open = !studio.profile_picker_open;
                        studio.template_picker_open = false;
                    }
                    if studio.profile_picker_open {
                        render_profile_popover(
                            ctx,
                            prof_btn.rect.left_bottom() + Vec2::new(0.0, 2.0),
                            workspace,
                            studio,
                        );
                    }

                    let tmpl_btn = wt_small_button(ui, "Templates v", WtButtonTone::Standard);
                    if tmpl_btn.clicked() {
                        studio.template_picker_open = !studio.template_picker_open;
                        studio.profile_picker_open = false;
                    }
                    if studio.template_picker_open {
                        render_template_popover(
                            ctx,
                            tmpl_btn.rect.left_bottom() + Vec2::new(0.0, 2.0),
                            workspace,
                            studio,
                        );
                    }

                    if wt_small_button(ui, "JSON", WtButtonTone::Standard)
                        .on_hover_text("Import or export profile JSON")
                        .clicked()
                    {
                        studio.json_buffer = workspace
                            .active_profile()
                            .to_share_json()
                            .unwrap_or_default();
                        studio.json_status = None;
                        studio.json_modal_open = true;
                    }

                    ui.label(rt_ui("|", 11.5, COLOR_DIM));

                    // Preview mode switcher
                    let prev_opts = [
                        (StudioPreviewMode::Auto, "Auto", false),
                        (StudioPreviewMode::Air, "Air", false),
                        (StudioPreviewMode::Ground, "Tank", false),
                        (StudioPreviewMode::Heli, "Heli", false),
                        (StudioPreviewMode::Hangar, "Hangar", false),
                        (StudioPreviewMode::LiveOnly, "Live", false),
                    ];
                    wt_segmented_control(ui, &mut studio.simulator.preview_mode, &prev_opts);

                    ui.label(rt_ui("|", 11.5, COLOR_DIM));

                    let profile = workspace.active_profile_mut();
                    if wt_toggle_chip(ui, &mut profile.snap.magnetic_enabled, "Snap") {
                        studio.dirty_workspace = true;
                    }
                    if wt_toggle_chip(ui, &mut profile.snap.grid_enabled, "Grid") {
                        studio.dirty_workspace = true;
                    }
                    wt_toggle_chip(ui, &mut studio.show_hidden_widgets, "All");

                    ui.label(rt_ui("|", 11.5, COLOR_DIM));

                    let has_sel = !studio.selected_ids.is_empty();
                    let is_single_group = studio.selected_ids.len() == 1
                        && profile
                            .node(&studio.selected_ids[0])
                            .is_some_and(HudNode::is_group);

                    if wt_small_button_enabled(ui, has_sel, "Group", WtButtonTone::Standard)
                        .on_hover_text("Wrap selected elements into a Group (Ctrl+G)")
                        .clicked()
                    {
                        studio.push_undo(profile);
                        let snap_rects = hit_map_to_snap_rects(hit_map);
                        if let Some(gid) = profile.group_nodes(
                            &studio.selected_ids,
                            &snap_rects,
                            viewport,
                            GroupLayoutMode::Free,
                        ) {
                            studio.select_single(gid);
                            studio.dirty_workspace = true;
                        }
                    }
                    if is_single_group
                        && wt_small_button(ui, "Ungroup", WtButtonTone::Standard)
                            .on_hover_text(
                                "Dissolve group keeping element positions (Ctrl+Shift+G)",
                            )
                            .clicked()
                    {
                        studio.push_undo(profile);
                        let gid = studio.selected_ids[0].clone();
                        let snap_rects = hit_map_to_snap_rects(hit_map);
                        studio.selected_ids = profile.ungroup_node(&gid, &snap_rects, viewport);
                        studio.dirty_workspace = true;
                    }
                    if wt_small_button_enabled(
                        ui,
                        !studio.undo_stack.is_empty(),
                        "Undo",
                        WtButtonTone::Standard,
                    )
                    .on_hover_text("Undo (Ctrl+Z)")
                    .clicked()
                    {
                        let _ = studio.undo(profile);
                    }
                    if wt_small_button_enabled(
                        ui,
                        !studio.redo_stack.is_empty(),
                        "Redo",
                        WtButtonTone::Standard,
                    )
                    .on_hover_text("Redo (Ctrl+Y)")
                    .clicked()
                    {
                        let _ = studio.redo(profile);
                    }

                    // Right-side controls: Drawers + Settings + Done
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(10.0);
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if wt_small_button(ui, "Done", WtButtonTone::PrimaryBlue)
                            .on_hover_text("Save HUD layout & return to game")
                            .clicked()
                        {
                            *layout_editor = false;
                            actions.push(UiAction::SaveHudWorkspace);
                            actions.push(UiAction::CloseEditMode);
                        }
                        if wt_small_button(ui, "Settings", WtButtonTone::Standard)
                            .on_hover_text("Return to Settings modal")
                            .clicked()
                        {
                            *layout_editor = false;
                            actions.push(UiAction::SaveHudWorkspaceQuiet);
                        }
                        wt_toggle_chip(ui, &mut studio.show_right_drawer, "Inspector");
                        wt_toggle_chip(ui, &mut studio.show_left_drawer, "Palette");
                    });
                },
            );
        });

    bar_rect
}

fn render_profile_popover(
    ctx: &egui::Context,
    pos: Pos2,
    workspace: &mut HudWorkspace,
    studio: &mut HudStudioState,
) {
    egui::Area::new(egui::Id::new("studio_profile_popover"))
        .fixed_pos(pos)
        .order(egui::Order::Tooltip)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(BG_SETTINGS_CARD)
                .stroke(Stroke::new(1.0_f32, BORDER_PANEL))
                .corner_radius(CornerRadius::same(2))
                .inner_margin(egui::Margin::same(6))
                .show(ui, |ui| {
                    ui.set_min_width(210.0);
                    ui.spacing_mut().item_spacing.y = 3.0;
                    let active_id = workspace.active_profile_id.clone();
                    let mut switch_to = None;
                    let mut delete_id = None;
                    let count = workspace.profiles.len();
                    for p in &workspace.profiles {
                        let is_cur = p.id == active_id;
                        ui.horizontal(|ui| {
                            let tone = if is_cur {
                                WtButtonTone::PrimaryBlue
                            } else {
                                WtButtonTone::Standard
                            };
                            if wt_small_button(ui, &p.name, tone).clicked() {
                                switch_to = Some(p.id.clone());
                            }
                            if count > 1
                                && wt_small_button(ui, "X", WtButtonTone::GhostDanger).clicked()
                            {
                                delete_id = Some(p.id.clone());
                            }
                        });
                    }
                    if let Some(id) = switch_to {
                        workspace.active_profile_id = id;
                        studio.selected_ids.clear();
                        studio.undo_stack.clear();
                        studio.redo_stack.clear();
                        studio.profile_picker_open = false;
                        studio.dirty_workspace = true;
                    }
                    if let Some(id) = delete_id {
                        workspace.profiles.retain(|p| p.id != id);
                        workspace.sanitize();
                        studio.selected_ids.clear();
                        studio.dirty_workspace = true;
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        if wt_small_button(ui, "+ Duplicate Active", WtButtonTone::Standard)
                            .clicked()
                        {
                            let mut copy = workspace.active_profile().clone();
                            copy.id = format!("{}_copy_{}", copy.id, workspace.profiles.len() + 1);
                            copy.name = format!("{} Copy", copy.name);
                            let new_id = copy.id.clone();
                            workspace.profiles.push(copy);
                            workspace.active_profile_id = new_id;
                            studio.profile_picker_open = false;
                            studio.dirty_workspace = true;
                        }
                        if wt_small_button(ui, "Close", WtButtonTone::Standard).clicked() {
                            studio.profile_picker_open = false;
                        }
                    });
                });
        });
}

fn render_template_popover(
    ctx: &egui::Context,
    pos: Pos2,
    workspace: &mut HudWorkspace,
    studio: &mut HudStudioState,
) {
    egui::Area::new(egui::Id::new("studio_template_popover"))
        .fixed_pos(pos)
        .order(egui::Order::Tooltip)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(BG_SETTINGS_CARD)
                .stroke(Stroke::new(1.0_f32, BORDER_PANEL))
                .corner_radius(CornerRadius::same(2))
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.set_min_width(270.0);
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.label(rt_accent("Load Factory Template", 12.0, COLOR_TEXT_BRIGHT));
                    for tmpl in builtin_templates() {
                        ui.horizontal(|ui| {
                            if wt_small_button(ui, "Replace", WtButtonTone::Standard).clicked() {
                                let cur_id = workspace.active_profile().id.clone();
                                studio.push_undo(workspace.active_profile());
                                let mut next = tmpl.clone();
                                next.id = cur_id;
                                *workspace.active_profile_mut() = next;
                                studio.selected_ids.clear();
                                studio.template_picker_open = false;
                                studio.dirty_workspace = true;
                            }
                            if wt_small_button(ui, "+ New", WtButtonTone::Standard).clicked() {
                                let mut next = tmpl.clone();
                                next.id = format!("{}_{}", next.id, workspace.profiles.len() + 1);
                                let new_id = next.id.clone();
                                workspace.profiles.push(next);
                                workspace.active_profile_id = new_id;
                                studio.selected_ids.clear();
                                studio.template_picker_open = false;
                                studio.dirty_workspace = true;
                            }
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                ui.label(rt_ui(&tmpl.name, 11.5, COLOR_TEXT));
                                ui.label(rt_micro(&tmpl.description, 9.5, COLOR_MUTED));
                            });
                        });
                    }
                    if wt_small_button(ui, "Close", WtButtonTone::Standard).clicked() {
                        studio.template_picker_open = false;
                    }
                });
        });
}

// ===========================================================================
// Left Drawer: Atomic Widget Palette (50+) & Hierarchical Layer Tree
// ===========================================================================

fn render_left_drawer(
    ctx: &egui::Context,
    screen: Rect,
    profile: &mut HudProfile,
    viewport: [f32; 2],
    studio: &mut HudStudioState,
) -> Rect {
    let drawer_r = Rect::from_min_max(
        Pos2::new(screen.min.x, screen.min.y + TOOLBAR_HEIGHT),
        Pos2::new(screen.min.x + LEFT_DRAWER_W, screen.max.y),
    );

    egui::Area::new(egui::Id::new("hud_studio_left_drawer"))
        .fixed_pos(drawer_r.min)
        .movable(false)
        .constrain(false)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            let p = ui.painter();
            p.rect_filled(drawer_r, CornerRadius::ZERO, with_alpha(BG_SIDEBAR, 0.95));
            p.line_segment(
                [
                    Pos2::new(drawer_r.max.x, drawer_r.min.y),
                    Pos2::new(drawer_r.max.x, drawer_r.max.y),
                ],
                Stroke::new(1.0_f32, BORDER_RULE),
            );

            ui.allocate_ui_with_layout(
                drawer_r.size(),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    egui::Frame::new()
                        .fill(Color32::TRANSPARENT)
                        .inner_margin(egui::Margin::symmetric(8, 8))
                        .show(ui, |ui| {
                            ui.set_min_width(LEFT_DRAWER_W - 16.0);
                            ui.set_max_width(LEFT_DRAWER_W - 16.0);
                            ui.spacing_mut().item_spacing.y = 6.0;

                            let tab_opts = [
                                (StudioLeftTab::Widgets, "Widgets", false),
                                (StudioLeftTab::Layers, "Layers", false),
                            ];
                            wt_segmented_control(ui, &mut studio.left_tab, &tab_opts);

                            match studio.left_tab {
                                StudioLeftTab::Widgets => {
                                    render_widget_palette(
                                        ui,
                                        drawer_r.height() - 50.0,
                                        profile,
                                        viewport,
                                        studio,
                                    );
                                }
                                StudioLeftTab::Layers => {
                                    render_layers_tree(
                                        ui,
                                        drawer_r.height() - 50.0,
                                        profile,
                                        studio,
                                    );
                                }
                            }
                        });
                },
            );
        });

    drawer_r
}

fn render_widget_palette(
    ui: &mut egui::Ui,
    avail_h: f32,
    profile: &mut HudProfile,
    viewport: [f32; 2],
    studio: &mut HudStudioState,
) {
    wt_text_input(
        ui,
        &mut studio.widget_search,
        "Search 50+ atomic widgets...",
        LEFT_DRAWER_W - 20.0,
    );

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(3.0, 3.0);
        let mut all_sel = studio.widget_category.is_none();
        if wt_toggle_chip(ui, &mut all_sel, "All") {
            studio.widget_category = None;
        }
        for cat in CatalogCategory::ALL {
            let mut active = studio.widget_category == Some(cat);
            if wt_toggle_chip(ui, &mut active, short_cat_label(cat)) {
                studio.widget_category = if active { Some(cat) } else { None };
            }
        }
    });

    let q = studio.widget_search.trim().to_ascii_lowercase();
    let target_group = studio
        .selected_ids
        .first()
        .filter(|id| profile.node(id).is_some_and(HudNode::is_group))
        .cloned();

    if let Some(gid) = &target_group
        && let Some(gn) = profile.node(gid)
    {
        ui.label(rt_micro(
            format!("Spawning into group: {}", gn.name),
            10.0,
            COLOR_GOLD,
        ));
    }

    egui::ScrollArea::vertical()
        .id_salt("studio_widget_palette_scroll")
        .max_height((avail_h - 108.0).max(120.0))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            for entry in widget_catalog() {
                if let Some(cat) = studio.widget_category
                    && entry.category != cat
                {
                    continue;
                }
                if !q.is_empty()
                    && !entry.name.to_ascii_lowercase().contains(&q)
                    && !entry.description.to_ascii_lowercase().contains(&q)
                    && !entry.key.to_ascii_lowercase().contains(&q)
                {
                    continue;
                }

                let (row_r, resp) =
                    ui.allocate_exact_size(Vec2::new(LEFT_DRAWER_W - 24.0, 34.0), Sense::click());
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if ui.is_rect_visible(row_r) {
                    let p = ui.painter();
                    let bg = if resp.hovered() {
                        BG_NAV_ACTIVE
                    } else {
                        BG_BADGE_SUBTLE
                    };
                    p.rect_filled(row_r, CornerRadius::same(2), bg);
                    p.rect_stroke(
                        row_r,
                        CornerRadius::same(2),
                        Stroke::new(
                            1.0_f32,
                            if resp.hovered() {
                                COLOR_UI_ACCENT
                            } else {
                                BORDER_WELL_SUBTLE
                            },
                        ),
                        egui::StrokeKind::Inside,
                    );
                    let clip = p.with_clip_rect(row_r.shrink(4.0));
                    clip.text(
                        Pos2::new(row_r.min.x + 7.0, row_r.min.y + 10.0),
                        Align2::LEFT_CENTER,
                        entry.name,
                        font_accent(11.5),
                        COLOR_TEXT_BRIGHT,
                    );
                    clip.text(
                        Pos2::new(row_r.min.x + 7.0, row_r.min.y + 24.0),
                        Align2::LEFT_CENTER,
                        entry.description,
                        font_ui(9.5),
                        COLOR_MUTED,
                    );
                    p.text(
                        Pos2::new(row_r.max.x - 10.0, row_r.center().y),
                        Align2::CENTER_CENTER,
                        "+",
                        font_accent(14.0),
                        if resp.hovered() {
                            COLOR_OK
                        } else {
                            COLOR_MUTED
                        },
                    );
                }
                if resp.clicked() {
                    studio.push_undo(profile);
                    let mut node = (entry.build)();
                    node.id = profile.next_unique_id(&node.id);
                    node.order = i32::try_from(profile.nodes.len()).unwrap_or(0);
                    if let Some(gid) = &target_group {
                        node.parent_id = Some(gid.clone());
                        node.anchor = Anchor9::TopLeft;
                        node.offset = [10.0, 10.0];
                    } else {
                        node.anchor = Anchor9::TopLeft;
                        node.offset = [
                            (viewport[0] * 0.5 - 60.0).max(LEFT_DRAWER_W + 24.0),
                            (viewport[1] * 0.45).max(TOOLBAR_HEIGHT + 40.0),
                        ];
                    }
                    let nid = node.id.clone();
                    profile.nodes.push(node);
                    profile.sanitize();
                    studio.select_single(nid);
                    studio.dirty_workspace = true;
                }
            }
        });
}

fn short_cat_label(cat: CatalogCategory) -> &'static str {
    match cat {
        CatalogCategory::Telemetry => "Telem",
        CatalogCategory::Gauges => "Gauges",
        CatalogCategory::Alerts => "Alerts",
        CatalogCategory::BattleForce => "Force",
        CatalogCategory::EnemyIntel => "Scout",
        CatalogCategory::Squadron => "Squad",
        CatalogCategory::Map => "Map",
        CatalogCategory::CalloutsFeed => "Feed",
        CatalogCategory::Hangar => "Hangar",
        CatalogCategory::CustomDecor => "Custom",
    }
}

fn render_layers_tree(
    ui: &mut egui::Ui,
    avail_h: f32,
    profile: &mut HudProfile,
    studio: &mut HudStudioState,
) {
    ui.label(rt_micro(
        format!("{} elements in profile", profile.nodes.len()),
        10.5,
        COLOR_MUTED,
    ));

    let mut toggle_enabled: Option<String> = None;
    let mut toggle_locked: Option<String> = None;
    let mut unparent_id: Option<String> = None;
    let mut move_order: Option<(String, i32)> = None;
    let mut click_select: Option<(String, bool)> = None;

    let root_indices = profile.root_indices();
    egui::ScrollArea::vertical()
        .id_salt("studio_layers_tree_scroll")
        .max_height((avail_h - 32.0).max(120.0))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.5;
            for ri in root_indices {
                render_layer_row_recursive(
                    ui,
                    profile,
                    ri,
                    0,
                    studio,
                    &mut toggle_enabled,
                    &mut toggle_locked,
                    &mut unparent_id,
                    &mut move_order,
                    &mut click_select,
                );
            }
        });

    if let Some((id, shift)) = click_select {
        if shift {
            studio.toggle_selected(id);
        } else {
            studio.select_single(id);
        }
    }
    if let Some(id) = toggle_enabled {
        studio.push_undo(profile);
        if let Some(n) = profile.node_mut(&id) {
            n.enabled = !n.enabled;
            studio.dirty_workspace = true;
        }
    }
    if let Some(id) = toggle_locked {
        studio.push_undo(profile);
        if let Some(n) = profile.node_mut(&id) {
            n.locked = !n.locked;
            studio.dirty_workspace = true;
        }
    }
    if let Some(id) = unparent_id {
        studio.push_undo(profile);
        if profile.reparent_node(&id, None) {
            studio.dirty_workspace = true;
        }
    }
    if let Some((id, delta)) = move_order {
        studio.push_undo(profile);
        if let Some(n) = profile.node_mut(&id) {
            n.order += delta;
            studio.dirty_workspace = true;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_layer_row_recursive(
    ui: &mut egui::Ui,
    profile: &HudProfile,
    idx: usize,
    depth: usize,
    studio: &HudStudioState,
    toggle_enabled: &mut Option<String>,
    toggle_locked: &mut Option<String>,
    unparent_id: &mut Option<String>,
    move_order: &mut Option<(String, i32)>,
    click_select: &mut Option<(String, bool)>,
) {
    let node = &profile.nodes[idx];
    let selected = studio.is_selected(&node.id);
    #[allow(clippy::cast_precision_loss)]
    let indent = (depth as f32 * 12.0).min(48.0);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        if indent > 0.5 {
            ui.add_space(indent);
        }
        let btn_w = (LEFT_DRAWER_W - 26.0 - indent - 64.0).max(60.0);
        let (r, resp) = ui.allocate_exact_size(Vec2::new(btn_w, 21.0), Sense::click());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if ui.is_rect_visible(r) {
            let p = ui.painter();
            let bg = if selected {
                BG_NAV_ACTIVE
            } else if resp.hovered() {
                BG_NAV_HOVER
            } else {
                Color32::TRANSPARENT
            };
            if bg != Color32::TRANSPARENT {
                p.rect_filled(r, CornerRadius::same(1), bg);
            }
            if selected {
                p.rect_filled(
                    Rect::from_min_max(r.min, Pos2::new(r.min.x + 2.0, r.max.y)),
                    CornerRadius::ZERO,
                    if node.is_group() {
                        COLOR_GOLD
                    } else {
                        COLOR_UI_ACCENT_BRIGHT
                    },
                );
            }
            let prefix = if node.is_group() { "▸ " } else { "• " };
            let col = if !node.enabled {
                COLOR_DIM
            } else if selected {
                COLOR_TEXT_BRIGHT
            } else if node.is_group() {
                COLOR_GOLD
            } else {
                COLOR_TEXT
            };
            p.with_clip_rect(r).text(
                Pos2::new(r.min.x + 5.0, r.center().y),
                Align2::LEFT_CENTER,
                format!("{prefix}{}", node.name),
                font_ui(11.0),
                col,
            );
        }
        if resp.clicked() {
            *click_select = Some((node.id.clone(), ui.ctx().input(|i| i.modifiers.shift)));
        }

        let eye_lbl = if node.enabled { "O" } else { "-" };
        if tiny_icon_btn(
            ui,
            eye_lbl,
            if node.enabled { COLOR_OK } else { COLOR_DIM },
            "Show / Hide",
        ) {
            *toggle_enabled = Some(node.id.clone());
        }
        let lock_lbl = if node.locked { "L" } else { "U" };
        if tiny_icon_btn(
            ui,
            lock_lbl,
            if node.locked { COLOR_WARN } else { COLOR_DIM },
            "Lock / Unlock",
        ) {
            *toggle_locked = Some(node.id.clone());
        }
        if tiny_icon_btn(ui, "^", COLOR_MUTED, "Move Up") {
            *move_order = Some((node.id.clone(), -2));
        }
        if node.parent_id.is_some() && tiny_icon_btn(ui, "<", COLOR_ACCENT, "Move out of group") {
            *unparent_id = Some(node.id.clone());
        }
    });

    if node.is_group() {
        for ci in profile.child_indices(&node.id) {
            render_layer_row_recursive(
                ui,
                profile,
                ci,
                depth + 1,
                studio,
                toggle_enabled,
                toggle_locked,
                unparent_id,
                move_order,
                click_select,
            );
        }
    }
}

fn tiny_icon_btn(ui: &mut egui::Ui, lbl: &str, col: Color32, tip: &str) -> bool {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(15.0, 18.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        ui.painter()
            .rect_filled(r, CornerRadius::same(1), BG_NAV_ACTIVE);
    }
    ui.painter()
        .text(r.center(), Align2::CENTER_CENTER, lbl, font_mono(10.0), col);
    resp.on_hover_text(tip).clicked()
}

// ===========================================================================
// Right Drawer: Context-Aware Inspector (Data | Style | Layout | Rules)
// ===========================================================================

#[allow(clippy::too_many_arguments)]
fn render_right_inspector(
    ctx: &egui::Context,
    screen: Rect,
    preview_snap: &AppSnapshot,
    profile: &mut HudProfile,
    hit_map: &FrameHitMap,
    viewport: [f32; 2],
    formula_cache: &mut FormulaCache,
    time_sec: f64,
    studio: &mut HudStudioState,
) -> Rect {
    let drawer_r = Rect::from_min_max(
        Pos2::new(screen.max.x - RIGHT_DRAWER_W, screen.min.y + TOOLBAR_HEIGHT),
        screen.max,
    );

    egui::Area::new(egui::Id::new("hud_studio_right_inspector"))
        .fixed_pos(drawer_r.min)
        .movable(false)
        .constrain(false)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            let p = ui.painter();
            p.rect_filled(drawer_r, CornerRadius::ZERO, with_alpha(BG_MODAL_CANVAS, 0.96));
            p.line_segment(
                [Pos2::new(drawer_r.min.x, drawer_r.min.y), Pos2::new(drawer_r.min.x, drawer_r.max.y)],
                Stroke::new(1.0_f32, BORDER_RULE),
            );

            ui.allocate_ui_with_layout(
                drawer_r.size(),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    egui::Frame::new()
                        .fill(Color32::TRANSPARENT)
                        .inner_margin(egui::Margin::symmetric(10, 8))
                        .show(ui, |ui| {
                            let inner_w = RIGHT_DRAWER_W - 20.0;
                            ui.set_min_width(inner_w);
                            ui.set_max_width(inner_w);
                            ui.spacing_mut().item_spacing.y = 6.0;

                            let tabs = [
                                (StudioInspectorTab::Data, "Data", false),
                                (StudioInspectorTab::Style, "Style", false),
                                (StudioInspectorTab::Layout, "Layout", false),
                                (StudioInspectorTab::Rules, "Rules", false),
                            ];
                            wt_segmented_control(ui, &mut studio.inspector_tab, &tabs);

                            let sim_snap = studio.simulator.clone();
                            let mut eval_ctx = HudEvalContext::new(preview_snap, time_sec, Some(&sim_snap));
                            eval_ctx.populate_widget_values(profile, formula_cache);

                            let numeric_widgets: Vec<String> = profile
                                .nodes
                                .iter()
                                .filter(|n| {
                                    matches!(&n.content, NodeContent::Widget(k) if k.primary_value_expr().is_some())
                                })
                                .map(|n| n.id.clone())
                                .collect();

                            egui::ScrollArea::vertical()
                                .id_salt("studio_inspector_scroll")
                                .max_height((drawer_r.height() - 46.0).max(160.0))
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    ui.set_min_width(inner_w - 4.0);
                                    ui.set_max_width(inner_w - 4.0);
                                    ui.spacing_mut().item_spacing.y = 6.0;

                                    if studio.selected_ids.is_empty() {
                                        render_profile_overview_inspector(ui, profile, studio);
                                    } else if studio.selected_ids.len() > 1 {
                                        render_multi_select_inspector(ui, profile, hit_map, viewport, studio);
                                    } else {
                                        let sel_id = studio.selected_ids[0].clone();
                                        let self_val = eval_ctx.get_widget_val(&sel_id);
                                        match studio.inspector_tab {
                                            StudioInspectorTab::Data => {
                                                render_inspector_data(ui, profile, &sel_id, &eval_ctx, formula_cache, studio);
                                            }
                                            StudioInspectorTab::Style => {
                                                render_inspector_style(
                                                    ui,
                                                    profile,
                                                    &sel_id,
                                                    &eval_ctx,
                                                    self_val,
                                                    formula_cache,
                                                    &numeric_widgets,
                                                    studio,
                                                );
                                            }
                                            StudioInspectorTab::Layout => {
                                                render_inspector_layout(ui, profile, &sel_id, hit_map, viewport, studio);
                                            }
                                            StudioInspectorTab::Rules => {
                                                render_inspector_rules(ui, profile, &sel_id, &eval_ctx, self_val, formula_cache, studio);
                                            }
                                        }
                                    }
                                });
                        });
                },
            );
        });

    drawer_r
}

fn render_profile_overview_inspector(
    ui: &mut egui::Ui,
    profile: &mut HudProfile,
    studio: &mut HudStudioState,
) {
    inspector_heading(ui, "Profile Settings");
    ui.label(rt_micro(
        "Click any widget or group on the canvas (or Layers) to edit its formulas, gradients, colors, and opacity.",
        10.5,
        COLOR_MUTED,
    ));

    ui.horizontal(|ui| {
        ui.label(rt_ui("Name", 11.5, COLOR_LABEL));
        if wt_text_input(ui, &mut profile.name, "Profile name", 210.0).changed() {
            studio.dirty_workspace = true;
        }
    });

    ui.horizontal(|ui| {
        ui.label(rt_ui("Master opacity", 11.5, COLOR_LABEL));
        let lbl = format!("{:.0}%", profile.master_opacity * 100.0);
        if wt_slider_f32(
            ui,
            &mut profile.master_opacity,
            0.10..=1.0,
            Some(0.01),
            &lbl,
            175.0,
        )
        .changed()
        {
            studio.dirty_workspace = true;
        }
    });

    render_snap_settings_section(ui, profile, studio);
    render_live_simulator_section(ui, studio);
}

fn render_multi_select_inspector(
    ui: &mut egui::Ui,
    profile: &mut HudProfile,
    hit_map: &FrameHitMap,
    viewport: [f32; 2],
    studio: &mut HudStudioState,
) {
    let n = studio.selected_ids.len();
    inspector_heading(ui, &format!("{n} Elements Selected"));

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
        if wt_small_button(ui, "Group Free", WtButtonTone::PrimaryBlue).clicked() {
            studio.push_undo(profile);
            let sr = hit_map_to_snap_rects(hit_map);
            if let Some(gid) =
                profile.group_nodes(&studio.selected_ids, &sr, viewport, GroupLayoutMode::Free)
            {
                studio.select_single(gid);
                studio.dirty_workspace = true;
            }
        }
        if wt_small_button(ui, "Group Vertical", WtButtonTone::Standard).clicked() {
            studio.push_undo(profile);
            let sr = hit_map_to_snap_rects(hit_map);
            if let Some(gid) = profile.group_nodes(
                &studio.selected_ids,
                &sr,
                viewport,
                GroupLayoutMode::Vertical {
                    gap: 3.0,
                    align: StackAlign::Start,
                    collapse_hidden: true,
                },
            ) {
                studio.select_single(gid);
                studio.dirty_workspace = true;
            }
        }
        if wt_small_button(ui, "Group Horizontal", WtButtonTone::Standard).clicked() {
            studio.push_undo(profile);
            let sr = hit_map_to_snap_rects(hit_map);
            if let Some(gid) = profile.group_nodes(
                &studio.selected_ids,
                &sr,
                viewport,
                GroupLayoutMode::Horizontal {
                    gap: 6.0,
                    align: StackAlign::Center,
                    wrap: false,
                    collapse_hidden: true,
                },
            ) {
                studio.select_single(gid);
                studio.dirty_workspace = true;
            }
        }
    });

    inspector_heading(ui, "Align Selected");
    let rects: Vec<(String, Rect)> = studio
        .selected_ids
        .iter()
        .filter_map(|id| hit_map.rects.get(id).map(|&r| (id.clone(), r)))
        .collect();
    if let Some(bounds) = union_rects(rects.iter().map(|(_, r)| *r)) {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for (lbl, mode) in [
                ("Left", 0_u8),
                ("Center X", 1),
                ("Right", 2),
                ("Top", 3),
                ("Mid Y", 4),
                ("Bottom", 5),
            ] {
                if wt_small_button(ui, lbl, WtButtonTone::Standard).clicked() {
                    studio.push_undo(profile);
                    for (id, r) in &rects {
                        let (dx, dy) = match mode {
                            0 => (bounds.min.x - r.min.x, 0.0),
                            1 => (bounds.center().x - r.center().x, 0.0),
                            2 => (bounds.max.x - r.max.x, 0.0),
                            3 => (0.0, bounds.min.y - r.min.y),
                            4 => (0.0, bounds.center().y - r.center().y),
                            _ => (0.0, bounds.max.y - r.max.y),
                        };
                        if let Some(node) = profile.node_mut(id) {
                            node.offset[0] += dx;
                            node.offset[1] += dy;
                        }
                    }
                    studio.dirty_workspace = true;
                }
            }
        });
    }

    if let Some(copied) = studio.clipboard_style.clone()
        && wt_small_button(ui, "Paste Style to All Selected", WtButtonTone::Standard).clicked()
    {
        studio.push_undo(profile);
        for id in &studio.selected_ids {
            if let Some(node) = profile.node_mut(id) {
                node.style = copied.clone();
            }
        }
        studio.dirty_workspace = true;
    }

    if wt_small_button(ui, "Delete All Selected", WtButtonTone::GhostDanger).clicked() {
        studio.push_undo(profile);
        for id in studio.selected_ids.clone() {
            profile.delete_node_recursive(&id);
        }
        studio.selected_ids.clear();
        studio.dirty_workspace = true;
    }
}

// ---------------------------------------------------------------------------
// Inspector Tab 1: DATA
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_lines)]
fn render_inspector_data(
    ui: &mut egui::Ui,
    profile: &mut HudProfile,
    node_id: &str,
    eval_ctx: &HudEvalContext<'_>,
    formula_cache: &mut FormulaCache,
    studio: &mut HudStudioState,
) {
    let Some(mut node) = profile.node(node_id).cloned() else {
        return;
    };
    let mut changed = false;
    let mut reset_children_inherit = false;

    inspector_heading(
        ui,
        if node.is_group() {
            "Group Container"
        } else {
            "Widget Identity"
        },
    );
    ui.horizontal(|ui| {
        ui.label(rt_ui("Name", 11.0, COLOR_LABEL));
        if wt_text_input(ui, &mut node.name, "Element name", 220.0).changed() {
            changed = true;
        }
    });
    ui.horizontal(|ui| {
        ui.label(rt_mono(format!("ID: @{}", node.id), 10.5, COLOR_MUTED));
        if wt_toggle_chip(ui, &mut node.enabled, "Enabled") {
            changed = true;
        }
        if wt_toggle_chip(ui, &mut node.locked, "Lock") {
            changed = true;
        }
    });

    match &mut node.content {
        NodeContent::Group(gcfg) => {
            inspector_heading(ui, "Group Auto-Layout");
            let mut mode_tag = match gcfg.layout {
                GroupLayoutMode::Free => 0_u8,
                GroupLayoutMode::Vertical { .. } => 1,
                GroupLayoutMode::Horizontal { .. } => 2,
                GroupLayoutMode::Grid { .. } => 3,
            };
            let opts = [
                (0_u8, "Free", false),
                (1, "Vertical", false),
                (2, "Horiz", false),
                (3, "Grid", false),
            ];
            if wt_segmented_control(ui, &mut mode_tag, &opts) {
                gcfg.layout = match mode_tag {
                    0 => GroupLayoutMode::Free,
                    1 => GroupLayoutMode::Vertical {
                        gap: 3.0,
                        align: StackAlign::Start,
                        collapse_hidden: true,
                    },
                    2 => GroupLayoutMode::Horizontal {
                        gap: 6.0,
                        align: StackAlign::Center,
                        wrap: false,
                        collapse_hidden: true,
                    },
                    _ => GroupLayoutMode::Grid {
                        columns: 2,
                        gap_x: 10.0,
                        gap_y: 3.0,
                        collapse_hidden: true,
                    },
                };
                changed = true;
            }

            match &mut gcfg.layout {
                GroupLayoutMode::Free => {
                    ui.label(rt_micro(
                        "Children keep independent [X, Y] coordinates inside this group.",
                        10.0,
                        COLOR_MUTED,
                    ));
                }
                GroupLayoutMode::Vertical {
                    gap,
                    align,
                    collapse_hidden,
                } => {
                    let lbl = format!("{gap:.0} px");
                    if wt_slider_f32(ui, gap, 0.0..=32.0, Some(1.0), &lbl, 250.0).changed() {
                        changed = true;
                    }
                    let aopts = [
                        (StackAlign::Start, "Left", false),
                        (StackAlign::Center, "Center", false),
                        (StackAlign::End, "Right", false),
                    ];
                    if wt_segmented_control(ui, align, &aopts) {
                        changed = true;
                    }
                    if wt_toggle_chip(ui, collapse_hidden, "Collapse Hidden Children") {
                        changed = true;
                    }
                }
                GroupLayoutMode::Horizontal {
                    gap,
                    align,
                    wrap,
                    collapse_hidden,
                } => {
                    let lbl = format!("{gap:.0} px");
                    if wt_slider_f32(ui, gap, 0.0..=32.0, Some(1.0), &lbl, 250.0).changed() {
                        changed = true;
                    }
                    let aopts = [
                        (StackAlign::Start, "Top", false),
                        (StackAlign::Center, "Mid", false),
                        (StackAlign::End, "Bot", false),
                    ];
                    if wt_segmented_control(ui, align, &aopts) {
                        changed = true;
                    }
                    ui.horizontal(|ui| {
                        if wt_toggle_chip(ui, wrap, "Wrap") {
                            changed = true;
                        }
                        if wt_toggle_chip(ui, collapse_hidden, "Collapse Hidden") {
                            changed = true;
                        }
                    });
                }
                GroupLayoutMode::Grid {
                    columns,
                    gap_x,
                    gap_y,
                    collapse_hidden,
                } => {
                    let mut cols_f = f32::from(*columns);
                    let clbl = format!("{columns} cols");
                    if wt_slider_f32(ui, &mut cols_f, 1.0..=8.0, Some(1.0), &clbl, 250.0).changed()
                    {
                        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                        {
                            *columns = cols_f.round() as u8;
                        }
                        changed = true;
                    }
                    let gxl = format!("X {gap_x:.0}px");
                    if wt_slider_f32(ui, gap_x, 0.0..=32.0, Some(1.0), &gxl, 250.0).changed() {
                        changed = true;
                    }
                    let gyl = format!("Y {gap_y:.0}px");
                    if wt_slider_f32(ui, gap_y, 0.0..=32.0, Some(1.0), &gyl, 250.0).changed() {
                        changed = true;
                    }
                    if wt_toggle_chip(ui, collapse_hidden, "Collapse Hidden") {
                        changed = true;
                    }
                }
            }

            if wt_toggle_chip(ui, &mut gcfg.hide_when_empty, "Hide Group When Empty") {
                changed = true;
            }
            if wt_small_button(ui, "Make Children Inherit Group Style", WtButtonTone::Standard)
                .on_hover_text("Sets direct children's colors & outline to Inherit so group style controls all of them")
                .clicked()
            {
                reset_children_inherit = true;
            }
        }

        NodeContent::Widget(kind) => {
            inspector_heading(ui, kind.type_label());
            match kind {
                WidgetKind::MetricReadout {
                    label,
                    expr,
                    unit,
                    format,
                    layout,
                    label_width,
                } => {
                    ui.horizontal(|ui| {
                        ui.label(rt_ui("Label", 11.0, COLOR_LABEL));
                        if wt_text_input(ui, label, "IAS", 90.0).changed() {
                            changed = true;
                        }
                        ui.label(rt_ui("Unit", 11.0, COLOR_LABEL));
                        if wt_text_input(ui, unit, "km/h", 75.0).changed() {
                            changed = true;
                        }
                    });
                    changed |= render_formula_input_box(
                        ui,
                        "Value Formula",
                        expr,
                        eval_ctx,
                        formula_cache,
                    );
                    ui.horizontal(|ui| {
                        ui.label(rt_ui("Format", 11.0, COLOR_LABEL));
                        if wt_text_input(ui, format, ".0 / +.1 / mmss / gear", 120.0).changed() {
                            changed = true;
                        }
                    });
                    let lopts = [
                        (MetricLayout::Inline, "Inline", false),
                        (MetricLayout::Stacked, "Stack", false),
                        (MetricLayout::ValueOnly, "Value", false),
                        (MetricLayout::DottedLeader, "Dotted", false),
                    ];
                    if wt_segmented_control(ui, layout, &lopts) {
                        changed = true;
                    }
                    if matches!(layout, MetricLayout::Inline) {
                        let lbl = format!("Lbl W {:.0}px", *label_width);
                        if wt_slider_f32(ui, label_width, 0.0..=96.0, Some(2.0), &lbl, 250.0)
                            .changed()
                        {
                            changed = true;
                        }
                    }
                }
                WidgetKind::ProgressBar {
                    label,
                    value_expr,
                    min_expr,
                    max_expr,
                    orientation,
                    segments,
                    show_value,
                    format,
                    ..
                } => {
                    ui.horizontal(|ui| {
                        ui.label(rt_ui("Label", 11.0, COLOR_LABEL));
                        if wt_text_input(ui, label, "THR", 90.0).changed() {
                            changed = true;
                        }
                        if wt_toggle_chip(ui, show_value, "Value") {
                            changed = true;
                        }
                    });
                    changed |= render_formula_input_box(
                        ui,
                        "Value Formula",
                        value_expr,
                        eval_ctx,
                        formula_cache,
                    );
                    ui.horizontal(|ui| {
                        ui.label(rt_ui("Min", 11.0, COLOR_LABEL));
                        if wt_text_input(ui, min_expr, "0", 80.0).changed() {
                            changed = true;
                        }
                        ui.label(rt_ui("Max", 11.0, COLOR_LABEL));
                        if wt_text_input(ui, max_expr, "100", 80.0).changed() {
                            changed = true;
                        }
                    });
                    let oopts = [
                        (BarOrientation::LeftToRight, "L->R", false),
                        (BarOrientation::RightToLeft, "R->L", false),
                        (BarOrientation::BottomToTop, "Up", false),
                        (BarOrientation::CenterBidirectional, "+/-", false),
                    ];
                    if wt_segmented_control(ui, orientation, &oopts) {
                        changed = true;
                    }
                    let mut seg_f = f32::from(*segments);
                    let slbl = if *segments <= 1 {
                        "Smooth".to_owned()
                    } else {
                        format!("{segments} segs")
                    };
                    if wt_slider_f32(ui, &mut seg_f, 0.0..=24.0, Some(1.0), &slbl, 250.0).changed()
                    {
                        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                        {
                            *segments = seg_f.round() as u8;
                        }
                        changed = true;
                    }
                    ui.horizontal(|ui| {
                        ui.label(rt_ui("Format", 11.0, COLOR_LABEL));
                        if wt_text_input(ui, format, ".0", 90.0).changed() {
                            changed = true;
                        }
                    });
                }
                WidgetKind::RadialGauge {
                    label,
                    value_expr,
                    min_expr,
                    max_expr,
                    start_angle_deg,
                    sweep_angle_deg,
                    thickness,
                    show_value,
                    format,
                    ..
                } => {
                    ui.horizontal(|ui| {
                        ui.label(rt_ui("Label", 11.0, COLOR_LABEL));
                        if wt_text_input(ui, label, "G", 80.0).changed() {
                            changed = true;
                        }
                        if wt_toggle_chip(ui, show_value, "Value") {
                            changed = true;
                        }
                    });
                    changed |= render_formula_input_box(
                        ui,
                        "Value Formula",
                        value_expr,
                        eval_ctx,
                        formula_cache,
                    );
                    ui.horizontal(|ui| {
                        ui.label(rt_ui("Min", 11.0, COLOR_LABEL));
                        if wt_text_input(ui, min_expr, "0", 75.0).changed() {
                            changed = true;
                        }
                        ui.label(rt_ui("Max", 11.0, COLOR_LABEL));
                        if wt_text_input(ui, max_expr, "12", 75.0).changed() {
                            changed = true;
                        }
                    });
                    let al = format!("Start {start_angle_deg:.0}°");
                    if wt_slider_f32(ui, start_angle_deg, -180.0..=360.0, Some(5.0), &al, 250.0)
                        .changed()
                    {
                        changed = true;
                    }
                    let sw = format!("Sweep {sweep_angle_deg:.0}°");
                    if wt_slider_f32(ui, sweep_angle_deg, 60.0..=360.0, Some(5.0), &sw, 250.0)
                        .changed()
                    {
                        changed = true;
                    }
                    let th = format!("Arc {thickness:.1}px");
                    if wt_slider_f32(ui, thickness, 2.0..=18.0, Some(0.5), &th, 250.0).changed() {
                        changed = true;
                    }
                    ui.horizontal(|ui| {
                        ui.label(rt_ui("Format", 11.0, COLOR_LABEL));
                        if wt_text_input(ui, format, "+.1", 80.0).changed() {
                            changed = true;
                        }
                    });
                }
                WidgetKind::Sparkline {
                    label,
                    expr,
                    window_sec,
                    line_width,
                    fill_area,
                    show_zero_line,
                    show_current,
                    format,
                    ..
                } => {
                    ui.horizontal(|ui| {
                        ui.label(rt_ui("Label", 11.0, COLOR_LABEL));
                        if wt_text_input(ui, label, "SEP", 100.0).changed() {
                            changed = true;
                        }
                        if wt_toggle_chip(ui, show_current, "Current") {
                            changed = true;
                        }
                    });
                    changed |= render_formula_input_box(
                        ui,
                        "Series Formula",
                        expr,
                        eval_ctx,
                        formula_cache,
                    );
                    let wl = format!("Window {window_sec:.0}s");
                    if wt_slider_f32(ui, window_sec, 5.0..=120.0, Some(5.0), &wl, 250.0).changed() {
                        changed = true;
                    }
                    let lwl = format!("Line {line_width:.1}px");
                    if wt_slider_f32(ui, line_width, 0.8..=4.0, Some(0.2), &lwl, 250.0).changed() {
                        changed = true;
                    }
                    ui.horizontal(|ui| {
                        if wt_toggle_chip(ui, fill_area, "Area Fill") {
                            changed = true;
                        }
                        if wt_toggle_chip(ui, show_zero_line, "Zero Line") {
                            changed = true;
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label(rt_ui("Format", 11.0, COLOR_LABEL));
                        if wt_text_input(ui, format, "+.0", 80.0).changed() {
                            changed = true;
                        }
                    });
                }
                WidgetKind::CompassTape {
                    span_deg,
                    show_heading_readout,
                    ..
                } => {
                    let sl = format!("Span {span_deg:.0}°");
                    if wt_slider_f32(ui, span_deg, 60.0..=210.0, Some(10.0), &sl, 250.0).changed() {
                        changed = true;
                    }
                    if wt_toggle_chip(ui, show_heading_readout, "Center Heading Box") {
                        changed = true;
                    }
                }
                WidgetKind::AttitudeIndicator {
                    show_pitch_ladder,
                    show_aoa,
                    ..
                } => {
                    ui.horizontal(|ui| {
                        if wt_toggle_chip(ui, show_pitch_ladder, "Pitch Ladder") {
                            changed = true;
                        }
                        if wt_toggle_chip(ui, show_aoa, "AoA Readout") {
                            changed = true;
                        }
                    });
                }
                WidgetKind::StatusBadge {
                    badge,
                    custom_label,
                    custom_expr,
                    show_icon,
                    pulse_when_active,
                } => {
                    ui.horizontal(|ui| {
                        ui.label(rt_ui("Text", 11.0, COLOR_LABEL));
                        if wt_text_input(ui, custom_label, badge.label(), 190.0).changed() {
                            changed = true;
                        }
                    });
                    if matches!(badge, StatusBadgeKind::Custom) {
                        changed |= render_formula_input_box(
                            ui,
                            "Active Condition",
                            custom_expr,
                            eval_ctx,
                            formula_cache,
                        );
                    }
                    ui.horizontal(|ui| {
                        if wt_toggle_chip(ui, show_icon, "Icon") {
                            changed = true;
                        }
                        if wt_toggle_chip(ui, pulse_when_active, "Pulse Active") {
                            changed = true;
                        }
                    });
                }
                WidgetKind::EnemyRoster(rcfg) => {
                    ui.label(rt_micro("Visible Columns", 10.5, COLOR_LABEL));
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        changed |= wt_toggle_chip(ui, &mut rcfg.show_class_icon, "Icon");
                        changed |= wt_toggle_chip(ui, &mut rcfg.show_opening_index, "#Pin");
                        changed |= wt_toggle_chip(ui, &mut rcfg.show_nick, "Nick");
                        changed |= wt_toggle_chip(ui, &mut rcfg.show_vehicle, "Vehicle");
                        changed |= wt_toggle_chip(ui, &mut rcfg.show_probability, "%");
                        changed |= wt_toggle_chip(ui, &mut rcfg.show_second_vehicle, "2nd");
                        changed |= wt_toggle_chip(ui, &mut rcfg.show_crit_badge, "CRIT");
                        changed |= wt_toggle_chip(ui, &mut rcfg.show_ground_only_tag, "GND");
                        changed |= wt_toggle_chip(ui, &mut rcfg.show_kd, "K/D");
                        changed |= wt_toggle_chip(ui, &mut rcfg.show_captures, "Caps");
                        changed |= wt_toggle_chip(ui, &mut rcfg.show_air_role, "Role");
                        changed |= wt_toggle_chip(ui, &mut rcfg.show_ordnance, "Ord");
                        changed |= wt_toggle_chip(ui, &mut rcfg.show_opening_sector, "Sector");
                    });
                    let fopts = [
                        (EnemyRosterFilter::All, "All", false),
                        (EnemyRosterFilter::AliveOnly, "Alive", false),
                        (EnemyRosterFilter::AirOnly, "Air", false),
                        (EnemyRosterFilter::GroundOnly, "Gnd", false),
                    ];
                    if wt_segmented_control(ui, &mut rcfg.filter, &fopts) {
                        changed = true;
                    }
                    let nl = format!("Nick {:.0}px", rcfg.nick_width);
                    if wt_slider_f32(
                        ui,
                        &mut rcfg.nick_width,
                        60.0..=220.0,
                        Some(4.0),
                        &nl,
                        250.0,
                    )
                    .changed()
                    {
                        changed = true;
                    }
                    let mut mr = f32::from(rcfg.max_rows);
                    let mrl = format!("Rows {}", rcfg.max_rows);
                    if wt_slider_f32(ui, &mut mr, 1.0..=8.0, Some(1.0), &mrl, 250.0).changed() {
                        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                        {
                            rcfg.max_rows = mr.round() as u8;
                        }
                        changed = true;
                    }
                }
                WidgetKind::AllyRoster(acfg) => {
                    ui.label(rt_micro("Visible Columns", 10.5, COLOR_LABEL));
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        changed |= wt_toggle_chip(ui, &mut acfg.show_color_swatch, "Color");
                        changed |= wt_toggle_chip(ui, &mut acfg.show_status_icon, "Icon");
                        changed |= wt_toggle_chip(ui, &mut acfg.show_nick, "Nick");
                        changed |= wt_toggle_chip(ui, &mut acfg.show_vehicle, "Vehicle");
                        changed |= wt_toggle_chip(ui, &mut acfg.show_sector, "Grid");
                        changed |= wt_toggle_chip(ui, &mut acfg.show_alerts, "Alerts");
                        changed |= wt_toggle_chip(ui, &mut acfg.show_damaged_modules, "Dmg");
                        changed |= wt_toggle_chip(ui, &mut acfg.show_crew, "Crew");
                        changed |= wt_toggle_chip(ui, &mut acfg.show_ammo, "Ammo");
                        changed |= wt_toggle_chip(ui, &mut acfg.show_altitude, "Alt");
                        changed |= wt_toggle_chip(ui, &mut acfg.show_speed, "Spd");
                        changed |= wt_toggle_chip(ui, &mut acfg.show_fuel, "Fuel");
                    });
                    let fopts = [
                        (AllyRosterFilter::All, "All", false),
                        (AllyRosterFilter::SquadmatesOnly, "Squad", false),
                        (AllyRosterFilter::InBattleOnly, "Battle", false),
                        (AllyRosterFilter::AliveOnly, "Alive", false),
                    ];
                    if wt_segmented_control(ui, &mut acfg.filter, &fopts) {
                        changed = true;
                    }
                }
                WidgetKind::TacticalMap(mcfg) => {
                    let sl = format!("Size {:.0}px", mcfg.size_px);
                    if wt_slider_f32(ui, &mut mcfg.size_px, 140.0..=560.0, Some(10.0), &sl, 250.0)
                        .changed()
                    {
                        node.size = [Some(mcfg.size_px), Some(mcfg.size_px)];
                        changed = true;
                    }
                    let ol = format!("Map {:.0}%", mcfg.texture_opacity * 100.0);
                    if wt_slider_f32(
                        ui,
                        &mut mcfg.texture_opacity,
                        0.1..=1.0,
                        Some(0.05),
                        &ol,
                        250.0,
                    )
                    .changed()
                    {
                        changed = true;
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        changed |= wt_toggle_chip(ui, &mut mcfg.show_ally_trails, "Trails");
                        changed |= wt_toggle_chip(ui, &mut mcfg.show_detection_zones, "Detect");
                        changed |= wt_toggle_chip(ui, &mut mcfg.show_spaa_rings, "SPAA");
                        changed |= wt_toggle_chip(ui, &mut mcfg.show_positions, "Openings");
                        changed |= wt_toggle_chip(ui, &mut mcfg.full_map_zoom, "Full Map");
                    });
                    let hopts = [
                        (60_u32, "60s", false),
                        (90, "90s", false),
                        (120, "120s", false),
                    ];
                    if wt_segmented_control(ui, &mut mcfg.opening_horizon_sec, &hopts) {
                        changed = true;
                    }
                }
                WidgetKind::CustomText { template } => {
                    ui.label(rt_micro(
                        "Template (use {expr:fmt}, e.g. {ias:.0} / {aoa:.1}°)",
                        10.0,
                        COLOR_MUTED,
                    ));
                    if wt_text_input(ui, template, "IAS {ias:.0} km/h", 275.0).changed() {
                        changed = true;
                    }
                    let preview = overlay_core::formula::format_template(template, eval_ctx);
                    ui.label(rt_mono(format!("Preview: {preview}"), 10.5, COLOR_OK));
                }
                WidgetKind::CaptureZoneDiamond {
                    diamond_radius,
                    show_timer,
                    spacing,
                    ..
                } => {
                    let rl = format!("Radius {diamond_radius:.0}px");
                    if wt_slider_f32(ui, diamond_radius, 6.0..=22.0, Some(1.0), &rl, 250.0)
                        .changed()
                    {
                        changed = true;
                    }
                    let sl = format!("Gap {spacing:.0}px");
                    if wt_slider_f32(ui, spacing, 2.0..=28.0, Some(1.0), &sl, 250.0).changed() {
                        changed = true;
                    }
                    changed |= wt_toggle_chip(ui, show_timer, "Show Zone Timer");
                }
                WidgetKind::ForceCounter { counter, show_icon } => {
                    let opts = [
                        (ForceCounterKind::AlliesCluster, "Allies", false),
                        (ForceCounterKind::EnemiesCluster, "Enemies", false),
                        (ForceCounterKind::AlliesAlive, "A", false),
                        (ForceCounterKind::EnemiesAlive, "E", false),
                    ];
                    changed |= wt_segmented_control(ui, counter, &opts);
                    changed |= wt_toggle_chip(ui, show_icon, "Show Icons");
                }
                WidgetKind::DividerLine {
                    vertical,
                    thickness,
                    length,
                    ..
                } => {
                    changed |= wt_toggle_chip(ui, vertical, "Vertical");
                    let ll = format!("Len {length:.0}px");
                    if wt_slider_f32(ui, length, 12.0..=600.0, Some(4.0), &ll, 250.0).changed() {
                        changed = true;
                    }
                    let tl = format!("Thick {thickness:.1}px");
                    if wt_slider_f32(ui, thickness, 0.5..=8.0, Some(0.5), &tl, 250.0).changed() {
                        changed = true;
                    }
                }
                WidgetKind::ShapeBox { width, height } => {
                    let wl = format!("W {width:.0}px");
                    if wt_slider_f32(ui, width, 16.0..=800.0, Some(4.0), &wl, 250.0).changed() {
                        node.size[0] = Some(*width);
                        changed = true;
                    }
                    let hl = format!("H {height:.0}px");
                    if wt_slider_f32(ui, height, 12.0..=600.0, Some(4.0), &hl, 250.0).changed() {
                        node.size[1] = Some(*height);
                        changed = true;
                    }
                }
                WidgetKind::KillFeedLog { max_lines } => {
                    let mut lf = f32::from(*max_lines);
                    let lbl = format!("{max_lines} lines");
                    if wt_slider_f32(ui, &mut lf, 1.0..=15.0, Some(1.0), &lbl, 250.0).changed() {
                        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                        {
                            *max_lines = lf.round() as u8;
                        }
                        changed = true;
                    }
                }
                _ => {
                    ui.label(rt_micro(
                        "Customize colors, formulas, gradients, outline, opacity & visibility in Style / Layout / Rules tabs.",
                        10.5,
                        COLOR_MUTED,
                    ));
                }
            }
        }
    }

    if changed {
        studio.push_undo(profile);
        node.sanitize();
        if let Some(slot) = profile.node_mut(node_id) {
            *slot = node;
        }
        studio.dirty_workspace = true;
    }

    if reset_children_inherit {
        studio.push_undo(profile);
        for child in &mut profile.nodes {
            if child.parent_id.as_deref() == Some(node_id) {
                child.style.text_color = ColorSource::Inherit;
                child.style.label_color = ColorSource::Inherit;
                child.style.unit_color = ColorSource::Inherit;
                child.style.outline.mode = OutlineMode::Inherit;
                child.style.outline.color = ColorSource::Inherit;
                child.style.outline.shadow_color = ColorSource::Inherit;
                child.style.font_family = FontChoice::Inherit;
            }
        }
        studio.dirty_workspace = true;
    }
}

// ---------------------------------------------------------------------------
// Inspector Tab 2: STYLE (Colors, Multi-Stop Formula Gradients, Background, Outline, Opacity)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn render_inspector_style(
    ui: &mut egui::Ui,
    profile: &mut HudProfile,
    node_id: &str,
    eval_ctx: &HudEvalContext<'_>,
    self_val: Option<f64>,
    formula_cache: &mut FormulaCache,
    numeric_widgets: &[String],
    studio: &mut HudStudioState,
) {
    let Some(mut node) = profile.node(node_id).cloned() else {
        return;
    };
    let mut changed = false;

    ui.horizontal(|ui| {
        if wt_small_button(ui, "Copy Style", WtButtonTone::Standard).clicked() {
            studio.clipboard_style = Some(node.style.clone());
        }
        if let Some(clip) = studio.clipboard_style.clone()
            && wt_small_button(ui, "Paste Style", WtButtonTone::Standard).clicked()
        {
            node.style = clip;
            changed = true;
        }
        if wt_small_button(ui, "Reset", WtButtonTone::GhostDanger).clicked() {
            node.style = StyleSpec::default();
            changed = true;
        }
    });

    // ── Opacity (Element / Group Cascade + Formula) ─────────────────────────
    inspector_heading(ui, "Opacity (Element & Group)");
    let mut op_mode = match node.style.opacity {
        OpacitySource::Inherit => 0_u8,
        OpacitySource::Static { .. } => 1,
        OpacitySource::Formula { .. } => 2,
    };
    if wt_segmented_control(
        ui,
        &mut op_mode,
        &[
            (0, "Inherit", false),
            (1, "Static", false),
            (2, "Formula", false),
        ],
    ) {
        node.style.opacity = match op_mode {
            0 => OpacitySource::Inherit,
            1 => OpacitySource::Static { value: 1.0 },
            _ => OpacitySource::Formula {
                expr: "if(lws || burns, 1.0, 0.75)".to_owned(),
                min: 0.0,
                max: 1.0,
            },
        };
        changed = true;
    }
    match &mut node.style.opacity {
        OpacitySource::Inherit => {
            ui.label(rt_micro(
                "Inherits parent group opacity (100% multiplier).",
                10.0,
                COLOR_MUTED,
            ));
        }
        OpacitySource::Static { value } => {
            let lbl = format!("{:.0}%", *value * 100.0);
            if wt_slider_f32(ui, value, 0.0..=1.0, Some(0.01), &lbl, 270.0).changed() {
                changed = true;
            }
        }
        OpacitySource::Formula { expr, min, max } => {
            changed |= render_formula_input_box(
                ui,
                "Opacity Formula (0..1)",
                expr,
                eval_ctx,
                formula_cache,
            );
            let min_l = format!("Min {:.0}%", *min * 100.0);
            if wt_slider_f32(ui, min, 0.0..=1.0, Some(0.05), &min_l, 270.0).changed() {
                changed = true;
            }
            let max_l = format!("Max {:.0}%", *max * 100.0);
            if wt_slider_f32(ui, max, 0.0..=1.0, Some(0.05), &max_l, 270.0).changed() {
                changed = true;
            }
        }
    }

    let bgl = format!("BG {:.0}%", node.style.bg_opacity * 100.0);
    if wt_slider_f32(
        ui,
        &mut node.style.bg_opacity,
        0.0..=1.0,
        Some(0.01),
        &bgl,
        270.0,
    )
    .changed()
    {
        changed = true;
    }

    // ── Text, Label, Unit & Accent Colors (Static or Formula Gradient) ──────
    inspector_heading(ui, "Text & Semantic Colors");
    changed |= render_color_source_editor(
        ui,
        "text_color",
        "Text / Value Color",
        &mut node.style.text_color,
        RgbaColor::WHITE,
        eval_ctx,
        self_val,
        formula_cache,
        numeric_widgets,
        studio,
    );
    changed |= render_color_source_editor(
        ui,
        "label_color",
        "Label Color",
        &mut node.style.label_color,
        RgbaColor::LABEL,
        eval_ctx,
        self_val,
        formula_cache,
        numeric_widgets,
        studio,
    );
    changed |= render_color_source_editor(
        ui,
        "unit_color",
        "Unit / Secondary",
        &mut node.style.unit_color,
        RgbaColor::MUTED,
        eval_ctx,
        self_val,
        formula_cache,
        numeric_widgets,
        studio,
    );
    changed |= render_color_source_editor(
        ui,
        "accent_color",
        "Accent / Gauge Fill",
        &mut node.style.accent_color,
        RgbaColor::ACCENT,
        eval_ctx,
        self_val,
        formula_cache,
        numeric_widgets,
        studio,
    );

    // Widget-specific extra ColorSource channels (e.g. RadialGauge fill, Sparkline line, Bar fill)
    match &mut node.content {
        NodeContent::Widget(WidgetKind::RadialGauge {
            fill_color,
            track_color,
            ..
        }) => {
            changed |= render_color_source_editor(
                ui,
                "gauge_fill",
                "Arc Fill Color",
                fill_color,
                RgbaColor::ACCENT,
                eval_ctx,
                self_val,
                formula_cache,
                numeric_widgets,
                studio,
            );
            changed |= render_color_source_editor(
                ui,
                "gauge_track",
                "Arc Track Color",
                track_color,
                RgbaColor::rgba(255, 255, 255, 36),
                eval_ctx,
                self_val,
                formula_cache,
                numeric_widgets,
                studio,
            );
        }
        NodeContent::Widget(WidgetKind::Sparkline { line_color, .. }) => {
            changed |= render_color_source_editor(
                ui,
                "spark_line",
                "Graph Line Color",
                line_color,
                RgbaColor::ACCENT,
                eval_ctx,
                self_val,
                formula_cache,
                numeric_widgets,
                studio,
            );
        }
        NodeContent::Widget(WidgetKind::ProgressBar {
            fill, track_color, ..
        }) => {
            changed |= render_fill_style_editor(
                ui,
                "bar_fill",
                "Bar Fill",
                fill,
                eval_ctx,
                self_val,
                formula_cache,
                numeric_widgets,
                studio,
            );
            changed |= render_color_source_editor(
                ui,
                "bar_track",
                "Bar Track",
                track_color,
                RgbaColor::rgba(14, 19, 25, 190),
                eval_ctx,
                self_val,
                formula_cache,
                numeric_widgets,
                studio,
            );
        }
        NodeContent::Widget(WidgetKind::DividerLine { color, .. }) => {
            changed |= render_color_source_editor(
                ui,
                "div_col",
                "Line Color",
                color,
                RgbaColor::rgba(255, 255, 255, 70),
                eval_ctx,
                self_val,
                formula_cache,
                numeric_widgets,
                studio,
            );
        }
        _ => {}
    }

    // ── Text Outline & Drop Shadow ──────────────────────────────────────────
    inspector_heading(ui, "Text Outline & Shadow");
    let om_opts = [
        (OutlineMode::Inherit, "Inh", false),
        (OutlineMode::None, "Off", false),
        (OutlineMode::Outline4Way, "4W", false),
        (OutlineMode::Outline8Way, "8W", false),
        (OutlineMode::ShadowOnly, "Shd", false),
        (OutlineMode::OutlineAndShadow, "All", false),
    ];
    if wt_segmented_control(ui, &mut node.style.outline.mode, &om_opts) {
        changed = true;
    }
    if !matches!(
        node.style.outline.mode,
        OutlineMode::None | OutlineMode::Inherit
    ) {
        let owl = format!("Width {:.1}px", node.style.outline.width);
        if wt_slider_f32(
            ui,
            &mut node.style.outline.width,
            0.5..=3.5,
            Some(0.1),
            &owl,
            270.0,
        )
        .changed()
        {
            changed = true;
        }
        changed |= render_color_source_editor(
            ui,
            "outline_color",
            "Outline Color",
            &mut node.style.outline.color,
            RgbaColor::HALO,
            eval_ctx,
            self_val,
            formula_cache,
            numeric_widgets,
            studio,
        );
        changed |= render_color_source_editor(
            ui,
            "shadow_color",
            "Shadow Color",
            &mut node.style.outline.shadow_color,
            RgbaColor::SHADOW,
            eval_ctx,
            self_val,
            formula_cache,
            numeric_widgets,
            studio,
        );
    }

    // ── Background Fill (None | Solid | 2D Spatial Linear Gradient) ─────────
    inspector_heading(ui, "Background Fill");
    changed |= render_fill_style_editor(
        ui,
        "node_bg",
        "Background",
        &mut node.style.background,
        eval_ctx,
        self_val,
        formula_cache,
        numeric_widgets,
        studio,
    );

    // ── Typography ──────────────────────────────────────────────────────────
    inspector_heading(ui, "Typography");
    let fopts = [
        (FontChoice::Inherit, "Inh", false),
        (FontChoice::Accent, "Cond", false),
        (FontChoice::Body, "Light", false),
        (FontChoice::Ui, "Sans", false),
        (FontChoice::Mono, "Mono", false),
    ];
    if wt_segmented_control(ui, &mut node.style.font_family, &fopts) {
        changed = true;
    }
    let mut fsz = node.style.font_size.unwrap_or(13.0);
    let flbl = format!("Size {fsz:.0}px");
    if wt_slider_f32(ui, &mut fsz, 8.0..=48.0, Some(0.5), &flbl, 270.0).changed() {
        node.style.font_size = Some(fsz);
        changed = true;
    }
    let alopts = [
        (TextAlign::Left, "Left", false),
        (TextAlign::Center, "Center", false),
        (TextAlign::Right, "Right", false),
    ];
    if wt_segmented_control(ui, &mut node.style.text_align, &alopts) {
        changed = true;
    }

    // ── Border, Corner Radius, Padding & Card Shadow ────────────────────────
    inspector_heading(ui, "Border, Radius & Padding");
    let bwl = format!("Border {:.1}px", node.style.border.width);
    if wt_slider_f32(
        ui,
        &mut node.style.border.width,
        0.0..=5.0,
        Some(0.5),
        &bwl,
        270.0,
    )
    .changed()
    {
        changed = true;
    }
    if node.style.border.width > 0.05 {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            changed |= wt_toggle_chip(ui, &mut node.style.border.sides.top, "Top");
            changed |= wt_toggle_chip(ui, &mut node.style.border.sides.right, "Right");
            changed |= wt_toggle_chip(ui, &mut node.style.border.sides.bottom, "Bot");
            changed |= wt_toggle_chip(ui, &mut node.style.border.sides.left, "Left");
        });
        changed |= render_color_source_editor(
            ui,
            "border_color",
            "Border Color",
            &mut node.style.border.color,
            RgbaColor::BORDER,
            eval_ctx,
            self_val,
            formula_cache,
            numeric_widgets,
            studio,
        );
    }
    let crl = format!("Radius {:.0}px", node.style.border.corner_radius);
    if wt_slider_f32(
        ui,
        &mut node.style.border.corner_radius,
        0.0..=18.0,
        Some(1.0),
        &crl,
        270.0,
    )
    .changed()
    {
        changed = true;
    }
    let mut pad_h = node.style.border.padding[1];
    let phl = format!("Pad X {pad_h:.0}px");
    if wt_slider_f32(ui, &mut pad_h, 0.0..=24.0, Some(1.0), &phl, 270.0).changed() {
        node.style.border.padding[1] = pad_h;
        node.style.border.padding[3] = pad_h;
        changed = true;
    }
    let mut pad_v = node.style.border.padding[0];
    let pvl = format!("Pad Y {pad_v:.0}px");
    if wt_slider_f32(ui, &mut pad_v, 0.0..=24.0, Some(1.0), &pvl, 270.0).changed() {
        node.style.border.padding[0] = pad_v;
        node.style.border.padding[2] = pad_v;
        changed = true;
    }
    let dsl = format!("Shadow {:.0}%", node.style.border.drop_shadow * 100.0);
    if wt_slider_f32(
        ui,
        &mut node.style.border.drop_shadow,
        0.0..=1.0,
        Some(0.05),
        &dsl,
        270.0,
    )
    .changed()
    {
        changed = true;
    }

    if changed {
        studio.push_undo(profile);
        node.sanitize();
        if let Some(slot) = profile.node_mut(node_id) {
            *slot = node;
        }
        studio.dirty_workspace = true;
    }
}

/// Reusable inline `FillStyle` editor (`Inherit | None | Solid | LinearGradient`).
#[allow(clippy::too_many_arguments)]
fn render_fill_style_editor(
    ui: &mut egui::Ui,
    key_prefix: &str,
    label: &str,
    fill: &mut FillStyle,
    eval_ctx: &HudEvalContext<'_>,
    self_val: Option<f64>,
    formula_cache: &mut FormulaCache,
    numeric_widgets: &[String],
    studio: &mut HudStudioState,
) -> bool {
    let mut changed = false;
    let mut mode = match fill {
        FillStyle::Inherit => 0_u8,
        FillStyle::None => 1,
        FillStyle::Solid { .. } => 2,
        FillStyle::LinearGradient { .. } => 3,
    };
    if wt_segmented_control(
        ui,
        &mut mode,
        &[
            (0, "Inherit", false),
            (1, "None", false),
            (2, "Solid", false),
            (3, "2D Grad", false),
        ],
    ) {
        *fill = match mode {
            0 => FillStyle::Inherit,
            1 => FillStyle::None,
            2 => FillStyle::Solid {
                color: ColorSource::static_rgba(RgbaColor::GLASS_BG),
            },
            _ => FillStyle::LinearGradient {
                angle_deg: 90.0,
                stops: vec![
                    SpatialGradientStop {
                        pos: 0.0,
                        color: ColorSource::static_rgba(RgbaColor::rgba(20, 28, 38, 170)),
                    },
                    SpatialGradientStop {
                        pos: 1.0,
                        color: ColorSource::static_rgba(RgbaColor::rgba(10, 14, 18, 120)),
                    },
                ],
            },
        };
        changed = true;
    }

    match fill {
        FillStyle::Inherit | FillStyle::None => {}
        FillStyle::Solid { color } => {
            changed |= render_color_source_editor(
                ui,
                &format!("{key_prefix}_solid"),
                label,
                color,
                RgbaColor::GLASS_BG,
                eval_ctx,
                self_val,
                formula_cache,
                numeric_widgets,
                studio,
            );
        }
        FillStyle::LinearGradient { angle_deg, stops } => {
            let al = format!("Angle {angle_deg:.0}°");
            if wt_slider_f32(ui, angle_deg, 0.0..=360.0, Some(5.0), &al, 270.0).changed() {
                changed = true;
            }
            let mut remove_idx = None;
            let stop_count = stops.len();
            for (i, stop) in stops.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    let pl = format!("{:.0}%", stop.pos * 100.0);
                    if wt_slider_f32(ui, &mut stop.pos, 0.0..=1.0, Some(0.05), &pl, 180.0).changed()
                    {
                        changed = true;
                    }
                    if stop_count > 2
                        && wt_small_button(ui, "X", WtButtonTone::GhostDanger).clicked()
                    {
                        remove_idx = Some(i);
                    }
                });
                changed |= render_color_source_editor(
                    ui,
                    &format!("{key_prefix}_stop_{i}"),
                    &format!("Stop {}", i + 1),
                    &mut stop.color,
                    RgbaColor::GLASS_BG,
                    eval_ctx,
                    self_val,
                    formula_cache,
                    numeric_widgets,
                    studio,
                );
            }
            if let Some(ri) = remove_idx {
                stops.remove(ri);
                changed = true;
            }
            if stops.len() < 6
                && wt_small_button(ui, "+ Add Spatial Stop", WtButtonTone::Standard).clicked()
            {
                stops.push(SpatialGradientStop {
                    pos: 0.5,
                    color: ColorSource::static_rgba(RgbaColor::rgba(36, 48, 62, 160)),
                });
                changed = true;
            }
        }
    }
    changed
}

/// Reusable inline `ColorSource` editor powering EVERY color channel in the overlay:
/// `Inherit | Static (RGBA sliders + Hex + WT swatches) | Formula Multi-Stop Gradient`!
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn render_color_source_editor(
    ui: &mut egui::Ui,
    key: &str,
    label: &str,
    src: &mut ColorSource,
    fallback: RgbaColor,
    eval_ctx: &HudEvalContext<'_>,
    self_val: Option<f64>,
    formula_cache: &mut FormulaCache,
    numeric_widgets: &[String],
    studio: &mut HudStudioState,
) -> bool {
    let mut changed = false;
    let is_expanded = studio.expanded_color_key.as_deref() == Some(key);

    // Live resolved color preview swatch
    let live_rgba = match src {
        ColorSource::Inherit => fallback,
        ColorSource::Static { color } => *color,
        ColorSource::Gradient { gradient } => {
            let scoped = eval_ctx.with_self_val(self_val);
            let compiled = formula_cache.get_or_compile(&gradient.expr).ok();
            gradient.eval_with(&scoped, compiled)
        }
    };
    let live_c32 = rgba_to_color32(live_rgba, 1.0);

    let mode_tag = match src {
        ColorSource::Inherit => "Inh",
        ColorSource::Static { .. } => "Col",
        ColorSource::Gradient { .. } => "f(x)",
    };

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (sw_r, sw_resp) = ui.allocate_exact_size(Vec2::new(18.0, 18.0), Sense::click());
        if sw_resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if ui.is_rect_visible(sw_r) {
            // Checkerboard backdrop for alpha visibility
            let p = ui.painter();
            p.rect_filled(sw_r, CornerRadius::same(2), Color32::from_gray(48));
            p.rect_filled(
                Rect::from_min_size(sw_r.min, sw_r.size() * 0.5),
                CornerRadius::ZERO,
                Color32::from_gray(88),
            );
            p.rect_filled(
                Rect::from_min_size(sw_r.center(), sw_r.size() * 0.5),
                CornerRadius::ZERO,
                Color32::from_gray(88),
            );
            p.rect_filled(sw_r, CornerRadius::same(2), live_c32);
            p.rect_stroke(
                sw_r,
                CornerRadius::same(2),
                Stroke::new(
                    1.0_f32,
                    if is_expanded {
                        COLOR_UI_ACCENT_BRIGHT
                    } else {
                        BORDER_PANEL
                    },
                ),
                egui::StrokeKind::Inside,
            );
        }

        let lbl_resp = ui.add(
            egui::Label::new(rt_ui(
                label,
                11.5,
                if is_expanded {
                    COLOR_TEXT_BRIGHT
                } else {
                    COLOR_TEXT
                },
            ))
            .sense(Sense::click()),
        );
        if sw_resp.clicked() || lbl_resp.clicked() {
            studio.expanded_color_key = if is_expanded {
                None
            } else {
                Some(key.to_owned())
            };
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let expand_lbl = if is_expanded { "v" } else { ">" };
            if wt_small_button(
                ui,
                &format!("{mode_tag} {expand_lbl}"),
                WtButtonTone::Standard,
            )
            .clicked()
            {
                studio.expanded_color_key = if is_expanded {
                    None
                } else {
                    Some(key.to_owned())
                };
            }
        });
    });

    if !is_expanded {
        return false;
    }

    egui::Frame::new()
        .fill(BG_SETTINGS_CARD)
        .stroke(Stroke::new(1.0_f32, BORDER_PANEL))
        .corner_radius(CornerRadius::same(2))
        .inner_margin(egui::Margin::same(7))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 5.0;
            let mut mode = match src {
                ColorSource::Inherit => 0_u8,
                ColorSource::Static { .. } => 1,
                ColorSource::Gradient { .. } => 2,
            };
            if wt_segmented_control(
                ui,
                &mut mode,
                &[
                    (0, "Inherit", false),
                    (1, "Static", false),
                    (2, "Formula Gradient", false),
                ],
            ) {
                *src = match mode {
                    0 => ColorSource::Inherit,
                    1 => ColorSource::Static { color: live_rgba },
                    _ => ColorSource::Gradient {
                        gradient: ColorGradient {
                            expr: "self".to_owned(),
                            space: GradientSpace::Oklab,
                            stops: vec![
                                GradientStop {
                                    at: 0.0,
                                    color: RgbaColor::WHITE,
                                },
                                GradientStop {
                                    at: 100.0,
                                    color: RgbaColor::DANGER,
                                },
                            ],
                            fallback: live_rgba,
                        },
                    },
                };
                changed = true;
            }

            match src {
                ColorSource::Inherit => {
                    ui.label(rt_micro(
                        "Inherits color from parent group or semantic default.",
                        10.0,
                        COLOR_MUTED,
                    ));
                }
                ColorSource::Static { color } => {
                    changed |= render_rgba_picker_inline(ui, key, color, &mut studio.hex_drafts);
                }
                ColorSource::Gradient { gradient } => {
                    // 1. Formula expression + live numeric & color evaluation
                    let scoped = eval_ctx.with_self_val(self_val);
                    changed |= render_formula_input_box(
                        ui,
                        "Gradient Formula",
                        &mut gradient.expr,
                        &scoped,
                        formula_cache,
                    );

                    // 2. Quick variable & cross-widget chips
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(3.0, 3.0);
                        for v in [
                            "self",
                            "ias",
                            "aoa",
                            "g",
                            "max_temp",
                            "water_temp",
                            "oil_temp",
                            "alt",
                            "vy",
                            "fuel_pct",
                            "lws",
                            "burns",
                            "force_diff",
                            "pulse(3)",
                        ] {
                            if tiny_chip_btn(ui, v, COLOR_ACCENT) {
                                if !gradient.expr.trim().is_empty()
                                    && !gradient.expr.ends_with(' ')
                                    && !gradient.expr.ends_with('(')
                                {
                                    gradient.expr.push(' ');
                                }
                                gradient.expr.push_str(v);
                                changed = true;
                            }
                        }
                        for wid in numeric_widgets.iter().take(6) {
                            let tok = format!("@{wid}");
                            if tiny_chip_btn(ui, &tok, COLOR_GOLD) {
                                if !gradient.expr.trim().is_empty()
                                    && !gradient.expr.ends_with(' ')
                                    && !gradient.expr.ends_with('(')
                                {
                                    gradient.expr.push(' ');
                                }
                                gradient.expr.push_str(&tok);
                                changed = true;
                            }
                        }
                    });

                    // 3. One-click formula gradient recipes
                    ui.label(rt_micro("Quick Presets:", 10.0, COLOR_MUTED));
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(3.0, 3.0);
                        for preset in builtin_gradient_presets() {
                            if tiny_chip_btn(ui, preset.name, COLOR_TEXT) {
                                *gradient = preset.gradient;
                                changed = true;
                            }
                        }
                    });

                    // 4. Interpolation space selector
                    let sopts = [
                        (GradientSpace::Oklab, "Oklab", false),
                        (GradientSpace::LinearRgb, "RGB", false),
                        (GradientSpace::Hsv, "HSV", false),
                        (GradientSpace::Step, "Step", false),
                    ];
                    if wt_segmented_control(ui, &mut gradient.space, &sopts) {
                        changed = true;
                    }

                    // 5. Live visual gradient ramp bar with current evaluated value marker!
                    let current_val = formula_cache.eval_strict(&gradient.expr, &scoped);
                    paint_gradient_ramp_preview(ui, gradient, current_val);

                    // 6. Multi-stop editor
                    let mut remove_idx = None;
                    let stop_len = gradient.stops.len();
                    for (si, stop) in gradient.stops.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            ui.label(rt_mono(format!("#{}", si + 1), 10.0, COLOR_DIM));
                            if ui
                                .add(egui::DragValue::new(&mut stop.at).speed(0.5).prefix("at "))
                                .changed()
                            {
                                changed = true;
                            }
                            let sk = format!("{key}_gstop_{si}");
                            let hex_entry = studio
                                .hex_drafts
                                .entry(sk)
                                .or_insert_with(|| stop.color.to_hex());
                            let c32 = rgba_to_color32(stop.color, 1.0);
                            let (sr, _) =
                                ui.allocate_exact_size(Vec2::new(14.0, 14.0), Sense::hover());
                            ui.painter().rect_filled(sr, CornerRadius::same(1), c32);
                            if wt_text_input(ui, hex_entry, "#FFFFFF", 78.0).changed()
                                && let Some(parsed) = RgbaColor::from_hex(hex_entry)
                            {
                                stop.color = parsed;
                                changed = true;
                            }
                            if stop_len > 2
                                && wt_small_button(ui, "X", WtButtonTone::GhostDanger).clicked()
                            {
                                remove_idx = Some(si);
                            }
                        });
                        // Quick swatches per stop for fast 1-click tuning
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 3.0;
                            for &sw in QUICK_SWATCHES {
                                let (sr, sresp) =
                                    ui.allocate_exact_size(Vec2::splat(13.0), Sense::click());
                                ui.painter().rect_filled(
                                    sr,
                                    CornerRadius::same(1),
                                    rgba_to_color32(sw, 1.0),
                                );
                                if sresp.clicked() {
                                    stop.color = sw;
                                    studio
                                        .hex_drafts
                                        .insert(format!("{key}_gstop_{si}"), sw.to_hex());
                                    changed = true;
                                }
                            }
                        });
                    }
                    if let Some(ri) = remove_idx {
                        gradient.stops.remove(ri);
                        changed = true;
                    }
                    ui.horizontal(|ui| {
                        if gradient.stops.len() < 10
                            && wt_small_button(ui, "+ Add Stop", WtButtonTone::Standard).clicked()
                        {
                            let next_at = gradient.stops.last().map_or(50.0, |s| s.at + 10.0);
                            gradient.stops.push(GradientStop {
                                at: next_at,
                                color: RgbaColor::GOLD,
                            });
                            changed = true;
                        }
                        if wt_small_button(ui, "Sort Stops", WtButtonTone::Standard).clicked() {
                            gradient.normalize();
                            changed = true;
                        }
                    });
                }
            }
        });

    changed
}

const QUICK_SWATCHES: &[RgbaColor] = &[
    RgbaColor::WHITE,
    RgbaColor::LABEL,
    RgbaColor::ACCENT,
    RgbaColor::FRIENDLY,
    RgbaColor::OK,
    RgbaColor::SQUAD,
    RgbaColor::GOLD,
    RgbaColor::WARN,
    RgbaColor::DANGER,
    RgbaColor::ENEMY,
    RgbaColor::GLASS_BG,
    RgbaColor::BLACK,
];

fn render_rgba_picker_inline(
    ui: &mut egui::Ui,
    key: &str,
    color: &mut RgbaColor,
    hex_drafts: &mut HashMap<String, String>,
) -> bool {
    let mut changed = false;
    let mut rf = f32::from(color.r);
    let mut gf = f32::from(color.g);
    let mut bf = f32::from(color.b);
    let mut af = f32::from(color.a) / 255.0;

    let rl = format!("R {}", color.r);
    if wt_slider_f32(ui, &mut rf, 0.0..=255.0, Some(1.0), &rl, 250.0).changed() {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            color.r = rf.round() as u8;
        }
        changed = true;
    }
    let gl = format!("G {}", color.g);
    if wt_slider_f32(ui, &mut gf, 0.0..=255.0, Some(1.0), &gl, 250.0).changed() {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            color.g = gf.round() as u8;
        }
        changed = true;
    }
    let bl = format!("B {}", color.b);
    if wt_slider_f32(ui, &mut bf, 0.0..=255.0, Some(1.0), &bl, 250.0).changed() {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            color.b = bf.round() as u8;
        }
        changed = true;
    }
    let al = format!("A {:.0}%", af * 100.0);
    if wt_slider_f32(ui, &mut af, 0.0..=1.0, Some(0.01), &al, 250.0).changed() {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            color.a = (af * 255.0).round() as u8;
        }
        changed = true;
    }

    if changed {
        hex_drafts.insert(key.to_owned(), color.to_hex());
    }
    let hex_str = hex_drafts
        .entry(key.to_owned())
        .or_insert_with(|| color.to_hex());
    ui.horizontal(|ui| {
        ui.label(rt_mono("Hex", 10.5, COLOR_LABEL));
        if wt_text_input(ui, hex_str, "#RRGGBBAA", 110.0).changed()
            && let Some(parsed) = RgbaColor::from_hex(hex_str)
        {
            *color = parsed;
            changed = true;
        }
    });

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
        for &sw in QUICK_SWATCHES {
            let (sr, resp) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::click());
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            ui.painter()
                .rect_filled(sr, CornerRadius::same(2), rgba_to_color32(sw, 1.0));
            ui.painter().rect_stroke(
                sr,
                CornerRadius::same(2),
                Stroke::new(1.0_f32, BORDER_PANEL),
                egui::StrokeKind::Inside,
            );
            if resp.clicked() {
                *color = sw;
                hex_drafts.insert(key.to_owned(), sw.to_hex());
                changed = true;
            }
        }
    });
    changed
}

fn paint_gradient_ramp_preview(ui: &mut egui::Ui, grad: &ColorGradient, current_val: Option<f64>) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(252.0, 14.0), Sense::hover());
    if !ui.is_rect_visible(rect) || grad.stops.is_empty() {
        return;
    }
    let mut sorted = grad.stops.clone();
    sorted.sort_by(|a, b| a.at.total_cmp(&b.at));
    let min_at = sorted[0].at;
    let max_at = sorted[sorted.len() - 1].at;
    let span = (max_at - min_at).max(1e-4);

    let samples = 32_usize;
    let mut spatial = Vec::with_capacity(samples + 1);
    for i in 0..=samples {
        #[allow(clippy::cast_precision_loss)]
        let t = i as f32 / samples as f32;
        let v = f64::from(min_at + t * span);
        spatial.push((t, grad.sample_at(v)));
    }
    ui.painter()
        .add(build_linear_gradient_shape(rect, 0.0, &spatial, 1.0));
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(1),
        Stroke::new(1.0_f32, BORDER_PANEL),
        egui::StrokeKind::Inside,
    );
    if let Some(cv) = current_val {
        #[allow(clippy::cast_possible_truncation)]
        let frac = ((cv as f32 - min_at) / span).clamp(0.0, 1.0);
        let mx = rect.min.x + frac * rect.width();
        ui.painter().line_segment(
            [
                Pos2::new(mx, rect.min.y - 2.0),
                Pos2::new(mx, rect.max.y + 2.0),
            ],
            Stroke::new(2.0_f32, COLOR_TEXT_BRIGHT),
        );
    }
}

fn render_formula_input_box(
    ui: &mut egui::Ui,
    label: &str,
    expr: &mut String,
    vars: &dyn overlay_core::formula::FormulaVars,
    formula_cache: &mut FormulaCache,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(rt_ui(label, 11.0, COLOR_LABEL));
        match CompiledExpr::compile(expr) {
            Ok(_) => {
                let val_txt = formula_cache
                    .eval_strict(expr, vars)
                    .map_or_else(|| "= N/A".to_owned(), |v| format!("= {v:.2}"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(rt_mono(val_txt, 10.5, COLOR_OK));
                });
            }
            Err(err) => {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(rt_micro(err.message, 9.5, COLOR_DANGER));
                });
            }
        }
    });
    if wt_text_input(ui, expr, "e.g. max(water_temp, oil_temp)", 265.0).changed() {
        changed = true;
    }
    changed
}

fn tiny_chip_btn(ui: &mut egui::Ui, text: &str, col: Color32) -> bool {
    let font = font_mono(9.5);
    let g = ui.painter().layout_no_wrap(text.to_owned(), font, col);
    let (r, resp) = ui.allocate_exact_size(Vec2::new(g.size().x + 8.0, 17.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if ui.is_rect_visible(r) {
        let bg = if resp.hovered() {
            BG_NAV_ACTIVE
        } else {
            BG_WELL
        };
        ui.painter().rect_filled(r, CornerRadius::same(2), bg);
        ui.painter().rect_stroke(
            r,
            CornerRadius::same(2),
            Stroke::new(1.0_f32, BORDER_WELL_SUBTLE),
            egui::StrokeKind::Inside,
        );
        ui.painter().galley(
            Pos2::new(r.min.x + 4.0, r.center().y - g.size().y * 0.5),
            g,
            col,
        );
    }
    resp.clicked()
}

// ---------------------------------------------------------------------------
// Inspector Tab 3: LAYOUT (Anchor9, Exact Coordinates, Size, Z-Index, Snap Config)
// ---------------------------------------------------------------------------

fn render_inspector_layout(
    ui: &mut egui::Ui,
    profile: &mut HudProfile,
    node_id: &str,
    hit_map: &FrameHitMap,
    viewport: [f32; 2],
    studio: &mut HudStudioState,
) {
    let Some(mut node) = profile.node(node_id).cloned() else {
        return;
    };
    let mut changed = false;

    if node.parent_id.is_none() {
        inspector_heading(ui, "Screen Anchor (9-Point Responsive)");
        let cur_rect = hit_map.rects.get(node_id).copied();
        egui::Grid::new("studio_anchor9_grid")
            .num_columns(3)
            .spacing([4.0, 4.0])
            .show(ui, |ui| {
                for (i, anchor) in Anchor9::ALL.into_iter().enumerate() {
                    let active = node.anchor == anchor;
                    let tone = if active {
                        WtButtonTone::PrimaryBlue
                    } else {
                        WtButtonTone::Standard
                    };
                    if wt_small_button(ui, anchor.short_label(), tone).clicked() && !active {
                        if let Some(r) = cur_rect {
                            node.offset = anchor.offset_from_top_left(
                                viewport,
                                [r.min.x, r.min.y],
                                [r.width(), r.height()],
                            );
                        }
                        node.anchor = anchor;
                        changed = true;
                    }
                    if (i + 1) % 3 == 0 {
                        ui.end_row();
                    }
                }
            });
    } else {
        ui.label(rt_micro(
            "Child node — position controlled by parent group.",
            10.5,
            COLOR_MUTED,
        ));
    }

    inspector_heading(ui, "Position & Size");
    ui.horizontal(|ui| {
        ui.label(rt_ui("X", 11.0, COLOR_LABEL));
        if ui
            .add(
                egui::DragValue::new(&mut node.offset[0])
                    .speed(1.0)
                    .suffix(" px"),
            )
            .changed()
        {
            changed = true;
        }
        ui.label(rt_ui("Y", 11.0, COLOR_LABEL));
        if ui
            .add(
                egui::DragValue::new(&mut node.offset[1])
                    .speed(1.0)
                    .suffix(" px"),
            )
            .changed()
        {
            changed = true;
        }
    });

    ui.horizontal(|ui| {
        let mut custom_w = node.size[0].is_some();
        if wt_toggle_chip(ui, &mut custom_w, "Fixed W") {
            node.size[0] = custom_w.then(|| hit_map.rects.get(node_id).map_or(140.0, Rect::width));
            changed = true;
        }
        if let Some(w) = &mut node.size[0]
            && ui
                .add(
                    egui::DragValue::new(w)
                        .speed(1.0)
                        .range(16.0..=1600.0)
                        .suffix(" px"),
                )
                .changed()
        {
            changed = true;
        }
    });
    ui.horizontal(|ui| {
        let mut custom_h = node.size[1].is_some();
        if wt_toggle_chip(ui, &mut custom_h, "Fixed H") {
            node.size[1] = custom_h.then(|| hit_map.rects.get(node_id).map_or(32.0, Rect::height));
            changed = true;
        }
        if let Some(h) = &mut node.size[1]
            && ui
                .add(
                    egui::DragValue::new(h)
                        .speed(1.0)
                        .range(10.0..=1080.0)
                        .suffix(" px"),
                )
                .changed()
        {
            changed = true;
        }
    });

    ui.horizontal(|ui| {
        ui.label(rt_ui("Z-Order", 11.0, COLOR_LABEL));
        if ui
            .add(egui::DragValue::new(&mut node.z_index).speed(1))
            .changed()
        {
            changed = true;
        }
        ui.label(rt_ui("Order", 11.0, COLOR_LABEL));
        if ui
            .add(egui::DragValue::new(&mut node.order).speed(1))
            .changed()
        {
            changed = true;
        }
    });

    if changed {
        studio.push_undo(profile);
        node.sanitize();
        if let Some(slot) = profile.node_mut(node_id) {
            *slot = node;
        }
        studio.dirty_workspace = true;
    }

    render_snap_settings_section(ui, profile, studio);
}

fn render_snap_settings_section(
    ui: &mut egui::Ui,
    profile: &mut HudProfile,
    studio: &mut HudStudioState,
) {
    inspector_heading(ui, "Magnetic Snapping & Grid");
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
        if wt_toggle_chip(ui, &mut profile.snap.magnetic_enabled, "Magnetic") {
            studio.dirty_workspace = true;
        }
        if wt_toggle_chip(ui, &mut profile.snap.snap_to_viewport, "Viewport") {
            studio.dirty_workspace = true;
        }
        if wt_toggle_chip(ui, &mut profile.snap.grid_enabled, "Grid") {
            studio.dirty_workspace = true;
        }
        if wt_toggle_chip(ui, &mut profile.snap.show_guides, "Guides") {
            studio.dirty_workspace = true;
        }
    });
    let tl = format!("Pull {:.0}px", profile.snap.snap_threshold_px);
    if wt_slider_f32(
        ui,
        &mut profile.snap.snap_threshold_px,
        2.0..=24.0,
        Some(1.0),
        &tl,
        265.0,
    )
    .changed()
    {
        studio.dirty_workspace = true;
    }
    let dl = format!("Dock {:.0}px", profile.snap.dock_gap_px);
    if wt_slider_f32(
        ui,
        &mut profile.snap.dock_gap_px,
        0.0..=24.0,
        Some(1.0),
        &dl,
        265.0,
    )
    .changed()
    {
        studio.dirty_workspace = true;
    }
    if profile.snap.grid_enabled {
        let gl = format!("Grid {:.0}px", profile.snap.grid_size_px);
        if wt_slider_f32(
            ui,
            &mut profile.snap.grid_size_px,
            4.0..=32.0,
            Some(2.0),
            &gl,
            265.0,
        )
        .changed()
        {
            studio.dirty_workspace = true;
        }
    }
    ui.label(rt_micro(
        "Hold Alt while dragging to bypass snap for 1px free placement.",
        9.5,
        COLOR_MUTED,
    ));
}

// ---------------------------------------------------------------------------
// Inspector Tab 4: RULES (Context Visibility, Formula Visibility, Live Simulator)
// ---------------------------------------------------------------------------

fn render_inspector_rules(
    ui: &mut egui::Ui,
    profile: &mut HudProfile,
    node_id: &str,
    eval_ctx: &HudEvalContext<'_>,
    self_val: Option<f64>,
    formula_cache: &mut FormulaCache,
    studio: &mut HudStudioState,
) {
    let Some(mut node) = profile.node(node_id).cloned() else {
        return;
    };
    let mut changed = false;

    inspector_heading(ui, "Context Visibility");
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
        changed |= wt_toggle_chip(ui, &mut node.visibility.in_battle, "Battle");
        changed |= wt_toggle_chip(ui, &mut node.visibility.in_hangar, "Hangar");
        changed |= wt_toggle_chip(ui, &mut node.visibility.in_air, "Air");
        changed |= wt_toggle_chip(ui, &mut node.visibility.in_heli, "Heli");
        changed |= wt_toggle_chip(ui, &mut node.visibility.in_ground, "Ground");
        changed |= wt_toggle_chip(ui, &mut node.visibility.in_spawn_screen, "Spawn");
        changed |= wt_toggle_chip(ui, &mut node.visibility.hide_when_unavailable, "Hide N/A");
    });

    inspector_heading(ui, "Visibility Formula");
    ui.label(rt_micro(
        "Leave empty to always show, or enter a condition (e.g. lws || burns, fuel_pct < 30).",
        10.0,
        COLOR_MUTED,
    ));
    let scoped = eval_ctx.with_self_val(self_val);
    if !node.visibility.formula.trim().is_empty() {
        let active = formula_cache.eval_bool(&node.visibility.formula, &scoped);
        ui.label(rt_mono(
            if active {
                "Condition: VISIBLE (true)"
            } else {
                "Condition: HIDDEN (false)"
            },
            10.5,
            if active { COLOR_OK } else { COLOR_WARN },
        ));
    }
    if wt_text_input(
        ui,
        &mut node.visibility.formula,
        "e.g. abs(g) > 4 || aoa > 14",
        265.0,
    )
    .changed()
    {
        changed = true;
    }

    if changed {
        studio.push_undo(profile);
        node.sanitize();
        if let Some(slot) = profile.node_mut(node_id) {
            *slot = node;
        }
        studio.dirty_workspace = true;
    }

    render_live_simulator_section(ui, studio);
}

fn render_live_simulator_section(ui: &mut egui::Ui, studio: &mut HudStudioState) {
    inspector_heading(ui, "Live Formula & Gradient Simulator");
    ui.horizontal(|ui| {
        ui.label(rt_ui("Override telemetry", 11.5, COLOR_TEXT));
        wt_toggle_switch(ui, &mut studio.simulator.overrides_enabled);
        if studio.simulator.overrides_enabled
            && wt_small_button(ui, "Reset", WtButtonTone::Standard).clicked()
        {
            studio.simulator.overrides.clear();
        }
    });
    if !studio.simulator.overrides_enabled {
        ui.label(rt_micro(
            "Enable to scrub AoA, G-load, temperatures, fuel, LWS, fire, or force advantage and watch gradients react live.",
            10.0,
            COLOR_MUTED,
        ));
        return;
    }

    let sim_keys = [
        "ias",
        "alt",
        "vy",
        "g",
        "aoa",
        "thr",
        "water_temp",
        "oil_temp",
        "fuel_pct",
        "lws",
        "burns",
        "repairing",
        "crew",
        "ammo_1st",
        "force_diff",
    ];
    for key in sim_keys {
        if let Some(desc) = VARIABLE_CATALOG.iter().find(|d| d.name == key) {
            #[allow(clippy::cast_possible_truncation)]
            let mut val = studio
                .simulator
                .overrides
                .get(key)
                .map_or(desc.sim_default, |&v| v as f32);
            let lbl = format!("{} {:.1}", desc.name, val);
            let step = if desc.sim_max <= 1.0 {
                1.0
            } else {
                ((desc.sim_max - desc.sim_min) / 100.0).max(0.1)
            };
            if wt_slider_f32(
                ui,
                &mut val,
                desc.sim_min..=desc.sim_max,
                Some(step),
                &lbl,
                270.0,
            )
            .changed()
            {
                studio
                    .simulator
                    .overrides
                    .insert(key.to_owned(), f64::from(val));
                // Keep derived max_temp synchronized if user scrubs water_temp or oil_temp
                if key == "water_temp" || key == "oil_temp" {
                    let w = studio
                        .simulator
                        .overrides
                        .get("water_temp")
                        .copied()
                        .unwrap_or(98.0);
                    let o = studio
                        .simulator
                        .overrides
                        .get("oil_temp")
                        .copied()
                        .unwrap_or(107.0);
                    studio
                        .simulator
                        .overrides
                        .insert("max_temp".to_owned(), w.max(o));
                }
            }
        }
    }
}

fn inspector_heading(ui: &mut egui::Ui, title: &str) {
    ui.add_space(4.0);
    let w = ui.available_width().max(120.0);
    let r = ui
        .horizontal(|ui| {
            ui.label(rt_accent(title, 11.5, COLOR_LABEL));
        })
        .response
        .rect;
    ui.painter().line_segment(
        [
            Pos2::new(r.min.x, r.max.y + 2.0),
            Pos2::new(r.min.x + w, r.max.y + 2.0),
        ],
        Stroke::new(1.0_f32, BORDER_RULE),
    );
    ui.add_space(3.0);
}

// ===========================================================================
// Right-Click Context Menu & JSON Import/Export Modal
// ===========================================================================

fn render_context_menu(
    ctx: &egui::Context,
    profile: &mut HudProfile,
    hit_map: &FrameHitMap,
    viewport: [f32; 2],
    studio: &mut HudStudioState,
) -> Option<Rect> {
    let (pos, node_id) = studio.context_menu.clone()?;
    let is_group = profile.node(&node_id).is_some_and(HudNode::is_group);

    let area = egui::Area::new(egui::Id::new("studio_context_menu"))
        .fixed_pos(pos)
        .order(egui::Order::Tooltip)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(BG_SETTINGS_CARD)
                .stroke(Stroke::new(1.0_f32, BORDER_MODAL_RIM))
                .corner_radius(CornerRadius::same(2))
                .inner_margin(egui::Margin::same(5))
                .show(ui, |ui| {
                    ui.set_min_width(150.0);
                    ui.spacing_mut().item_spacing.y = 3.0;
                    if wt_small_button(ui, "Group Selected", WtButtonTone::Standard).clicked() {
                        studio.push_undo(profile);
                        let sr = hit_map_to_snap_rects(hit_map);
                        if let Some(gid) = profile.group_nodes(
                            &studio.selected_ids,
                            &sr,
                            viewport,
                            GroupLayoutMode::Free,
                        ) {
                            studio.select_single(gid);
                            studio.dirty_workspace = true;
                        }
                        studio.context_menu = None;
                    }
                    if is_group && wt_small_button(ui, "Ungroup", WtButtonTone::Standard).clicked()
                    {
                        studio.push_undo(profile);
                        let sr = hit_map_to_snap_rects(hit_map);
                        studio.selected_ids = profile.ungroup_node(&node_id, &sr, viewport);
                        studio.dirty_workspace = true;
                        studio.context_menu = None;
                    }
                    if wt_small_button(ui, "Duplicate", WtButtonTone::Standard).clicked() {
                        studio.push_undo(profile);
                        if let Some(nid) = profile.duplicate_node_recursive(&node_id, [14.0, 14.0])
                        {
                            studio.select_single(nid);
                            studio.dirty_workspace = true;
                        }
                        studio.context_menu = None;
                    }
                    if wt_small_button(ui, "Copy Style", WtButtonTone::Standard).clicked() {
                        if let Some(n) = profile.node(&node_id) {
                            studio.clipboard_style = Some(n.style.clone());
                        }
                        studio.context_menu = None;
                    }
                    if let Some(clip) = studio.clipboard_style.clone()
                        && wt_small_button(ui, "Paste Style", WtButtonTone::Standard).clicked()
                    {
                        studio.push_undo(profile);
                        if let Some(n) = profile.node_mut(&node_id) {
                            n.style = clip;
                            studio.dirty_workspace = true;
                        }
                        studio.context_menu = None;
                    }
                    if wt_small_button(ui, "Bring Front", WtButtonTone::Standard).clicked() {
                        studio.push_undo(profile);
                        let max_z = profile.nodes.iter().map(|n| n.z_index).max().unwrap_or(0);
                        if let Some(n) = profile.node_mut(&node_id) {
                            n.z_index = max_z + 1;
                            studio.dirty_workspace = true;
                        }
                        studio.context_menu = None;
                    }
                    if wt_small_button(ui, "Send Back", WtButtonTone::Standard).clicked() {
                        studio.push_undo(profile);
                        let min_z = profile.nodes.iter().map(|n| n.z_index).min().unwrap_or(0);
                        if let Some(n) = profile.node_mut(&node_id) {
                            n.z_index = min_z - 1;
                            studio.dirty_workspace = true;
                        }
                        studio.context_menu = None;
                    }
                    if wt_small_button(ui, "Delete", WtButtonTone::GhostDanger).clicked() {
                        studio.push_undo(profile);
                        profile.delete_node_recursive(&node_id);
                        studio.selected_ids.retain(|s| s != &node_id);
                        studio.dirty_workspace = true;
                        studio.context_menu = None;
                    }
                });
        });
    Some(area.response.rect)
}

fn render_json_modal(
    ctx: &egui::Context,
    screen: Rect,
    workspace: &mut HudWorkspace,
    studio: &mut HudStudioState,
) -> Rect {
    let modal_sz = Vec2::new(
        560.0_f32.min(screen.width() - 40.0),
        420.0_f32.min(screen.height() - 60.0),
    );
    let pos = screen.center() - modal_sz * 0.5;

    let area = egui::Area::new(egui::Id::new("studio_json_modal"))
        .fixed_pos(pos)
        .order(egui::Order::Tooltip)
        .show(ctx, |ui| {
            let shadow = ui.painter().add(egui::Shape::Noop);
            let resp = egui::Frame::new()
                .fill(with_alpha(BG_MODAL_CANVAS, 0.98))
                .stroke(Stroke::new(1.0_f32, BORDER_MODAL_RIM))
                .corner_radius(CornerRadius::same(2))
                .inner_margin(egui::Margin::same(12))
                .show(ui, |ui| {
                    ui.set_min_size(modal_sz);
                    ui.set_max_size(modal_sz);
                    ui.spacing_mut().item_spacing.y = 8.0;

                    ui.horizontal(|ui| {
                        ui.label(rt_accent(
                            "Profile JSON — Import / Export",
                            13.0,
                            COLOR_TEXT_BRIGHT,
                        ));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if wt_close_button(ui).clicked() {
                                studio.json_modal_open = false;
                            }
                        });
                    });

                    egui::ScrollArea::vertical()
                        .max_height(modal_sz.y - 96.0)
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut studio.json_buffer)
                                    .font(font_mono(10.5))
                                    .desired_width(modal_sz.x - 28.0)
                                    .desired_rows(18),
                            );
                        });

                    if let Some(st) = &studio.json_status {
                        ui.label(rt_ui(st, 11.0, COLOR_GOLD));
                    }

                    ui.horizontal(|ui| {
                        if wt_small_button(ui, "Copy JSON", WtButtonTone::Standard).clicked() {
                            ctx.copy_text(studio.json_buffer.clone());
                            studio.json_status =
                                Some("Copied profile JSON to clipboard.".to_owned());
                        }
                        if wt_small_button(ui, "Import as New Profile", WtButtonTone::PrimaryBlue)
                            .clicked()
                        {
                            match HudProfile::from_share_json(&studio.json_buffer) {
                                Ok(mut imported) => {
                                    imported.id =
                                        format!("imported_{}", workspace.profiles.len() + 1);
                                    let nid = imported.id.clone();
                                    workspace.profiles.push(imported);
                                    workspace.active_profile_id = nid;
                                    studio.selected_ids.clear();
                                    studio.dirty_workspace = true;
                                    studio.json_modal_open = false;
                                }
                                Err(err) => {
                                    studio.json_status = Some(err);
                                }
                            }
                        }
                        if wt_small_button(ui, "Replace Active", WtButtonTone::Standard).clicked() {
                            match HudProfile::from_share_json(&studio.json_buffer) {
                                Ok(mut imported) => {
                                    let cur_id = workspace.active_profile().id.clone();
                                    studio.push_undo(workspace.active_profile());
                                    imported.id = cur_id;
                                    *workspace.active_profile_mut() = imported;
                                    studio.selected_ids.clear();
                                    studio.dirty_workspace = true;
                                    studio.json_modal_open = false;
                                }
                                Err(err) => {
                                    studio.json_status = Some(err);
                                }
                            }
                        }
                    });
                });
            let _ = BG_FOOTER;
            ui.painter().set(
                shadow,
                soft_shadow_shape_rounded(resp.response.rect, 0.92, CornerRadius::same(2)),
            );
        });
    area.response.rect
}

// ===========================================================================
// Realistic Studio Preview Samples (for editing layouts outside battle)
// ===========================================================================

fn sample_battle_state() -> OverlayBattleStateView {
    OverlayBattleStateView {
        match_key: Some("preview".to_owned()),
        battle_elapsed_sec: 258,
        zones: vec![
            OverlayCaptureZoneView {
                zone_key: "A".to_owned(),
                label: Some("A".to_owned()),
                owner: ZoneOwner::Friendly,
                contested: false,
                capture_progress: 1.0,
                capturing_side: CaptureZoneSide::Friendly,
                owned_elapsed_sec: Some(94),
                contested_elapsed_sec: None,
                attributed_capturer_nick: None,
                attribution_tier: None,
            },
            OverlayCaptureZoneView {
                zone_key: "B".to_owned(),
                label: Some("B".to_owned()),
                owner: ZoneOwner::Enemy,
                contested: true,
                capture_progress: 0.62,
                capturing_side: CaptureZoneSide::Enemy,
                owned_elapsed_sec: None,
                contested_elapsed_sec: Some(14),
                attributed_capturer_nick: None,
                attribution_tier: None,
            },
            OverlayCaptureZoneView {
                zone_key: "C".to_owned(),
                label: Some("C".to_owned()),
                owner: ZoneOwner::Neutral,
                contested: false,
                capture_progress: 0.0,
                capturing_side: CaptureZoneSide::Unknown,
                owned_elapsed_sec: None,
                contested_elapsed_sec: None,
                attributed_capturer_nick: None,
                attribution_tier: None,
            },
        ],
        enemies: vec![
            OverlayEnemyLiveView {
                row: 1,
                user_id: "e1".to_owned(),
                nick: "Valkyrie_Ace".to_owned(),
                status: EnemyLiveStatus::Alive,
                crit_elapsed_sec: None,
                confirmed_vehicle_id: Some("f_15e".to_owned()),
                confirmed_vehicle_name: Some("F-15E".to_owned()),
                ground_only: false,
                captures: 0,
                air_kills: 1,
                ground_kills: 0,
                assists: 0,
                deaths: 0,
            },
            OverlayEnemyLiveView {
                row: 2,
                user_id: "e2".to_owned(),
                nick: "IronWolf_99".to_owned(),
                status: EnemyLiveStatus::Crit,
                crit_elapsed_sec: Some(18),
                confirmed_vehicle_id: None,
                confirmed_vehicle_name: None,
                ground_only: false,
                captures: 0,
                air_kills: 0,
                ground_kills: 0,
                assists: 0,
                deaths: 0,
            },
            OverlayEnemyLiveView {
                row: 3,
                user_id: "e3".to_owned(),
                nick: "SturmPanzer".to_owned(),
                status: EnemyLiveStatus::Dead,
                crit_elapsed_sec: None,
                confirmed_vehicle_id: Some("leopard_2a7v".to_owned()),
                confirmed_vehicle_name: Some("Leopard 2A7V".to_owned()),
                ground_only: true,
                captures: 0,
                air_kills: 0,
                ground_kills: 0,
                assists: 0,
                deaths: 1,
            },
        ],
        ally_summary: OverlayBattleAllySummary {
            connected_count: 8,
            spawned_count: 7,
            unspawned_count: 1,
            alive_count: 6,
            dead_count: 1,
            alive_spaa_count: 1,
            alive_air_count: 2,
        },
        wants_flags_refresh: false,
        wants_flags_refresh_reason: None,
        enemy_flags_read: 8,
        recent_events: Vec::new(),
    }
}

fn sample_scout_view() -> OverlayScoutView {
    OverlayScoutView {
        revision: 4,
        br_cap: Some(12.7),
        map_level: Some("Seversk-13".to_owned()),
        enemy_squadron: Some(EnemySquadronInfo {
            tag: "NASHI".to_owned(),
            raw_tag: Some("=NASHI=".to_owned()),
            rating: Some(24850),
            place: Some(7),
        }),
        enemy_flags: vec!["USA".to_owned(), "GER".to_owned(), "USSR".to_owned()],
        setup_summary: Some(SetupSummary {
            air: 3.1,
            spaa: 1.2,
            tank: 3.7,
            last_had_air: true,
        }),
        players: vec![
            EnemyPlayerForecast {
                row: 0,
                user_id: "e1".to_owned(),
                nick: "Valkyrie_Ace".to_owned(),
                probable_fake_name: None,
                confirmed_vehicle: Some(PredictedVehicle {
                    id: "f_15e".to_owned(),
                    name: "F-15E".to_owned(),
                    cls: VehicleClass::Fighter,
                    br: Some(12.7),
                    chance: 1.0,
                }),
                class_chances: HashMap::new(),
                top_vehicles: Vec::new(),
                tags: Vec::new(),
                entropy_bits: None,
                hangar_age_sec: None,
                air_role_probs: HashMap::new(),
                top_air_role: Some("CAS".to_owned()),
                top_ordnance_summary: Some("AGM".to_owned()),
                threat_badges: vec!["ACE".to_owned()],
                predicted_opening_sector: Some("B2".to_owned()),
            },
            EnemyPlayerForecast {
                row: 1,
                user_id: "e2".to_owned(),
                nick: "IronWolf_99".to_owned(),
                probable_fake_name: None,
                confirmed_vehicle: None,
                class_chances: HashMap::new(),
                top_vehicles: vec![PredictedVehicle {
                    id: "pantsir_s1".to_owned(),
                    name: "Pantsir-S1".to_owned(),
                    cls: VehicleClass::Spaa,
                    br: Some(12.0),
                    chance: 0.78,
                }],
                tags: Vec::new(),
                entropy_bits: None,
                hangar_age_sec: None,
                air_role_probs: HashMap::new(),
                top_air_role: None,
                top_ordnance_summary: None,
                threat_badges: Vec::new(),
                predicted_opening_sector: Some("E6".to_owned()),
            },
            EnemyPlayerForecast {
                row: 2,
                user_id: "e3".to_owned(),
                nick: "SturmPanzer".to_owned(),
                probable_fake_name: None,
                confirmed_vehicle: Some(PredictedVehicle {
                    id: "leopard_2a7v".to_owned(),
                    name: "Leopard 2A7V".to_owned(),
                    cls: VehicleClass::Tank,
                    br: Some(12.0),
                    chance: 1.0,
                }),
                class_chances: HashMap::new(),
                top_vehicles: Vec::new(),
                tags: Vec::new(),
                entropy_bits: None,
                hangar_age_sec: None,
                air_role_probs: HashMap::new(),
                top_air_role: None,
                top_ordnance_summary: None,
                threat_badges: Vec::new(),
                predicted_opening_sector: Some("D5".to_owned()),
            },
        ],
        unread_count: 0,
        positions_summary: vec![OpeningPositionSummary {
            side: "NORTH".to_owned(),
            sectors: vec!["D5".to_owned(), "E4".to_owned(), "C3".to_owned()],
            air_approach: Some("NW high".to_owned()),
            circles: Vec::new(),
            map_size_meters: Some(1600),
            view: None,
            horizons: Vec::new(),
            player_markers: Vec::new(),
            air_approaches: Vec::new(),
        }],
        tactical_map: None,
        stat_shark_pending: false,
        feed_matches: 3,
        wants_flags_refresh: false,
    }
}

fn sample_allies() -> Vec<AllyStatus> {
    vec![
        AllyStatus {
            display_name: "Pilot".to_owned(),
            wt_user_id: Some("1001".to_owned()),
            in_battle: true,
            is_squadmate: true,
            squad_source: Some("msquad".to_owned()),
            alive: true,
            vehicle_type: "air".to_owned(),
            vehicle_name: Some("Su-30SM".to_owned()),
            altitude_m: Some(3420.0),
            ias_kmh: Some(892.0),
            ground_speed_kmh: None,
            fuel_pct: Some(37),
            map_pos: Some(NormalizedMapPos { x: 0.34, y: 0.62 }),
            in_spawn_screen: false,
            spawned: Some(true),
            burns: false,
            is_repairing: false,
            repair_time_sec: None,
            lws: false,
            ircm: false,
            first_stage_ammo: None,
            damaged_modules: Vec::new(),
            crew_current: None,
            crew_total: None,
        },
        AllyStatus {
            display_name: "Horvate".to_owned(),
            wt_user_id: Some("1002".to_owned()),
            in_battle: true,
            is_squadmate: true,
            squad_source: Some("msquad".to_owned()),
            alive: true,
            vehicle_type: "tank".to_owned(),
            vehicle_name: Some("T-90M".to_owned()),
            altitude_m: None,
            ias_kmh: None,
            ground_speed_kmh: Some(18.0),
            fuel_pct: None,
            map_pos: Some(NormalizedMapPos { x: 0.44, y: 0.58 }),
            in_spawn_screen: false,
            spawned: Some(true),
            burns: false,
            is_repairing: true,
            repair_time_sec: Some(14),
            lws: true,
            ircm: false,
            first_stage_ammo: Some(2),
            damaged_modules: vec!["BREECH".to_owned()],
            crew_current: Some(2),
            crew_total: Some(3),
        },
        AllyStatus {
            display_name: "Venukbr".to_owned(),
            wt_user_id: Some("1003".to_owned()),
            in_battle: true,
            is_squadmate: true,
            squad_source: Some("msquad".to_owned()),
            alive: true,
            vehicle_type: "spaa".to_owned(),
            vehicle_name: Some("Pantsir-S1".to_owned()),
            altitude_m: None,
            ias_kmh: None,
            ground_speed_kmh: Some(0.0),
            fuel_pct: None,
            map_pos: Some(NormalizedMapPos { x: 0.25, y: 0.75 }),
            in_spawn_screen: false,
            spawned: Some(true),
            burns: false,
            is_repairing: false,
            repair_time_sec: None,
            lws: false,
            ircm: false,
            first_stage_ammo: None,
            damaged_modules: Vec::new(),
            crew_current: Some(3),
            crew_total: Some(3),
        },
    ]
}

fn sample_tactical_advice() -> TacticalAdviceView {
    TacticalAdviceView {
        match_key: Some("preview".to_owned()),
        gate: TacticalGate::C,
        battle_elapsed_sec: 258,
        br_cap: Some(12.7),
        unspawned_ally_count: 1,
        recommendations: vec![TacticalRecommendation {
            id: "r1".to_owned(),
            gate: TacticalGate::C,
            severity: TacticalSeverity::Action,
            trigger: "enemy_cas".to_owned(),
            title: "Release SPAA reserve — enemy F-15E AGM confirmed".to_owned(),
            detail: "Keep Pantsir radar in TWS sector NW; cover B cap push.".to_owned(),
            same_nation_slotted_only: true,
            runway_takeoff_note: false,
            expires_at_ms: 0,
        }],
        callouts: vec![TacticalCallout {
            id: "c1".to_owned(),
            kind: "cap_contest".to_owned(),
            severity: TacticalSeverity::Critical,
            title: "POINT B CONTESTED — ENEMY PUSH".to_owned(),
            detail: "2 ground units spotted near D5.".to_owned(),
            created_at_ms: 0,
            expires_at_ms: 0,
        }],
        active_triggers: vec!["enemy_cas".to_owned()],
    }
}

fn sample_hangar_checklist() -> HangarChecklistView {
    HangarChecklistView {
        max_br: Some(12.7),
        ready: true,
        checked_at_ms: 0,
        issues: vec![HangarChecklistIssue {
            severity: TacticalSeverity::Action,
            code: "ordnance".to_owned(),
            vehicle_id: Some("su_30sm".to_owned()),
            message: "Verify Kh-38MT preset before queue".to_owned(),
        }],
        air_loadout_roles: vec![AirLoadoutRoleView {
            vehicle_id: "Su-30SM".to_owned(),
            role: "CAS".to_owned(),
            badge: "AGM".to_owned(),
            ordnance_tag: "Kh-38MT".to_owned(),
        }],
        queue_density: Some(QueueDensityView {
            sre_queued: Some(14),
            cluster: Some("EU/CIS".to_owned()),
        }),
        clanmates_online: vec![
            ClanmateRadarEntry {
                nick: "Pilot".to_owned(),
                status: "hangar".to_owned(),
                source: "overlay".to_owned(),
            },
            ClanmateRadarEntry {
                nick: "Horvate".to_owned(),
                status: "hangar".to_owned(),
                source: "overlay".to_owned(),
            },
        ],
    }
}

fn sample_setup_hints() -> OverlaySetupHintsView {
    OverlaySetupHintsView {
        decision_id: Some("dec-1".to_owned()),
        mode: "PSR MAX".to_owned(),
        max_br: Some(12.7),
        expected_win_prob: Some(0.684),
        expected_clan_psr_delta: Some(14.2),
        seats: vec![
            OverlaySetupHintSeat {
                wt_user_id: Some("1001".to_owned()),
                nick: "Pilot".to_owned(),
                role: "CAP".to_owned(),
                vehicle_id: Some("su_30sm".to_owned()),
                vehicle_name: "Su-30SM".to_owned(),
                is_reserve: false,
                hangar_state: None,
            },
            OverlaySetupHintSeat {
                wt_user_id: Some("1002".to_owned()),
                nick: "Horvate".to_owned(),
                role: "MBT".to_owned(),
                vehicle_id: Some("t_90m".to_owned()),
                vehicle_name: "T-90M".to_owned(),
                is_reserve: false,
                hangar_state: None,
            },
        ],
        reslot_hints: Vec::new(),
        playbook_gate_b: Some("2 CAP high NW, 4 MBT split A/B".to_owned()),
        playbook_gate_c: Some("Hold Pantsir reserve until first enemy air".to_owned()),
        nash_mix_summary: Some("60% air-heavy / 40% ground rush".to_owned()),
        updated_at_ms: 0,
    }
}
